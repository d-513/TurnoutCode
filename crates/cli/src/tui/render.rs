//! Ratatui renderer for the Turnout TUI (ink-on-paper Signal Diagram + Claude Code aesthetic).
//!
//! Colour is information:
//! - Primary UI is terminal ink (`Color::Reset`), secondary is `Color::DarkGray`, selection is
//!   `Modifier::REVERSED` — adapts cleanly to both dark and light terminal themes.
//! - `Color::Yellow`: needs you (`■`), uncommitted files, reconnecting.
//! - `Color::Red`: failed (`×`), errors, removed lines.
//! - `Color::Green`: passed checks (`✓`), added lines.

use crate::tui::commands::{CommandSource, harness_label};
use crate::tui::markdown::{
    MdTheme, display_width, fit_width, highlight_code_line, render_markdown,
};
use crate::tui::state::{
    App, CommitDiffState, InlinePromptState, LoginForm, Modal, NewChatForm, PaletteEntry,
    PaletteFilter, PickerItem, SidebarItem, filter_picker_items,
};
use crate::tui::timeline::{PendingAction, TimelineItem, summarize_tool, tool_detail_lines};
use crate::tui::ws::WsStatus;
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap};
use turnout_protocol::model::{
    BlockStatus, CheckState, HarnessKind, PermissionMode, SubagentState,
};
use turnout_protocol::plans::PlanStatus;
use turnout_protocol::questions::{AnswerValue, FieldInput};

const INK: Style = Style::new();
const BOLD: Style = Style::new().add_modifier(Modifier::BOLD);
const MUTED: Style = Style::new().fg(Color::DarkGray);
const RULE: Style = Style::new().fg(Color::DarkGray);
const WARN: Style = Style::new().fg(Color::Yellow);
const WARN_BOLD: Style = Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD);
const ERR: Style = Style::new().fg(Color::Red);
const ERR_BOLD: Style = Style::new().fg(Color::Red).add_modifier(Modifier::BOLD);
const OK: Style = Style::new().fg(Color::Green);
const SEL: Style = Style::new().add_modifier(Modifier::REVERSED);

/// Animated shunting bar frames (quiet ink motion, no spinner clutter).
const SHUNT_FRAMES: &[&str] = &["▰▱▱", "▱▰▱", "▱▱▰", "▱▰▱"];

pub fn draw(frame: &mut Frame<'_>, app: &mut App) {
    let area = frame.area();
    if area.width < 20 || area.height < 8 {
        let p = Paragraph::new("Terminal too small for Turnout TUI").style(MUTED);
        frame.render_widget(p, area);
        return;
    }

    let root = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // Top header bar
            Constraint::Length(1), // Hairline divider
            Constraint::Min(4),    // Workspace body (sidebar + conversation/composer)
            Constraint::Length(1), // Bottom status / hints bar
        ])
        .split(area);

    render_top_bar(frame, root[0], app);
    render_hline(frame, root[1]);

    let show_sidebar = app.sidebar_open && area.width >= 92;
    let main_area = if show_sidebar {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Length(28),
                Constraint::Length(1),
                Constraint::Min(40),
            ])
            .split(root[2]);
        render_sidebar(frame, cols[0], app);
        render_vline(frame, cols[1]);
        cols[2]
    } else {
        root[2]
    };

    render_chat_column(frame, main_area, app);
    render_bottom_bar(frame, root[3], app);

    if let Some(modal) = app.modal.clone() {
        render_modal(frame, area, app, &modal);
    }
}

fn render_hline(frame: &mut Frame<'_>, area: Rect) {
    let line = "─".repeat(area.width as usize);
    frame.render_widget(Paragraph::new(line).style(RULE), area);
}

fn render_vline(frame: &mut Frame<'_>, area: Rect) {
    let lines: Vec<Line<'static>> = (0..area.height)
        .map(|_| Line::from(Span::styled("│", RULE)))
        .collect();
    frame.render_widget(Paragraph::new(lines), area);
}

fn render_top_bar(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let mut left = vec![Span::styled(" turnout ", BOLD), Span::styled("│ ", RULE)];

    if let Some(proj) = app.active_project() {
        left.push(Span::styled(proj.name.clone(), BOLD));
        left.push(Span::styled(" › ", MUTED));
        left.push(Span::styled(
            format!("⎇ {}", app.current_branch_name()),
            INK,
        ));
        if let Some(blk) = app.active_block() {
            left.push(Span::styled(" › ", MUTED));
            let title = fit_width(&blk.title, 34).trim_end().to_owned();
            left.push(Span::styled(title, INK));
            left.push(Span::raw("  "));
            left.extend(block_status_spans(blk, app.tick, app.now_ms));
        }
    } else {
        left.push(Span::styled("No project selected", MUTED));
    }

    let mut right: Vec<Span<'static>> = Vec::new();
    let needs = app.needs_you_count();
    if needs > 0 {
        right.push(Span::styled(format!("■ {needs} needs you  "), WARN_BOLD));
    }
    match &app.ws_status {
        WsStatus::Connected => {
            right.push(Span::styled("connected", MUTED));
        }
        WsStatus::Connecting => {
            right.push(Span::styled("connecting…", MUTED));
        }
        WsStatus::Reconnecting { attempt, .. } => {
            right.push(Span::styled(format!("reconnecting #{attempt}…"), WARN));
        }
        WsStatus::Unauthorized => {
            right.push(Span::styled("sign in required", WARN_BOLD));
        }
    }
    right.push(Span::raw(" "));

    let left_w: usize = left.iter().map(|s| display_width(&s.content)).sum();
    let right_w: usize = right.iter().map(|s| display_width(&s.content)).sum();
    let pad = (area.width as usize).saturating_sub(left_w + right_w);

    let mut spans = left;
    if pad > 0 {
        spans.push(Span::raw(" ".repeat(pad)));
    }
    spans.extend(right);
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn block_status_spans(
    b: &turnout_protocol::model::Block,
    tick: u64,
    now_ms: i64,
) -> Vec<Span<'static>> {
    if b.status == BlockStatus::NeedsApproval || b.family_paused {
        return vec![Span::styled("■ needs you", WARN_BOLD)];
    }
    if b.work.is_some() || b.status == BlockStatus::Running {
        let bar = SHUNT_FRAMES[(tick as usize / 2) % SHUNT_FRAMES.len()];
        let elapsed = b
            .work
            .as_ref()
            .map(|w| ((now_ms - w.since) / 1000).max(0))
            .unwrap_or(0);
        return vec![
            Span::styled(bar.to_owned(), INK),
            Span::styled(format!(" working {elapsed}s"), MUTED),
        ];
    }
    match b.status {
        BlockStatus::Failed => vec![Span::styled("× failed", ERR_BOLD)],
        BlockStatus::Stopped => vec![Span::styled("· stopped", MUTED)],
        BlockStatus::QueuedForLease | BlockStatus::Blocked => {
            vec![Span::styled("· queued", MUTED)]
        }
        BlockStatus::Planned => vec![Span::styled("· planned", MUTED)],
        BlockStatus::Completed => vec![],
        BlockStatus::Running | BlockStatus::NeedsApproval => vec![],
    }
}

fn render_sidebar(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let items = app.sidebar_items();
    let inner_w = area.width.saturating_sub(2) as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();

    // Header
    let hdr_style = if app.sidebar_focus { BOLD } else { MUTED };
    let proj_label = app
        .active_project()
        .map(|p| p.name.as_str())
        .unwrap_or("Projects");
    lines.push(Line::from(vec![
        Span::raw(" "),
        Span::styled(fit_width(proj_label, inner_w.saturating_sub(4)), hdr_style),
        Span::styled(" ^K", MUTED),
    ]));
    lines.push(Line::from(Span::styled(
        "─".repeat(area.width as usize),
        RULE,
    )));

    let visible_rows = area.height.saturating_sub(2) as usize;
    let selected = app.sidebar_selected.min(items.len().saturating_sub(1));
    let start = if selected >= visible_rows && visible_rows > 0 {
        selected + 1 - visible_rows
    } else {
        0
    };

    for (idx, item) in items.iter().enumerate().skip(start).take(visible_rows) {
        let is_cursor = app.sidebar_focus && idx == selected;
        match item {
            SidebarItem::NewChat => {
                let text = format!(" {}", fit_width("+ New chat  (^N)", inner_w));
                let st = if is_cursor { SEL } else { INK };
                lines.push(Line::from(Span::styled(text, st)));
            }
            SidebarItem::Branch {
                name,
                dirty,
                needs_you,
            } => {
                let mut suffix = String::new();
                if *dirty > 0 {
                    suffix.push_str(&format!(" *{dirty}"));
                }
                if *needs_you > 0 {
                    suffix.push_str(&format!(" ■{needs_you}"));
                }
                let max_name = inner_w.saturating_sub(2 + suffix.len());
                let label = format!(" ⎇ {}", fit_width(name, max_name).trim_end());
                let row_st = if is_cursor {
                    SEL
                } else if Some(name.as_str()) == app.active_branch.as_deref() {
                    BOLD
                } else {
                    MUTED
                };
                let mut spans = vec![Span::styled(label, row_st)];
                if !suffix.is_empty() {
                    let s_st = if is_cursor { SEL } else { WARN };
                    spans.push(Span::styled(suffix, s_st));
                }
                lines.push(Line::from(spans));
            }
            SidebarItem::Chat {
                id,
                title,
                status,
                working,
                ..
            } => {
                let is_active = app.active_block_id == Some(*id);
                let (mark, mark_st) = if *status == BlockStatus::NeedsApproval {
                    ("■", WARN_BOLD)
                } else if *working || *status == BlockStatus::Running {
                    ("▰", INK)
                } else if *status == BlockStatus::Failed {
                    ("×", ERR_BOLD)
                } else {
                    ("·", MUTED)
                };
                let title_w = inner_w.saturating_sub(4);
                let title_str = fit_width(title, title_w);
                if is_cursor || is_active {
                    let st = if is_cursor { SEL } else { BOLD };
                    let lead = if is_active { "▸ " } else { "  " };
                    lines.push(Line::from(vec![
                        Span::styled(
                            format!(" {lead}{mark} "),
                            if is_cursor { SEL } else { mark_st },
                        ),
                        Span::styled(title_str, st),
                    ]));
                } else {
                    let title_st = if *working
                        || matches!(status, BlockStatus::NeedsApproval | BlockStatus::Failed)
                    {
                        INK
                    } else {
                        MUTED
                    };
                    lines.push(Line::from(vec![
                        Span::styled(format!("   {mark} "), mark_st),
                        Span::styled(title_str, title_st),
                    ]));
                }
            }
        }
    }

    frame.render_widget(Paragraph::new(lines), area);
}

fn render_chat_column(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    // Compute dynamic heights for inline prompt, slash menu, and composer.
    let inline_h = app
        .inline_prompt
        .as_ref()
        .map(inline_prompt_height)
        .unwrap_or(0);
    let slash_matches = if app.modal.is_none() && !app.sidebar_focus {
        app.slash_completions()
    } else {
        None
    };
    let slash_h = slash_matches
        .as_ref()
        .map(|m| (m.len().min(8) as u16) + 2)
        .unwrap_or(0);

    let composer_lines = app.composer.text.split('\n').count().clamp(1, 6) as u16;
    let step_row = if app.composer.step.is_some() { 1 } else { 0 };
    let composer_h = composer_lines + 2 + step_row; // top rule + lines + optional step + bottom rule

    let parts = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(3),
            Constraint::Length(inline_h),
            Constraint::Length(slash_h),
            Constraint::Length(composer_h),
        ])
        .split(area);

    render_conversation(frame, parts[0], app);

    if let Some(prompt) = &app.inline_prompt {
        render_inline_prompt(frame, parts[1], prompt);
    }

    if let Some(matches) = &slash_matches {
        render_slash_popup(frame, parts[2], matches, app.composer.slash_selected);
    }

    render_composer(frame, parts[3], app);
}

fn render_conversation(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    if area.height == 0 || area.width < 10 {
        return;
    }

    let content_w = area.width.saturating_sub(2) as usize;
    let timeline = app.timeline();

    if timeline.is_empty() {
        render_empty_state(frame, area, app);
        app.max_scroll = 0;
        app.scroll_offset = 0;
        return;
    }

    let mut lines: Vec<Line<'static>> = Vec::new();
    let md_theme = MdTheme::default();

    for item in &timeline {
        match item {
            TimelineItem::User {
                text,
                step,
                attachments,
                ..
            } => {
                if !lines.is_empty() {
                    lines.push(Line::default());
                }
                let mut hdr = vec![Span::styled(" ▪ ", BOLD), Span::styled("You", BOLD)];
                if let Some(st) = step {
                    hdr.push(Span::styled(format!("  /{st}"), MUTED));
                }
                if !attachments.is_empty() {
                    hdr.push(Span::styled(
                        format!("  +{}", attachments.join(", ")),
                        MUTED,
                    ));
                }
                lines.push(Line::from(hdr));
                for l in render_markdown(text, content_w, "   ", INK) {
                    lines.push(l);
                }
            }
            TimelineItem::Agent {
                text,
                harness,
                streaming,
            } => {
                if !lines.is_empty() {
                    lines.push(Line::default());
                }
                let mut hdr = vec![
                    Span::styled(" ◇ ", MUTED),
                    Span::styled(harness_label(*harness), BOLD),
                ];
                if *streaming {
                    let bar = SHUNT_FRAMES[(app.tick as usize / 2) % SHUNT_FRAMES.len()];
                    hdr.push(Span::styled(format!("  {bar}"), MUTED));
                }
                lines.push(Line::from(hdr));
                let body = if *streaming {
                    format!("{text}▌")
                } else {
                    text.clone()
                };
                for l in render_markdown(&body, content_w, "   ", INK) {
                    lines.push(l);
                }
            }
            TimelineItem::Thought { text } => {
                let preview = text.lines().last().unwrap_or("").trim();
                let short = fit_width(preview, content_w.saturating_sub(18));
                lines.push(Line::from(vec![
                    Span::styled("   … Thinking  ", MUTED),
                    Span::styled(short, MUTED),
                ]));
            }
            TimelineItem::Tool {
                tool_call_id,
                title,
                status,
                raw,
                live_input,
                live_output,
            } => {
                let expanded = app.expand_all_tools || app.expanded_tools.contains(tool_call_id);
                let running = matches!(status.as_str(), "pending" | "in_progress");
                let failed = status == "failed";
                let caret = if expanded { "▾" } else { "▸" };
                let mark = if running {
                    SHUNT_FRAMES[(app.tick as usize / 2) % SHUNT_FRAMES.len()]
                } else if failed {
                    "×"
                } else {
                    caret
                };
                let summary = summarize_tool(title, status, raw, live_input.as_deref());
                let style = if failed {
                    ERR
                } else if running {
                    INK
                } else {
                    MUTED
                };
                lines.push(Line::from(vec![
                    Span::styled(format!("   {mark} "), style),
                    Span::styled(
                        fit_width(&summary, content_w.saturating_sub(7))
                            .trim_end()
                            .to_owned(),
                        style,
                    ),
                ]));

                if expanded {
                    for (is_diff, dline) in
                        tool_detail_lines(raw, live_input.as_deref(), live_output.as_deref())
                    {
                        let mut spans = vec![Span::styled("     │ ", RULE)];
                        if is_diff {
                            spans.extend(highlight_code_line(&dline, "diff", &md_theme));
                        } else {
                            spans.push(Span::styled(
                                fit_width(&dline, content_w.saturating_sub(8))
                                    .trim_end()
                                    .to_owned(),
                                MUTED,
                            ));
                        }
                        lines.push(Line::from(spans));
                    }
                }
            }
            TimelineItem::Diff {
                files_changed,
                lines_added,
                lines_deleted,
                stat,
                patch,
            } => {
                lines.push(Line::from(vec![
                    Span::styled("   Δ ", MUTED),
                    Span::styled(format!("{files_changed} files "), INK),
                    Span::styled(format!("+{lines_added} "), OK),
                    Span::styled(format!("-{lines_deleted}"), ERR),
                ]));
                if app.expand_all_tools {
                    if let Some(p) = patch.as_deref().filter(|p| !p.trim().is_empty()) {
                        for pl in p.lines().take(24) {
                            let mut row = vec![Span::styled("     │ ", RULE)];
                            row.extend(highlight_code_line(pl, "diff", &md_theme));
                            lines.push(Line::from(row));
                        }
                    } else {
                        for l in stat.lines().take(12) {
                            lines.push(Line::from(vec![
                                Span::styled("     │ ", RULE),
                                Span::styled(l.to_owned(), MUTED),
                            ]));
                        }
                    }
                }
            }
            TimelineItem::Check {
                command,
                state,
                exit_code,
                duration_ms,
                output,
                ..
            } => {
                let (mark, st, label) = match state {
                    CheckState::Running => (
                        SHUNT_FRAMES[(app.tick as usize / 2) % SHUNT_FRAMES.len()],
                        INK,
                        "running".into(),
                    ),
                    CheckState::Passed => {
                        ("✓", OK, format!("{:.1}s", *duration_ms as f64 / 1000.0))
                    }
                    CheckState::Failed => ("×", ERR, format!("exit {}", exit_code.unwrap_or(1))),
                    CheckState::TimedOut => ("×", ERR, "timed out".into()),
                    CheckState::Stopped => ("·", MUTED, "stopped".into()),
                };
                lines.push(Line::from(vec![
                    Span::styled(format!("   {mark} check `{command}`  "), st),
                    Span::styled(label, st),
                ]));
                if (app.expand_all_tools || *state == CheckState::Failed)
                    && !output.trim().is_empty()
                {
                    for l in output.lines().take(16) {
                        lines.push(Line::from(vec![
                            Span::styled("     │ ", RULE),
                            Span::styled(l.to_owned(), MUTED),
                        ]));
                    }
                }
            }
            TimelineItem::Plan { entries } => {
                let done = entries
                    .iter()
                    .filter(|e| e.status == PlanStatus::Completed)
                    .count();
                lines.push(Line::from(vec![Span::styled(
                    format!("   ☰ Plan  {done}/{}", entries.len()),
                    BOLD,
                )]));
                for e in entries {
                    let (m, st) = match e.status {
                        PlanStatus::Completed => ("✓", OK),
                        PlanStatus::InProgress => ("▸", BOLD),
                        PlanStatus::Pending => ("·", MUTED),
                    };
                    lines.push(Line::from(vec![
                        Span::styled(format!("     {m} "), st),
                        Span::styled(
                            e.content.clone(),
                            if e.status == PlanStatus::Pending {
                                MUTED
                            } else {
                                INK
                            },
                        ),
                    ]));
                }
            }
            TimelineItem::Subagent {
                title,
                state,
                stop_reason,
                error,
                result,
                harness,
            } => {
                let (mark, st) = match state {
                    SubagentState::Running => ("▰", INK),
                    SubagentState::RequiresAction => ("■", WARN_BOLD),
                    SubagentState::Idle => ("·", MUTED),
                    SubagentState::Unknown => ("·", MUTED),
                };
                let name = if title.is_empty() {
                    harness_label(*harness)
                } else {
                    title.as_str()
                };
                let mut spans = vec![
                    Span::styled(format!("   {mark} subagent "), st),
                    Span::styled(name.to_owned(), INK),
                    Span::styled(format!("  [{state}]"), MUTED),
                ];
                if let Some(reason) = stop_reason {
                    spans.push(Span::styled(format!(" ({reason})"), MUTED));
                }
                if let Some(err) = error {
                    spans.push(Span::styled(format!("  {err}"), ERR));
                }
                lines.push(Line::from(spans));
                if app.expand_all_tools
                    && let Some(res) = result.as_deref().filter(|r| !r.trim().is_empty())
                {
                    for rl in res.lines().take(8) {
                        lines.push(Line::from(vec![
                            Span::styled("     │ ", RULE),
                            Span::styled(rl.to_owned(), MUTED),
                        ]));
                    }
                }
            }
            TimelineItem::Approval {
                title, resolution, ..
            } => match resolution {
                None => lines.push(Line::from(vec![
                    Span::styled("   ■ Approval needed: ", WARN_BOLD),
                    Span::styled(title.clone(), INK),
                ])),
                Some(choice) => lines.push(Line::from(vec![
                    Span::styled("   · Approval: ", MUTED),
                    Span::styled(format!("{title} -> {choice}"), MUTED),
                ])),
            },
            TimelineItem::Question {
                message,
                answer,
                note,
                ..
            } => match answer {
                None => lines.push(Line::from(vec![
                    Span::styled("   ■ Question: ", WARN_BOLD),
                    Span::styled(message.clone(), INK),
                ])),
                Some(ans) => {
                    let extra = note
                        .as_deref()
                        .map(|n| format!(" ({n})"))
                        .unwrap_or_default();
                    lines.push(Line::from(vec![
                        Span::styled("   · Answered: ", MUTED),
                        Span::styled(format!("{message} [{:?}]{extra}", ans.action), MUTED),
                    ]));
                }
            },
            TimelineItem::Credential {
                name,
                reason,
                allowed,
                stopped,
                ..
            } => match (allowed, stopped) {
                (None, false) => lines.push(Line::from(vec![
                    Span::styled("   ■ Credential requested: ", WARN_BOLD),
                    Span::styled(format!("{name} — {reason}"), INK),
                ])),
                (None, true) => lines.push(Line::from(vec![
                    Span::styled("   · Credential ", MUTED),
                    Span::styled(format!("{name}: agent stopped waiting"), MUTED),
                ])),
                (Some(ok), _) => lines.push(Line::from(vec![
                    Span::styled("   · Credential ", MUTED),
                    Span::styled(
                        format!("{name}: {}", if *ok { "allowed" } else { "denied" }),
                        MUTED,
                    ),
                ])),
            },
            TimelineItem::Verdict { ok, problems } => {
                if *ok {
                    lines.push(Line::from(Span::styled("   ✓ Review passed", OK)));
                } else {
                    lines.push(Line::from(Span::styled(
                        format!("   × Review found {} problem(s)", problems.len()),
                        ERR_BOLD,
                    )));
                    for p in problems {
                        lines.push(Line::from(vec![
                            Span::styled("     • ", ERR),
                            Span::styled(p.clone(), INK),
                        ]));
                    }
                }
            }
            TimelineItem::Artifact { files } => {
                let list: Vec<String> = files
                    .iter()
                    .map(|(p, del)| {
                        if *del {
                            format!("{p} (deleted)")
                        } else {
                            p.clone()
                        }
                    })
                    .collect();
                lines.push(Line::from(Span::styled(
                    format!("   · Artifacts: {}", list.join(", ")),
                    MUTED,
                )));
            }
            TimelineItem::AgentMessage {
                from_title,
                to_title,
                text,
                kind,
                steered,
            } => {
                let steer_note = if *steered { " (steered)" } else { "" };
                lines.push(Line::from(Span::styled(
                    format!("   · {kind}: \"{from_title}\" → \"{to_title}\"{steer_note}"),
                    MUTED,
                )));
                for l in render_markdown(text, content_w.saturating_sub(2), "     ", MUTED) {
                    lines.push(l);
                }
            }
            TimelineItem::Handoff { from, to } => {
                lines.push(Line::from(Span::styled(
                    format!(
                        "   ─ Handoff: {} → {} ─",
                        harness_label(*from),
                        harness_label(*to)
                    ),
                    MUTED,
                )));
            }
            TimelineItem::Moved {
                from_branch,
                to_branch,
                to_node,
                note,
            } => {
                let node = to_node
                    .as_deref()
                    .map(|n| format!(" on {n}"))
                    .unwrap_or_default();
                let extra = note
                    .as_deref()
                    .map(|n| format!(" ({n})"))
                    .unwrap_or_default();
                lines.push(Line::from(Span::styled(
                    format!("   ─ Moved: ⎇ {from_branch} → ⎇ {to_branch}{node}{extra} ─"),
                    MUTED,
                )));
            }
            TimelineItem::Cleared => {
                let rule = "─".repeat(content_w.saturating_sub(26).min(30));
                lines.push(Line::from(Span::styled(
                    format!("   {rule} session cleared {rule}"),
                    MUTED,
                )));
            }
            TimelineItem::Media {
                name,
                mime,
                caption,
            } => {
                let cap = caption
                    .as_deref()
                    .map(|c| format!(" — {c}"))
                    .unwrap_or_default();
                lines.push(Line::from(Span::styled(
                    format!("   · Media: {name} ({mime}){cap}"),
                    MUTED,
                )));
            }
        }
    }

    // Bottom breathing line
    lines.push(Line::default());

    let view_h = area.height as usize;
    let total = lines.len();
    app.max_scroll = total.saturating_sub(view_h);
    if app.auto_follow {
        app.scroll_offset = app.max_scroll;
    } else {
        app.scroll_offset = app.scroll_offset.min(app.max_scroll);
    }

    let visible: Vec<Line<'static>> = lines
        .into_iter()
        .skip(app.scroll_offset)
        .take(view_h)
        .collect();
    frame.render_widget(Paragraph::new(visible), area);

    // "Jump to latest" indicator when scrolled up.
    if !app.auto_follow && app.scroll_offset < app.max_scroll {
        let badge = " ↓ Jump to latest (G) ";
        let bw = display_width(badge) as u16;
        if area.width > bw + 2 {
            let rect = Rect {
                x: area.x + area.width - bw - 1,
                y: area.y + area.height - 1,
                width: bw,
                height: 1,
            };
            frame.render_widget(Paragraph::new(badge).style(SEL), rect);
        }
    }
}

fn render_empty_state(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let mut lines = vec![
        Line::default(),
        Line::from(vec![
            Span::styled("  Turnout Code", BOLD),
            Span::styled(
                app.hub_version
                    .as_deref()
                    .map(|v| format!("  v{v}"))
                    .unwrap_or_default(),
                MUTED,
            ),
        ]),
        Line::from(Span::styled(format!("  Hub: {}", app.hub_url), MUTED)),
        Line::default(),
    ];

    if let Some(proj) = app.active_project() {
        lines.push(Line::from(vec![
            Span::styled("  Project: ", MUTED),
            Span::styled(proj.name.clone(), BOLD),
            Span::styled(format!("   Branch: ⎇ {}", app.current_branch_name()), INK),
        ]));
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            "  Type a message below to start a new chat on this branch, or use:",
            MUTED,
        )));
    } else if app.ws_status == WsStatus::Unauthorized {
        lines.push(Line::from(Span::styled(
            "  Sign in to connect to your Hub (/login).",
            WARN,
        )));
    } else {
        lines.push(Line::from(Span::styled(
            "  No projects found yet. Create one with `turnout projects create <name>`.",
            MUTED,
        )));
    }

    lines.push(Line::default());
    for (k, desc) in [
        (
            "Ctrl+K / Ctrl+P",
            "Command palette (projects, branches, chats)",
        ),
        ("Ctrl+N / /new  ", "Start a new chat on any branch"),
        ("Ctrl+G / /commit", "Inspect uncommitted diff and commit"),
        ("Ctrl+O / /tools", "Expand or collapse all tool calls"),
        ("Ctrl+B         ", "Toggle sidebar (Ctrl+H to focus)"),
        ("/plan /build /review", "Run a structured Turnout step"),
        ("/help          ", "Full keybindings & slash commands"),
    ] {
        lines.push(Line::from(vec![
            Span::styled(format!("    {k:<22}"), BOLD),
            Span::styled(desc, MUTED),
        ]));
    }

    frame.render_widget(Paragraph::new(lines), area);
}

fn inline_prompt_height(prompt: &InlinePromptState) -> u16 {
    match &prompt.action {
        PendingAction::Approval { options, .. } => {
            let rows = options.len().clamp(2, 6) as u16;
            rows + 4
        }
        PendingAction::Credential { .. } => 5,
        PendingAction::FamilyPaused => 4,
        PendingAction::Question { fields, .. } => {
            let field_rows = fields
                .get(prompt.selected)
                .map(|f| match &f.input {
                    FieldInput::Choice { options, .. } => options.len().min(6) as u16 + 2,
                    _ => 3,
                })
                .unwrap_or(2);
            field_rows + 4
        }
    }
}

fn render_inline_prompt(frame: &mut Frame<'_>, area: Rect, prompt: &InlinePromptState) {
    let border_style = if prompt.focused { WARN_BOLD } else { WARN };
    let title = match &prompt.action {
        PendingAction::Approval { .. } => " ■ Approval required ",
        PendingAction::Question { .. } => " ■ Agent question ",
        PendingAction::Credential { .. } => " ■ Credential request ",
        PendingAction::FamilyPaused => " ■ Subagent family paused ",
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(border_style)
        .title(Span::styled(title, WARN_BOLD));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut lines: Vec<Line<'static>> = Vec::new();
    match &prompt.action {
        PendingAction::Approval { title, options, .. } => {
            lines.push(Line::from(Span::styled(title.clone(), BOLD)));
            if options.is_empty() {
                for (i, label) in ["Approve", "Reject"].iter().enumerate() {
                    let sel = prompt.focused && prompt.selected == i;
                    let prefix = if sel { "▸ " } else { "  " };
                    lines.push(Line::from(Span::styled(
                        format!("{prefix}{}. {label}", i + 1),
                        if sel { SEL } else { INK },
                    )));
                }
            } else {
                let max_vis = 6usize;
                let sel = prompt.selected.min(options.len().saturating_sub(1));
                let start = if sel >= max_vis { sel + 1 - max_vis } else { 0 };
                for (i, opt) in options.iter().enumerate().skip(start).take(max_vis) {
                    let is_sel = prompt.focused && sel == i;
                    let prefix = if is_sel { "▸ " } else { "  " };
                    lines.push(Line::from(Span::styled(
                        format!("{prefix}{}. {}  ({})", i + 1, opt.name, opt.kind),
                        if is_sel { SEL } else { INK },
                    )));
                }
            }
            lines.push(Line::from(Span::styled(
                "↑/↓ select  Enter confirm  1-9 quick pick  y/n approve/reject  Tab composer",
                MUTED,
            )));
        }
        PendingAction::Credential {
            name, tool, reason, ..
        } => {
            lines.push(Line::from(vec![
                Span::styled(format!("{name} ({tool})"), BOLD),
                Span::styled(format!(" — {reason}"), INK),
            ]));
            let allow_st = if prompt.focused && prompt.selected == 0 {
                SEL
            } else {
                OK
            };
            let deny_st = if prompt.focused && prompt.selected == 1 {
                SEL
            } else {
                ERR
            };
            lines.push(Line::from(vec![
                Span::styled("  [ Allow ]  ", allow_st),
                Span::raw("  "),
                Span::styled("  [ Deny ]  ", deny_st),
            ]));
            lines.push(Line::from(Span::styled(
                "←/→ switch  Enter confirm  y/n quick pick  Tab composer",
                MUTED,
            )));
        }
        PendingAction::FamilyPaused => {
            lines.push(Line::from(Span::styled(
                "This chat family reached its turn limit and is paused.",
                INK,
            )));
            lines.push(Line::from(Span::styled(
                "Press Enter to continue  ·  Tab composer",
                if prompt.focused { BOLD } else { MUTED },
            )));
        }
        PendingAction::Question {
            message,
            fields,
            url,
            ..
        } => {
            lines.push(Line::from(Span::styled(message.clone(), BOLD)));
            if let Some(u) = url {
                lines.push(Line::from(Span::styled(format!("Open: {u}"), MUTED)));
            }
            if let Some(field) = fields.get(prompt.selected) {
                let label = field
                    .description
                    .as_deref()
                    .or(field.title.as_deref())
                    .unwrap_or(&field.id);
                let step = if fields.len() > 1 {
                    format!(" ({}/{})", prompt.selected + 1, fields.len())
                } else {
                    String::new()
                };
                lines.push(Line::from(Span::styled(format!("{label}{step}:"), INK)));
                match &field.input {
                    FieldInput::Choice {
                        options, multiple, ..
                    } => {
                        for (i, opt) in options.iter().take(6).enumerate() {
                            let cur = prompt.focused && i == prompt.option_cursor;
                            let checked = match prompt.question_values.get(&field.id) {
                                Some(AnswerValue::Many(v)) => v.contains(&opt.value),
                                Some(AnswerValue::Text(v)) => v == &opt.value,
                                _ => false,
                            };
                            let mark = if *multiple {
                                if checked { "[x] " } else { "[ ] " }
                            } else if cur {
                                "▸ "
                            } else {
                                "  "
                            };
                            lines.push(Line::from(Span::styled(
                                format!("  {mark}{}", opt.label),
                                if cur { SEL } else { INK },
                            )));
                        }
                    }
                    FieldInput::Boolean { .. } => {
                        let val = matches!(
                            prompt.question_values.get(&field.id),
                            Some(AnswerValue::Bool(true)) | None
                        );
                        lines.push(Line::from(vec![
                            Span::styled("  [ Yes ] ", if val { SEL } else { MUTED }),
                            Span::raw("  "),
                            Span::styled("  [ No ] ", if !val { SEL } else { MUTED }),
                        ]));
                    }
                    FieldInput::Text { .. } | FieldInput::Number { .. } => {
                        lines.push(Line::from(vec![
                            Span::styled("  > ", BOLD),
                            Span::styled(format!("{}▌", prompt.field_input), INK),
                        ]));
                    }
                }
            }
            lines.push(Line::from(Span::styled(
                "Enter submit/next  Space toggle  Tab next/composer  Ctrl+D decline",
                MUTED,
            )));
        }
    }

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn render_slash_popup(
    frame: &mut Frame<'_>,
    area: Rect,
    matches: &[crate::tui::commands::SlashCommand],
    selected: usize,
) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(RULE)
        .title(Span::styled(" Commands (Tab complete · Enter run) ", MUTED));
    let inner = block.inner(area);
    frame.render_widget(Clear, area);
    frame.render_widget(block, area);

    let max_rows = inner.height as usize;
    let sel = selected.min(matches.len().saturating_sub(1));
    let start = if sel >= max_rows && max_rows > 0 {
        sel + 1 - max_rows
    } else {
        0
    };

    let mut lines = Vec::new();
    for (idx, cmd) in matches.iter().enumerate().skip(start).take(max_rows) {
        let is_sel = idx == sel;
        let name = match &cmd.hint {
            Some(h) => format!("/{} {h}", cmd.name),
            None => format!("/{}", cmd.name),
        };
        let src = if cmd.source == CommandSource::Agent {
            " [agent]"
        } else {
            ""
        };
        let name_col = fit_width(&name, 26);
        let desc_w = (inner.width as usize).saturating_sub(28 + src.len());
        let desc = fit_width(&cmd.description, desc_w);
        if is_sel {
            lines.push(Line::from(Span::styled(
                format!("{name_col} {desc}{src}"),
                SEL,
            )));
        } else {
            lines.push(Line::from(vec![
                Span::styled(name_col, BOLD),
                Span::raw(" "),
                Span::styled(desc, MUTED),
                Span::styled(src, MUTED),
            ]));
        }
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

fn render_composer(frame: &mut Frame<'_>, area: Rect, app: &App) {
    if area.height < 3 {
        return;
    }
    let focused = app.modal.is_none()
        && !app.sidebar_focus
        && !app.inline_prompt.as_ref().is_some_and(|p| p.focused);
    let rule_style = if focused { INK } else { RULE };
    let rule = "─".repeat(area.width as usize);

    // Top rule
    frame.render_widget(
        Paragraph::new(rule.clone()).style(rule_style),
        Rect { height: 1, ..area },
    );

    let mut y = area.y + 1;

    // Optional active step pill row
    if let Some(step) = app.composer.step {
        let step_line = Line::from(vec![
            Span::styled(format!(" [{step}] "), SEL),
            Span::styled("  Esc to clear step", MUTED),
        ]);
        frame.render_widget(
            Paragraph::new(step_line),
            Rect {
                x: area.x,
                y,
                width: area.width,
                height: 1,
            },
        );
        y += 1;
    }

    let text_h = area.y + area.height - 1 - y;
    let text_area = Rect {
        x: area.x,
        y,
        width: area.width,
        height: text_h,
    };

    if app.composer.text.is_empty() {
        let placeholder = if app.active_block_id.is_some() {
            "Message agent, or type / for commands…  (Shift+Enter newline)"
        } else {
            "Start a new chat on this branch, or type / for commands…"
        };
        let line = Line::from(vec![
            Span::styled(" > ", if focused { BOLD } else { MUTED }),
            Span::styled(placeholder, MUTED),
        ]);
        frame.render_widget(Paragraph::new(line), text_area);
        if focused {
            frame.set_cursor_position((text_area.x + 3, text_area.y));
        }
    } else {
        let raw_lines: Vec<&str> = app.composer.text.split('\n').collect();
        let (cur_line, cur_col) = app.composer.cursor_line_display_col();
        let max_vis = text_h as usize;
        let skip = if cur_line >= max_vis && max_vis > 0 {
            cur_line + 1 - max_vis
        } else {
            0
        };
        let avail_w = (text_area.width as usize).saturating_sub(3).max(1);
        let h_scroll = if cur_col >= avail_w {
            cur_col + 1 - avail_w
        } else {
            0
        };
        let rendered: Vec<Line<'static>> = raw_lines
            .iter()
            .enumerate()
            .skip(skip)
            .take(max_vis)
            .map(|(i, l)| {
                let prefix = if i == 0 { " > " } else { "   " };
                let slice = if i == cur_line && h_scroll > 0 {
                    slice_display_window(l, h_scroll, avail_w)
                } else {
                    slice_display_window(l, 0, avail_w)
                };
                Line::from(vec![
                    Span::styled(prefix, if focused { BOLD } else { MUTED }),
                    Span::styled(slice, INK),
                ])
            })
            .collect();
        frame.render_widget(Paragraph::new(rendered), text_area);
        if focused {
            let cy = text_area.y + (cur_line.saturating_sub(skip)) as u16;
            let vis_col = cur_col.saturating_sub(h_scroll);
            let cx = (text_area.x + 3 + vis_col as u16).min(text_area.x + text_area.width - 1);
            frame.set_cursor_position((cx, cy));
        }
    }

    // Bottom rule
    frame.render_widget(
        Paragraph::new(rule).style(RULE),
        Rect {
            x: area.x,
            y: area.y + area.height - 1,
            width: area.width,
            height: 1,
        },
    );
}

fn render_bottom_bar(frame: &mut Frame<'_>, area: Rect, app: &App) {
    // If there is a fresh notice, show it cleanly on the left.
    if let Some((text, is_err, _)) = &app.notice {
        let st = if *is_err { ERR_BOLD } else { WARN };
        let line = Line::from(vec![
            Span::raw(" "),
            Span::styled(fit_width(text, area.width.saturating_sub(2) as usize), st),
        ]);
        frame.render_widget(Paragraph::new(line), area);
        return;
    }

    let mut left: Vec<Span<'static>> = vec![Span::raw(" ")];

    if let Some(node) = app.current_node_name() {
        left.push(Span::styled(node, MUTED));
        left.push(Span::styled(" · ", RULE));
    }
    left.push(Span::styled(harness_label(app.current_harness()), INK));
    if let Some(model) = app.current_model() {
        left.push(Span::styled(format!(" ({model})"), MUTED));
    }
    if !app.current_harness().efforts().is_empty() {
        let eff = app.current_effort();
        left.push(Span::styled(format!(" · effort:{eff}"), MUTED));
    }
    left.push(Span::styled(
        format!(" · {}", app.current_permission()),
        MUTED,
    ));

    let dirty = app.current_dirty_count();
    if dirty > 0 {
        left.push(Span::styled(format!(" · {dirty} uncommitted"), WARN));
    }

    if let Some(ports) = app
        .block_detail
        .as_ref()
        .and_then(|d| d.ports.as_ref())
        .filter(|p| !p.open.is_empty())
    {
        let pstr: Vec<String> = ports
            .open
            .iter()
            .take(3)
            .map(|o| format!(":{}", o.port))
            .collect();
        left.push(Span::styled(format!(" · {}", pstr.join(" ")), MUTED));
    }

    let hints = "^K palette  ^N new  ^G commit  ^O tools  ^B sidebar  /help ";
    let left_w: usize = left.iter().map(|s| display_width(&s.content)).sum();
    let hints_w = display_width(hints);

    let mut spans = left;
    if area.width as usize > left_w + hints_w + 2 {
        let pad = area.width as usize - left_w - hints_w;
        spans.push(Span::raw(" ".repeat(pad)));
        spans.push(Span::styled(hints, MUTED));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn centered_rect(area: Rect, pct_w: u16, pct_h: u16, min_w: u16, min_h: u16) -> Rect {
    let w = ((area.width as u32 * pct_w as u32) / 100)
        .max(min_w as u32)
        .min(area.width.saturating_sub(2) as u32) as u16;
    let h = ((area.height as u32 * pct_h as u32) / 100)
        .max(min_h as u32)
        .min(area.height.saturating_sub(2) as u32) as u16;
    Rect {
        x: area.x + (area.width.saturating_sub(w)) / 2,
        y: area.y + (area.height.saturating_sub(h)) / 2,
        width: w,
        height: h,
    }
}

fn render_modal(frame: &mut Frame<'_>, area: Rect, app: &App, modal: &Modal) {
    match modal {
        Modal::Palette {
            filter,
            kind,
            selected,
        } => {
            let rect = centered_rect(area, 64, 65, 50, 14);
            frame.render_widget(Clear, rect);
            let title = match kind {
                PaletteFilter::All => " Command Palette ",
                PaletteFilter::Projects => " Switch Project ",
                PaletteFilter::Branches => " Switch Branch ",
                PaletteFilter::Chats => " Switch Chat ",
            };
            let block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(INK)
                .title(Span::styled(title, BOLD));
            let inner = block.inner(rect);
            frame.render_widget(block, rect);

            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(1),
                    Constraint::Length(1),
                    Constraint::Min(1),
                    Constraint::Length(1),
                ])
                .split(inner);

            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(" > ", BOLD),
                    Span::styled(format!("{filter}▌"), INK),
                ])),
                chunks[0],
            );
            render_hline(frame, chunks[1]);

            let entries = app.palette_entries(filter, *kind);
            let max_rows = chunks[2].height as usize;
            let sel = (*selected).min(entries.len().saturating_sub(1));
            let start = if sel >= max_rows && max_rows > 0 {
                sel + 1 - max_rows
            } else {
                0
            };

            let mut lines = Vec::new();
            let row_w = chunks[2].width as usize;
            for (i, entry) in entries.iter().enumerate().skip(start).take(max_rows) {
                let is_sel = i == sel;
                let (tag, main, detail) = match entry {
                    PaletteEntry::Project {
                        name,
                        default_branch,
                        ..
                    } => ("project", name.clone(), format!("⎇ {default_branch}")),
                    PaletteEntry::Branch {
                        name,
                        chats,
                        dirty,
                        needs_you,
                    } => {
                        let mut d = format!("{chats} chats");
                        if *dirty > 0 {
                            d.push_str(&format!(", {dirty} uncommitted"));
                        }
                        if *needs_you > 0 {
                            d.push_str(&format!(", ■ {needs_you}"));
                        }
                        ("branch ", format!("⎇ {name}"), d)
                    }
                    PaletteEntry::Chat {
                        title,
                        branch,
                        status,
                        ..
                    } => ("chat   ", title.clone(), format!("⎇ {branch} · {status}")),
                    PaletteEntry::Command { label, detail, .. } => {
                        ("action ", label.clone(), detail.clone())
                    }
                };
                let left = format!(" {tag}  {}", fit_width(&main, row_w.saturating_sub(32)));
                let right_w = row_w.saturating_sub(display_width(&left) + 1);
                let right = fit_width(&detail, right_w);
                if is_sel {
                    lines.push(Line::from(Span::styled(format!("{left} {right}"), SEL)));
                } else {
                    lines.push(Line::from(vec![
                        Span::styled(format!(" {tag}  "), MUTED),
                        Span::styled(fit_width(&main, row_w.saturating_sub(32)), INK),
                        Span::raw(" "),
                        Span::styled(right, MUTED),
                    ]));
                }
            }
            if lines.is_empty() {
                lines.push(Line::from(Span::styled("  No matches", MUTED)));
            }
            frame.render_widget(Paragraph::new(lines), chunks[2]);
            frame.render_widget(
                Paragraph::new(" ↑/↓ navigate · Enter select · Esc close").style(MUTED),
                chunks[3],
            );
        }
        Modal::Picker {
            title,
            filter,
            items,
            selected,
            ..
        } => {
            render_picker_modal(frame, area, title, filter, items, *selected);
        }
        Modal::NewChat(form) => render_new_chat_modal(frame, area, app, form),
        Modal::CommitDiff(st) => render_commit_diff_modal(frame, area, st),
        Modal::Login(form) => render_login_modal(frame, area, form),
        Modal::Help => render_help_modal(frame, area),
    }
}

fn render_picker_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    title: &str,
    filter: &str,
    items: &[PickerItem],
    selected: usize,
) {
    let rect = centered_rect(area, 56, 55, 44, 12);
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(INK)
        .title(Span::styled(format!(" {title} "), BOLD));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .split(inner);

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" Filter: ", MUTED),
            Span::styled(format!("{filter}▌"), INK),
        ])),
        chunks[0],
    );
    render_hline(frame, chunks[1]);

    let filtered = filter_picker_items(items, filter);

    let sel = selected.min(filtered.len().saturating_sub(1));
    let max_rows = chunks[2].height as usize;
    let start = if sel >= max_rows && max_rows > 0 {
        sel + 1 - max_rows
    } else {
        0
    };
    let mut lines = Vec::new();
    for (i, it) in filtered.iter().enumerate().skip(start).take(max_rows) {
        let is_sel = i == sel;
        let mark = if it.active { "● " } else { "  " };
        let text = if it.detail.is_empty() {
            format!(" {mark}{}", it.label)
        } else {
            format!(" {mark}{}  —  {}", it.label, it.detail)
        };
        let fitted = fit_width(&text, chunks[2].width as usize);
        lines.push(Line::from(Span::styled(
            fitted,
            if is_sel { SEL } else { INK },
        )));
    }
    frame.render_widget(Paragraph::new(lines), chunks[2]);
    frame.render_widget(
        Paragraph::new(" ↑/↓ select · Enter apply · Esc cancel").style(MUTED),
        chunks[3],
    );
}

fn render_new_chat_modal(frame: &mut Frame<'_>, area: Rect, app: &App, form: &NewChatForm) {
    let rect = centered_rect(area, 62, 55, 52, 15);
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(INK)
        .title(Span::styled(" New Chat ", BOLD));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    let harness = HarnessKind::ALL[form.harness_idx];
    let perm = PermissionMode::ALL[form.perm_idx];
    let runners = app.online_runner_nodes();
    let node_name = if form.node_idx == 0 {
        "Auto (scheduler picks)".to_owned()
    } else {
        runners
            .get(form.node_idx - 1)
            .map(|n| n.name.clone())
            .unwrap_or_else(|| "Auto".into())
    };

    let rows: Vec<(&str, String, bool)> = vec![
        ("Branch", form.branch.clone(), true),
        ("From branch", form.parent_branch.clone(), true),
        ("Agent", format!("◀ {} ▶", harness_label(harness)), false),
        ("Permissions", format!("◀ {perm} ▶"), false),
        ("Node", format!("◀ {node_name} ▶"), false),
        ("Title (opt)", form.title.clone(), true),
        ("Prompt", form.prompt.clone(), true),
    ];

    let mut lines = vec![Line::default()];
    for (idx, (label, val, editable)) in rows.into_iter().enumerate() {
        let active = form.focused_field == idx;
        let lbl = format!("  {label:<14} ");
        let shown = if active && editable {
            format!("{val}▌")
        } else if val.is_empty() && editable {
            "(optional)".into()
        } else {
            val
        };
        let val_st = if active {
            SEL
        } else if shown == "(optional)" {
            MUTED
        } else {
            INK
        };
        lines.push(Line::from(vec![
            Span::styled(lbl, if active { BOLD } else { MUTED }),
            Span::styled(shown, val_st),
        ]));
    }
    lines.push(Line::default());
    lines.push(Line::from(Span::styled(
        "  Tab/↑/↓ move · ←/→ cycle · Enter create · Esc cancel",
        MUTED,
    )));
    frame.render_widget(Paragraph::new(lines), inner);
}

fn render_commit_diff_modal(frame: &mut Frame<'_>, area: Rect, st: &CommitDiffState) {
    let rect = centered_rect(area, 82, 80, 60, 18);
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(INK)
        .title(Span::styled(
            format!(" Commit & Diff · ⎇ {} ", st.branch),
            BOLD,
        ));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(5),    // Diff viewer
            Constraint::Length(1), // Divider
            Constraint::Length(2), // Commit message input
            Constraint::Length(1), // Footer hints / error
        ])
        .split(inner);

    let md_theme = MdTheme::default();
    let mut diff_lines: Vec<Line<'static>> = Vec::new();
    if st.loading {
        diff_lines.push(Line::from(Span::styled(
            "  Loading uncommitted diff…",
            MUTED,
        )));
    } else if let Some(diff) = &st.diff {
        if diff.files.is_empty() {
            diff_lines.push(Line::from(Span::styled(
                "  Working tree clean — nothing uncommitted on this branch.",
                MUTED,
            )));
        } else {
            diff_lines.push(Line::from(Span::styled(
                format!("  {} changed file(s):", diff.files.len()),
                BOLD,
            )));
            for f in &diff.files {
                diff_lines.push(Line::from(vec![
                    Span::styled(format!("  {} ", f.path), BOLD),
                    Span::styled(format!("+{} ", f.added), OK),
                    Span::styled(format!("-{}", f.deleted), ERR),
                ]));
                if let Some(patch) = &f.patch {
                    for pl in patch.lines().take(120) {
                        let mut row = vec![Span::raw("    ")];
                        row.extend(highlight_code_line(pl, "diff", &md_theme));
                        diff_lines.push(Line::from(row));
                    }
                } else if f.binary {
                    diff_lines.push(Line::from(Span::styled("    (binary file)", MUTED)));
                }
                diff_lines.push(Line::default());
            }
        }
    }

    let max_sc = diff_lines.len().saturating_sub(chunks[0].height as usize);
    let sc = st.scroll.min(max_sc);
    let vis: Vec<Line<'static>> = diff_lines
        .into_iter()
        .skip(sc)
        .take(chunks[0].height as usize)
        .collect();
    frame.render_widget(Paragraph::new(vis), chunks[0]);
    render_hline(frame, chunks[1]);

    let msg_line = if st.suggesting {
        Line::from(vec![
            Span::styled(" Message: ", BOLD),
            Span::styled("Generating suggestion…", WARN),
        ])
    } else {
        let cursor = if st.focus_message { "▌" } else { "" };
        Line::from(vec![
            Span::styled(" Message: ", if st.focus_message { BOLD } else { MUTED }),
            Span::styled(format!("{}{cursor}", st.message), INK),
        ])
    };
    let push_line = Line::from(vec![
        Span::styled(
            if st.push {
                " [x] Push after commit"
            } else {
                " [ ] Push after commit"
            },
            if st.push { BOLD } else { MUTED },
        ),
        Span::styled("   (Ctrl+P toggle · Ctrl+G suggest message)", MUTED),
    ]);
    frame.render_widget(Paragraph::new(vec![msg_line, push_line]), chunks[2]);

    if let Some(err) = &st.error {
        frame.render_widget(Paragraph::new(format!(" {err}")).style(ERR_BOLD), chunks[3]);
    } else {
        frame.render_widget(
            Paragraph::new(" Tab switch diff/message · j/k scroll · Enter commit · Esc close")
                .style(MUTED),
            chunks[3],
        );
    }
}

fn render_login_modal(frame: &mut Frame<'_>, area: Rect, form: &LoginForm) {
    let rect = centered_rect(area, 56, 40, 48, 12);
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(WARN_BOLD)
        .title(Span::styled(" Sign in to Turnout Hub ", BOLD));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    let masked = "•".repeat(form.password.chars().count());
    let rows = [
        ("Hub URL", form.hub_url.as_str()),
        ("Username", form.username.as_str()),
        ("Password", masked.as_str()),
    ];
    let mut lines = vec![Line::default()];
    for (idx, (label, val)) in rows.iter().enumerate() {
        let active = form.focused_field == idx;
        lines.push(Line::from(vec![
            Span::styled(format!("  {label:<11} "), if active { BOLD } else { MUTED }),
            Span::styled(
                if active {
                    format!("{val}▌")
                } else {
                    (*val).to_owned()
                },
                if active { SEL } else { INK },
            ),
        ]));
    }
    lines.push(Line::default());
    if form.submitting {
        lines.push(Line::from(Span::styled("  Signing in…", WARN)));
    } else if let Some(err) = &form.error {
        lines.push(Line::from(Span::styled(format!("  {err}"), ERR_BOLD)));
    }
    lines.push(Line::from(Span::styled(
        "  Tab next field · Enter sign in · Esc close",
        MUTED,
    )));
    frame.render_widget(Paragraph::new(lines), inner);
}

fn render_help_modal(frame: &mut Frame<'_>, area: Rect) {
    let rect = centered_rect(area, 68, 72, 54, 18);
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(INK)
        .title(Span::styled(" Turnout TUI — Keybindings & Commands ", BOLD));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    let rows = [
        ("Navigation", ""),
        (
            "Ctrl+K / Ctrl+P",
            "Command palette (projects, branches, chats, actions)",
        ),
        ("Ctrl+N", "Create a new chat on any branch"),
        ("Ctrl+B / Ctrl+H", "Toggle sidebar / focus sidebar tree"),
        ("Ctrl+G", "Inspect uncommitted diff & quick-commit"),
        ("Ctrl+O", "Expand or collapse all tool calls"),
        (
            "PgUp / PgDn / Wheel",
            "Scroll conversation (auto-follow pauses on scroll up)",
        ),
        (
            "G (empty input)",
            "Jump back to latest & resume auto-follow",
        ),
        ("", ""),
        ("Composer & Control", ""),
        ("Enter", "Send message / run slash command"),
        ("Shift+Enter / Ctrl+J", "Insert newline in message"),
        ("↑ / ↓", "Navigate multiline input or prompt history"),
        (
            "Tab",
            "Complete slash command / toggle approval prompt focus",
        ),
        ("Esc", "Close modal, clear input, or stop running agent"),
        (
            "Ctrl+C (×2)",
            "Clear / stop agent; press twice to exit cleanly",
        ),
        ("", ""),
        ("Slash Commands", ""),
        ("/plan /build /review", "Start a Turnout workflow step"),
        (
            "/agent /model /effort",
            "Switch harness, model, or reasoning effort",
        ),
        (
            "/branch /node /clear",
            "Move branch, change node, or clear session",
        ),
        (
            "/commit /diff /stop",
            "Commit changes, view diff, or stop running turn",
        ),
    ];

    let lines: Vec<Line<'static>> = rows
        .iter()
        .map(|(k, v)| {
            if v.is_empty() && !k.is_empty() {
                Line::from(Span::styled(format!("  {k}"), BOLD))
            } else if k.is_empty() {
                Line::default()
            } else {
                Line::from(vec![
                    Span::styled(format!("    {k:<22}"), INK),
                    Span::styled(*v, MUTED),
                ])
            }
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), inner);
}

/// Extract a horizontal slice of `s` starting at display column `skip_cols` of at most `max_cols`.
fn slice_display_window(s: &str, skip_cols: usize, max_cols: usize) -> String {
    use unicode_width::UnicodeWidthChar;
    let mut out = String::new();
    let mut col = 0usize;
    let mut taken = 0usize;
    for ch in s.chars() {
        let w = ch.width().unwrap_or(0);
        if col + w <= skip_cols {
            col += w;
            continue;
        }
        if col < skip_cols {
            // Wide char straddling left edge: skip it and pad 1 space.
            col += w;
            if taken < max_cols {
                out.push(' ');
                taken += 1;
            }
            continue;
        }
        if taken + w > max_cols {
            break;
        }
        out.push(ch);
        col += w;
        taken += w;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::args::TuiArgs;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    #[test]
    fn renders_empty_state_and_help_modal_without_panicking() {
        let backend = TestBackend::new(120, 36);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut app = App::new("http://127.0.0.1:7878".into(), None, TuiArgs::default());

        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let buf = terminal.backend().buffer().clone();
        let text: String = buf.content().iter().map(|c| c.symbol()).collect();
        assert!(text.contains("Turnout Code"));
        assert!(text.contains("turnout"));

        app.modal = Some(Modal::Help);
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let buf = terminal.backend().buffer().clone();
        let text: String = buf.content().iter().map(|c| c.symbol()).collect();
        assert!(text.contains("Keybindings"));
    }

    #[test]
    fn renders_active_chat_tools_inline_approval_and_slash_menu() {
        use turnout_protocol::ids::{BlockId, ProjectId, SessionEventId};
        use turnout_protocol::model::{
            ApprovalKind, ApprovalOption, Block, Project, SessionEvent, SessionEventType,
            SessionPayload,
        };

        let backend = TestBackend::new(120, 40);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut app = App::new("http://127.0.0.1:7878".into(), None, TuiArgs::default());

        let pid = ProjectId::new();
        let bid = BlockId::new();
        app.projects.push(Project {
            id: pid,
            name: "turnout".into(),
            bare_repo_path: "/tmp/t".into(),
            origin_url: None,
            forge: None,
            repo: None,
            default_branch: "main".into(),
            default_use_browser: true,
            default_desktop_mode: turnout_protocol::desktop::DesktopMode::Off,
            created_at: 0,
        });
        app.blocks.push(Block {
            id: bid,
            project_id: pid,
            branch: "feat/tui".into(),
            parent_branch: Some("main".into()),
            title: "Build TUI".into(),
            status: BlockStatus::NeedsApproval,
            harness: HarnessKind::ClaudeCode,
            permission_mode: PermissionMode::Auto,
            target_node_id: None,
            model: Some("sonnet".into()),
            effort: turnout_protocol::model::Effort::High,
            use_browser: true,
            desktop_mode: turnout_protocol::desktop::DesktopMode::Off,
            files_changed: 3,
            lines_added: 120,
            lines_deleted: 10,
            created_at: 0,
            updated_at: 0,
            pinned_at: None,
            work: None,
            reconciling: false,
            task: None,
            reviewer: false,
            started_by: None,
            family_paused: false,
            plan: None,
        });
        app.active_project_id = Some(pid);
        app.active_branch = Some("feat/tui".into());
        app.active_block_id = Some(bid);
        app.expand_all_tools = true;
        app.events = vec![
            SessionEvent {
                id: SessionEventId::new(),
                block_id: bid,
                seq: 1,
                event_type: SessionEventType::UserPrompt,
                payload: SessionPayload::UserPrompt {
                    text: "Implement TUI".into(),
                    attachments: vec![],
                    step: Some(turnout_protocol::model::StepKind::Build),
                },
                turn: None,
                created_at: 1000,
            },
            SessionEvent {
                id: SessionEventId::new(),
                block_id: bid,
                seq: 2,
                event_type: SessionEventType::ToolCall,
                payload: SessionPayload::ToolCall {
                    tool_call_id: "tc1".into(),
                    title: "Ran cargo test".into(),
                    status: "completed".into(),
                    raw: serde_json::json!({"rawInput": {"command": "cargo test"}, "rawOutput": "ok 10 passed"}),
                },
                turn: None,
                created_at: 2000,
            },
            SessionEvent {
                id: SessionEventId::new(),
                block_id: bid,
                seq: 3,
                event_type: SessionEventType::AgentMsg,
                payload: SessionPayload::AgentMsg {
                    text: "Done! Here is the summary:\n\n```rust\nfn main() {}\n```".into(),
                    harness: HarnessKind::ClaudeCode,
                },
                turn: None,
                created_at: 3000,
            },
            SessionEvent {
                id: SessionEventId::new(),
                block_id: bid,
                seq: 4,
                event_type: SessionEventType::ApprovalReq,
                payload: SessionPayload::ApprovalReq {
                    request_id: "req1".into(),
                    title: "Allow git push?".into(),
                    options: vec![ApprovalOption {
                        id: "allow".into(),
                        name: "Allow once".into(),
                        kind: ApprovalKind::AllowOnce,
                    }],
                },
                turn: None,
                created_at: 4000,
            },
        ];
        app.sync_inline_prompt();

        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let buf = terminal.backend().buffer().clone();
        let text: String = buf.content().iter().map(|c| c.symbol()).collect();
        assert!(text.contains("Build TUI"));
        assert!(text.contains("Ran cargo test"));
        assert!(text.contains("Allow git push?"));
        assert!(text.contains("Allow once"));

        // Typing `/` opens the slash completion menu cleanly too.
        app.composer.set_text("/pl".into());
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let buf = terminal.backend().buffer().clone();
        let text: String = buf.content().iter().map(|c| c.symbol()).collect();
        assert!(text.contains("/plan"));
    }

    #[test]
    fn composer_scrolls_horizontally_and_picker_renders_fuzzy_matches() {
        use crate::tui::state::PickerKind;

        let backend = TestBackend::new(40, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut app = App::new("http://127.0.0.1:7878".into(), None, TuiArgs::default());
        app.sidebar_open = false;

        // Long single line (>40 cols) scrolls horizontally so tail stays visible.
        app.composer
            .set_text("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaTAIL_VISIBLE".into());
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let buf = terminal.backend().buffer().clone();
        let text: String = buf.content().iter().map(|c| c.symbol()).collect();
        assert!(text.contains("TAIL_VISIBLE"));

        // Fuzzy picker filter `cc` renders Claude Code identically to state selection.
        app.open_picker(PickerKind::Agent);
        if let Some(Modal::Picker { filter, .. }) = &mut app.modal {
            *filter = "cc".into();
        }
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let buf = terminal.backend().buffer().clone();
        let text: String = buf.content().iter().map(|c| c.symbol()).collect();
        assert!(text.contains("Claude Code"));
    }
}
