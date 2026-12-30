//! The conversation in words, for an agent that has to go on with it without having seen it:
//! another agent than before, a new session after a move or after the user went back, or one
//! that was away for a while.

use super::ops::truncate;
use std::collections::{HashMap, HashSet};
use turnout_protocol::{
    ids::SessionEventId,
    model::{Block, CheckState, HarnessKind, SessionEvent, SessionPayload},
    plans::PlanStatus,
    questions::{self, AnswerAction, QuestionField},
};

/// Characters. Pinned messages and the first one always fit; the rest gets what they leave, but
/// at least [`RECENT`].
const BUDGET: usize = 100_000;
const RECENT: usize = BUDGET / 3;
/// One message, unless it is kept in full.
const MESSAGE: usize = 25_000;
const TITLE: usize = 200;
/// Output of one tool call of the last turn.
const OUTPUT: usize = 1_500;

#[derive(Clone, Copy, PartialEq)]
enum Speaker {
    User,
    Agent(HarnessKind),
    Turnout,
}

struct Entry {
    speaker: Speaker,
    text: String,
    tool: bool,
    /// Never left out.
    keep: bool,
    /// Of the turn that the agent goes on with.
    last_turn: bool,
}

/// A message to the agent: the user's, or another chat's.
pub(super) fn is_message(e: &SessionEvent) -> bool {
    match &e.payload {
        SessionPayload::UserPrompt { .. } => true,
        SessionPayload::AgentMessage { to, .. } => *to == e.block_id,
        _ => false,
    }
}

/// The whole conversation of a chat in words, for another chat that reads or forks it, within
/// the same budget as a transcript for an agent that has to go on with it.
pub(super) fn digest(events: &[SessionEvent], pins: &HashSet<SessionEventId>) -> String {
    render(entries(events, pins, &[]), None)
}

pub(super) fn label(h: HarnessKind) -> &'static str {
    match h {
        HarnessKind::ClaudeCode => "Claude Code",
        HarnessKind::Codex => "Codex",
        HarnessKind::Antigravity => "Antigravity",
        HarnessKind::Opencode => "OpenCode",
        HarnessKind::Kimi => "Kimi Code",
        HarnessKind::Copilot => "GitHub Copilot",
        HarnessKind::Grok => "Grok Build",
        HarnessKind::Qwen => "Qwen Code",
    }
}

/// What an agent session has to be told that has been given the messages `known`, all of which
/// are still in `events`, which are in the order of the conversation. `next` are messages it is about to get. `None`: it knows everything.
pub(super) fn missed(
    b: &Block,
    events: &[SessionEvent],
    pins: &HashSet<SessionEventId>,
    reader: HarnessKind,
    known: &[SessionEventId],
    next: &[SessionEventId],
) -> Option<String> {
    // It gets later ones after these.
    let mut seen = false;
    let mut next = next.to_vec();
    for e in events {
        if next.contains(&e.id) {
            seen = true;
        } else if seen && is_message(e) {
            next.push(e.id);
        }
    }
    let next = next.as_slice();
    let rest = match known.last() {
        None => events,
        Some(last) => {
            let at = events.iter().position(|e| e.id == *last)?;
            let after = &events[at + 1..];
            // What follows is the session's own answer, up to where somebody else comes in.
            let news = after.iter().position(|e| match &e.payload {
                _ if is_message(e) => !next.contains(&e.id),
                SessionPayload::Handoff { .. } => true,
                SessionPayload::Moved { context, .. } => !context.is_empty(),
                SessionPayload::Check { state, .. } => finished(*state),
                _ => false,
            })?;
            &after[news..]
        }
    };
    let entries = entries(rest, pins, next);
    let said = entries.iter().any(|e| e.speaker != Speaker::Turnout);
    if entries.is_empty() || (known.is_empty() && !said) {
        return None;
    }
    let text = render(entries, Some(reader));
    Some(if known.is_empty() {
        format!(
            "You are continuing a chat that is well under way, with the same user. You can't see \
             its earlier messages, so here they are. What you did yourself is under \"You\". The \
             files are as that work left them. Simply go on as if you had been here all along: \
             don't sum this up or mention it.\n\nChat: {}\nBranch: {}\n\n<conversation>\n{text}\n\
             </conversation>",
            b.title, b.branch
        )
    } else if said {
        format!(
            "Since your last turn this chat went on without you, and files may have changed. This \
             is what happened. Simply go on: don't sum it up or mention it.\n\n<conversation>\n\
             {text}\n</conversation>"
        )
    } else {
        text
    })
}

fn entries(
    events: &[SessionEvent],
    pins: &HashSet<SessionEventId>,
    next: &[SessionEventId],
) -> Vec<Entry> {
    let is_prompt = |e: &&SessionEvent| is_message(e) && !next.contains(&e.id);
    let first = events.iter().find(is_prompt).map(|e| e.id);
    let last = events.iter().rposition(|e| is_prompt(&e));
    let last_move = events
        .iter()
        .rev()
        .find(|e| matches!(e.payload, SessionPayload::Moved { .. }))
        .map(|e| e.id);
    let last_check = events
        .iter()
        .rev()
        .find(|e| matches!(e.payload, SessionPayload::Check { state, .. } if finished(state)))
        .map(|e| e.id);

    // A tool call is reported again and again while it runs; it is told where it began.
    let mut calls: HashMap<&str, (String, &str, &serde_json::Value)> = HashMap::new();
    let mut answers: HashMap<&str, &str> = HashMap::new();
    let mut granted = HashMap::new();
    let mut asked: HashMap<&str, &[QuestionField]> = HashMap::new();
    // A subagent is told once, where it began, as it ended up.
    let mut subs: HashMap<&str, &SessionPayload> = HashMap::new();
    // Of each task list only the latest counts.
    let mut lists: HashMap<(Option<&str>, &str), SessionEventId> = HashMap::new();
    for e in events {
        match &e.payload {
            SessionPayload::Plan {
                plan_id,
                session_id,
                ..
            } => {
                lists.insert((session_id.as_deref(), plan_id), e.id);
            }
            SessionPayload::Subagent { session_id, .. } => {
                subs.insert(session_id, &e.payload);
            }
            SessionPayload::ToolCall {
                tool_call_id,
                title,
                status,
                raw,
            } => {
                let c = calls
                    .entry(tool_call_id)
                    .or_insert_with(|| (String::new(), status, raw));
                (c.1, c.2) = (status, raw);
                if !title.trim().is_empty() {
                    c.0 = title.split_whitespace().collect::<Vec<_>>().join(" ");
                }
            }
            SessionPayload::ApprovalRes { request_id, choice } => {
                answers.insert(request_id, choice);
            }
            SessionPayload::CredentialRes {
                request_id,
                allowed,
            } => {
                granted.insert(*request_id, *allowed);
            }
            SessionPayload::Question {
                request_id, fields, ..
            } => {
                asked.insert(request_id, fields);
            }
            _ => {}
        }
    }

    let mut agent = events.iter().find_map(|e| match &e.payload {
        SessionPayload::AgentMsg { harness, .. } => Some(*harness),
        SessionPayload::Handoff { from, .. } => Some(*from),
        _ => None,
    });
    let mut out = Vec::new();
    for (i, e) in events.iter().enumerate() {
        let last_turn = last.is_none_or(|l| i > l);
        let pinned = pins.contains(&e.id);
        let mut push = |speaker, text: String, tool, keep| {
            out.push(Entry {
                speaker,
                text: if keep { text } else { shorten(&text, MESSAGE) },
                tool,
                keep,
                last_turn,
            });
        };
        let by_agent = agent.map_or(Speaker::Turnout, Speaker::Agent);
        match &e.payload {
            SessionPayload::UserPrompt {
                text,
                attachments,
                step,
            } if !next.contains(&e.id) => {
                let mut text = text.trim().to_owned();
                if let Some(s) = step {
                    text = format!("({} step) {text}", s.as_str());
                }
                if !attachments.is_empty() {
                    text = format!(
                        "{text}\n(Attached from the artifacts: {})",
                        attachments.join(", ")
                    );
                }
                push(Speaker::User, text, false, pinned || Some(e.id) == first);
            }
            // What another chat said to this one counts like what the user said; what this one
            // wrote to others is something it did.
            SessionPayload::AgentMessage {
                from,
                to,
                from_title,
                to_title,
                text,
                kind,
                ..
            } => {
                if *to == e.block_id {
                    if !next.contains(&e.id) {
                        let told = super::agents::told(*from, *to, from_title, *kind, text);
                        push(Speaker::User, told, false, pinned || Some(e.id) == first);
                    }
                } else {
                    let line = format!(
                        "- wrote to the chat \"{}\" ({to}): {}",
                        truncate(to_title, TITLE),
                        shorten(text.trim(), OUTPUT)
                    );
                    push(by_agent, line, true, false);
                }
            }
            SessionPayload::AgentMsg { text, harness } => {
                agent = Some(*harness);
                if !text.trim().is_empty() {
                    push(
                        Speaker::Agent(*harness),
                        text.trim().to_owned(),
                        false,
                        pinned,
                    );
                }
            }
            SessionPayload::ToolCall { tool_call_id, .. } => {
                let Some((title, status, raw)) = calls.remove(tool_call_id.as_str()) else {
                    continue;
                };
                // Turnout's own notes are for the user.
                if raw.get("turnout").is_some() {
                    continue;
                }
                let title = match title.is_empty() {
                    true => "a tool",
                    false => &title,
                };
                let mut line = format!(
                    "- [{}] {}",
                    status.replace('_', " "),
                    truncate(title, TITLE)
                );
                if last_turn && let Some(o) = output(raw) {
                    for l in shorten(&o, OUTPUT).lines() {
                        line.push_str("\n    ");
                        line.push_str(l);
                    }
                }
                push(by_agent, line, true, false);
            }
            // What a subagent said and did stays in its own track; only its result counts.
            SessionPayload::Subagent { session_id, .. } => {
                let Some(SessionPayload::Subagent {
                    title,
                    state,
                    stop_reason,
                    result,
                    ..
                }) = subs.remove(session_id.as_str())
                else {
                    continue;
                };
                let title = match title.trim().is_empty() {
                    true => "a subagent",
                    false => title.trim(),
                };
                let mut line = format!("- subagent {} [{state}", truncate(title, TITLE));
                if let Some(r) = stop_reason {
                    line.push_str(&format!(", {}", r.replace('_', " ")));
                }
                line.push(']');
                if let Some(r) = result.as_deref().map(str::trim).filter(|r| !r.is_empty()) {
                    line.push_str(" and said:");
                    for l in shorten(r, OUTPUT).lines() {
                        line.push_str("\n    ");
                        line.push_str(l);
                    }
                }
                push(by_agent, line, true, false);
            }
            SessionPayload::SubagentMsg { .. } | SessionPayload::SubagentTool { .. } => {}
            SessionPayload::Plan {
                plan_id,
                session_id,
                entries,
            } if !entries.is_empty()
                && lists.get(&(session_id.as_deref(), plan_id.as_str())) == Some(&e.id) =>
            {
                let mut line = "- task list:".to_owned();
                for item in entries {
                    let mark = match item.status {
                        PlanStatus::Completed => "x",
                        PlanStatus::InProgress => "~",
                        PlanStatus::Pending => " ",
                    };
                    line.push_str(&format!("\n  [{mark}] {}", truncate(&item.content, TITLE)));
                }
                push(by_agent, line, true, false);
            }
            SessionPayload::Plan { .. } => {}
            SessionPayload::ApprovalReq {
                request_id,
                title,
                options,
            } => {
                let answer = answers.get(request_id.as_str()).map_or("no answer", |a| {
                    options
                        .iter()
                        .find(|o| o.id == **a)
                        .map_or(*a, |o| o.name.as_str())
                });
                let line = format!("- Asked the user: {} ({answer})", truncate(title, TITLE));
                push(by_agent, line, true, false);
            }
            SessionPayload::CredentialReq {
                request_id, name, ..
            } => {
                let answer = match granted.get(request_id) {
                    Some(true) => "allowed",
                    Some(false) => "denied",
                    None => "no answer",
                };
                let line = format!(
                    "- Asked for the credential {} ({answer})",
                    truncate(name, TITLE)
                );
                push(by_agent, line, true, false);
            }
            SessionPayload::Question { message, url, .. } => {
                let mut line = format!("Asked the user: {}", message.trim());
                if let Some(u) = url {
                    line.push_str(&format!(" (a page to open: {u})"));
                }
                push(by_agent, line, false, false);
            }
            // Closed without an answer, or sent as a message of its own.
            SessionPayload::Answer {
                request_id,
                answer,
                note: None,
            } if answer.action == AnswerAction::Accept => {
                let fields = asked.get(request_id.as_str()).copied().unwrap_or_default();
                push(
                    Speaker::User,
                    questions::describe(fields, answer),
                    false,
                    false,
                );
            }
            SessionPayload::Answer { .. } => {}
            SessionPayload::Artifact { path, deleted } => {
                let did = if *deleted { "deleted" } else { "wrote" };
                let line = format!("- {did} {} in the artifacts", truncate(path, TITLE));
                push(by_agent, line, true, false);
            }
            // What came with a tool's result is part of that call.
            SessionPayload::Media {
                name,
                caption,
                tool_call_id: None,
                ..
            } => {
                let mut line = format!("- showed the user {}", truncate(name, TITLE));
                if let Some(c) = caption {
                    line.push_str(&format!(": {}", truncate(c, TITLE)));
                }
                push(by_agent, line, true, false);
            }
            SessionPayload::Media { .. } => {}
            SessionPayload::Verdict { ok, problems, .. } => {
                let line = match ok {
                    true => "- verdict of the review: good".to_owned(),
                    false => format!(
                        "- verdict of the review, problems:\n  - {}",
                        problems.join("\n  - ")
                    ),
                };
                push(by_agent, line, true, false);
            }
            SessionPayload::Handoff { to, .. } => agent = Some(*to),
            SessionPayload::Moved {
                from_branch,
                to_branch,
                from_node,
                to_node,
                context,
                ..
            } => {
                let mut to = match from_branch == to_branch {
                    true => String::new(),
                    false => format!(" from {from_branch} to {to_branch}"),
                };
                if let Some(n) = to_node
                    && to_node != from_node
                {
                    to.push_str(&format!(" to the machine {n}"));
                }
                let text = format!("The chat moved{to}. {context}");
                push(
                    Speaker::Turnout,
                    text.trim_end().to_owned(),
                    false,
                    Some(e.id) == last_move,
                );
            }
            SessionPayload::Check {
                command,
                state,
                exit_code,
                duration_ms,
                output,
                ..
            } if finished(*state) => {
                let how = match (state, exit_code) {
                    (CheckState::Passed, _) => "passed".to_owned(),
                    (CheckState::TimedOut, _) => format!(
                        "did not finish within {} minutes and was stopped",
                        duration_ms / 60_000
                    ),
                    (_, Some(code)) => format!("failed (exit code {code})"),
                    _ => "failed".to_owned(),
                };
                let mut text = format!(
                    "Turnout ran the repository's check after that: `{}` {how}.",
                    truncate(command, TITLE)
                );
                let output = output.trim();
                if *state != CheckState::Passed && Some(e.id) == last_check && !output.is_empty() {
                    text.push_str("\nThe end of its output:\n```\n");
                    text.push_str(&tail(output, OUTPUT));
                    text.push_str("\n```");
                }
                push(Speaker::Turnout, text, true, false);
            }
            // The step's brief, for an agent that wasn't given the message: what it was told.
            SessionPayload::StepBrief { brief, .. }
                if !e.turn.is_some_and(|t| next.contains(&t)) =>
            {
                push(
                    Speaker::Turnout,
                    format!("With that message Turnout told the agent: {brief}"),
                    false,
                    pinned,
                )
            }
            SessionPayload::Cleared {} => push(
                Speaker::Turnout,
                "The user cleared the chat here: the agent started over, and what came before is no longer part of its conversation.".into(),
                true,
                false,
            ),
            SessionPayload::UserPrompt { .. }
            | SessionPayload::StepBrief { .. }
            | SessionPayload::Check { .. }
            | SessionPayload::Diff { .. }
            | SessionPayload::ApprovalRes { .. }
            | SessionPayload::CredentialRes { .. } => {}
        }
    }
    out
}

fn render(entries: Vec<Entry>, reader: Option<HarnessKind>) -> String {
    let size = |e: &Entry| e.text.chars().count() + 2;
    let kept: usize = entries.iter().filter(|e| e.keep).map(size).sum();
    let budget = BUDGET.saturating_sub(kept).max(RECENT);
    let mut used: usize = entries.iter().filter(|e| !e.keep).map(size).sum();
    let mut gone = vec![false; entries.len()];
    // What was done matters less than what was said, and both less the longer ago it was.
    let droppable = |tools: bool| {
        entries
            .iter()
            .enumerate()
            .filter(move |(_, e)| !e.keep && (e.tool && !e.last_turn) == tools)
    };
    for (i, e) in droppable(true).chain(droppable(false)) {
        if used <= budget {
            break;
        }
        gone[i] = true;
        used -= size(e);
    }

    let mut s = String::new();
    let (mut speaker, mut tool, mut skipped) = (None, false, 0);
    for (e, gone) in entries.iter().zip(gone) {
        if gone {
            skipped += 1;
            continue;
        }
        if skipped > 0 {
            s.push_str(&left_out(skipped));
            (speaker, skipped) = (None, 0);
        }
        if speaker != Some(e.speaker) {
            s.push_str(match (s.is_empty(), e.speaker) {
                (true, _) => "",
                _ => "\n\n",
            });
            match e.speaker {
                Speaker::User => s.push_str("## User\n\n"),
                Speaker::Agent(h) if Some(h) == reader => s.push_str("## You\n\n"),
                Speaker::Agent(h) if reader.is_none() => {
                    s.push_str(&format!("## {}\n\n", label(h)))
                }
                Speaker::Agent(h) => s.push_str(&format!("## {} (another agent)\n\n", label(h))),
                Speaker::Turnout => {}
            }
        } else {
            s.push_str(if tool && e.tool { "\n" } else { "\n\n" });
        }
        s.push_str(&e.text);
        (speaker, tool) = (Some(e.speaker), e.tool);
    }
    if skipped > 0 {
        s.push_str(&left_out(skipped));
    }
    s
}

fn finished(s: CheckState) -> bool {
    !matches!(s, CheckState::Running | CheckState::Stopped)
}

/// The last `max` characters: the end of a check's output says what went wrong.
fn tail(s: &str, max: usize) -> String {
    let n = s.chars().count();
    match n <= max {
        true => s.to_owned(),
        false => format!("[…]\n{}", s.chars().skip(n - max).collect::<String>()),
    }
}

fn left_out(n: usize) -> String {
    let what = if n == 1 { "entry" } else { "entries" };
    format!("\n\n[… {n} {what} left out here …]")
}

/// Keeps both ends: the last lines of an output usually say how it went.
fn shorten(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        return s.to_owned();
    }
    let half = max / 2;
    let head: String = s.chars().take(half).collect();
    let tail: String = s.chars().skip(n - half).collect();
    format!("{head}\n[… {} characters left out …]\n{tail}", n - 2 * half)
}

/// What a tool call printed or changed, out of its ACP payload.
fn output(raw: &serde_json::Value) -> Option<String> {
    let text = |v: &serde_json::Value| v.as_str().map(str::to_owned);
    let content = raw.get("content").and_then(|c| c.as_array());
    let mut parts: Vec<String> = Vec::new();
    for c in content.into_iter().flatten() {
        match c.get("type").and_then(|t| t.as_str()) {
            Some("diff") => {
                let side = |key: &str, sign: &str| -> String {
                    let t = c.get(key).and_then(|t| t.as_str()).unwrap_or_default();
                    t.lines().map(|l| format!("{sign}{l}\n")).collect()
                };
                parts.push(format!("{}{}", side("oldText", "-"), side("newText", "+")));
            }
            Some("content") => parts.extend(c.pointer("/content/text").and_then(text)),
            _ => {}
        }
    }
    if parts.is_empty() {
        parts.extend(raw.get("rawOutput").and_then(text));
    }
    let s = parts.join("\n").trim().to_owned();
    (!s.is_empty()).then_some(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use turnout_protocol::{
        ids::{BlockId, ProjectId},
        model::{BlockStatus, PermissionMode},
    };

    const CLAUDE: HarnessKind = HarnessKind::ClaudeCode;
    const CODEX: HarnessKind = HarnessKind::Codex;

    fn block() -> Block {
        Block {
            id: BlockId::new(),
            project_id: ProjectId::new(),
            branch: "feat/login".into(),
            parent_branch: None,
            title: "Login form".into(),
            status: BlockStatus::Running,
            harness: CLAUDE,
            permission_mode: PermissionMode::Auto,
            target_node_id: None,
            model: None,
            effort: turnout_protocol::model::Effort::DEFAULT,
            use_browser: true,
            desktop_mode: turnout_protocol::desktop::DesktopMode::Isolated,
            files_changed: 0,
            lines_added: 0,
            lines_deleted: 0,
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
        }
    }

    #[derive(Default)]
    struct Chat(Vec<SessionEvent>);
    impl Chat {
        fn add(&mut self, payload: SessionPayload) -> SessionEventId {
            let id = SessionEventId::new();
            self.0.push(SessionEvent {
                id,
                block_id: BlockId::new(),
                seq: self.0.len() as i64 + 1,
                event_type: payload.event_type(),
                payload,
                turn: None,
                created_at: 0,
            });
            id
        }
        fn user(&mut self, text: &str) -> SessionEventId {
            self.add(SessionPayload::UserPrompt {
                text: text.into(),
                attachments: vec![],
                step: None,
            })
        }
        fn agent(&mut self, harness: HarnessKind, text: &str) -> SessionEventId {
            let text = text.into();
            self.add(SessionPayload::AgentMsg { text, harness })
        }
        fn tool(&mut self, id: &str, title: &str, status: &str, output: &str) {
            self.add(SessionPayload::ToolCall {
                tool_call_id: id.into(),
                title: title.into(),
                status: status.into(),
                raw: json!({ "rawOutput": output }),
            });
        }
        fn handoff(&mut self, from: HarnessKind, to: HarnessKind) {
            self.add(SessionPayload::Handoff { from, to });
        }
        fn tell(
            &self,
            reader: HarnessKind,
            pins: &[SessionEventId],
            known: &[SessionEventId],
            next: &[SessionEventId],
        ) -> Option<String> {
            let pins = pins.iter().copied().collect();
            missed(&block(), &self.0, &pins, reader, known, next)
        }
    }

    #[test]
    fn a_whole_conversation_for_another_agent() {
        let mut c = Chat::default();
        c.user("Add a login form");
        c.tool("t1", "Read", "pending", "");
        c.tool("t1", "Read src/app.tsx", "completed", "long file");
        c.agent(CLAUDE, "Done, it is in `Login.tsx`.");
        c.user("Now test it");
        c.tool("t2", "npm test", "failed", "1 failed");
        c.agent(CLAUDE, "One test fails.");
        c.handoff(CLAUDE, CODEX);
        let next = c.user("Fix that");

        let s = c.tell(CODEX, &[], &[], &[next]).unwrap();
        assert!(s.contains("Chat: Login form\nBranch: feat/login"), "{s}");
        let body = s.split("<conversation>\n").nth(1).unwrap();
        assert_eq!(
            body.split("\n</conversation>").next().unwrap(),
            "## User\n\nAdd a login form\n\n\
             ## Claude Code (another agent)\n\n- [completed] Read src/app.tsx\n\n\
             Done, it is in `Login.tsx`.\n\n\
             ## User\n\nNow test it\n\n\
             ## Claude Code (another agent)\n\n- [failed] npm test\n    1 failed\n\n\
             One test fails."
        );
        assert!(
            !s.contains("Fix that"),
            "it gets that as the message itself"
        );
        assert!(
            c.tell(CLAUDE, &[], &[], &[next])
                .unwrap()
                .contains("## You\n\n- [")
        );
    }

    #[test]
    fn files_in_the_artifacts_are_a_line() {
        let mut c = Chat::default();
        c.add(SessionPayload::UserPrompt {
            text: "Plan it".into(),
            attachments: vec!["uploads/sketch.png".into()],
            step: None,
        });
        c.add(SessionPayload::Artifact {
            path: "plans/login.md".into(),
            deleted: false,
        });
        c.agent(CLAUDE, "The plan is written.");
        let next = c.user("Go");
        let s = c.tell(CODEX, &[], &[], &[next]).unwrap();
        assert!(
            s.contains("Plan it\n(Attached from the artifacts: uploads/sketch.png)"),
            "{s}"
        );
        assert!(
            s.contains("- wrote plans/login.md in the artifacts\n\nThe plan"),
            "{s}"
        );
    }

    #[test]
    fn a_subagent_is_told_by_its_result_only() {
        use turnout_protocol::model::SubagentState;
        let mut c = Chat::default();
        c.user("Where is the parser?");
        let sub = |state, result: Option<&str>| SessionPayload::Subagent {
            session_id: "child".into(),
            parent: None,
            title: "Find the parser".into(),
            description: None,
            state,
            stop_reason: Some("end_turn".into()),
            error: None,
            prompt: Some("Look in src".into()),
            result: result.map(Into::into),
            can_cancel: false,
            harness: CLAUDE,
        };
        c.add(sub(SubagentState::Running, None));
        c.add(SessionPayload::SubagentMsg {
            session_id: "child".into(),
            text: "reading files".into(),
            harness: CLAUDE,
        });
        c.add(SessionPayload::SubagentTool {
            session_id: "child".into(),
            tool_call_id: "c1".into(),
            title: "Read src/lib.rs".into(),
            status: "completed".into(),
            raw: json!({ "rawOutput": "fn main" }),
        });
        c.add(sub(SubagentState::Idle, Some("It is in src/lib.rs.")));
        c.agent(CLAUDE, "Found it.");
        let next = c.user("Thanks, now fix it");
        let s = c.tell(CODEX, &[], &[], &[next]).unwrap();
        assert!(
            s.contains(
                "- subagent Find the parser [idle, end turn] and said:\n    It is in src/lib.rs."
            ),
            "{s}"
        );
        assert_eq!(s.matches("Find the parser").count(), 1, "{s}");
        assert!(
            !s.contains("reading files") && !s.contains("fn main"),
            "{s}"
        );
    }

    #[test]
    fn nothing_to_tell_at_the_start() {
        let mut c = Chat::default();
        let p = c.user("Hi");
        assert_eq!(c.tell(CLAUDE, &[], &[], &[p]), None);
    }

    #[test]
    fn a_returning_agent_only_hears_what_it_missed() {
        let mut c = Chat::default();
        let p1 = c.user("one");
        c.agent(CLAUDE, "first answer");
        let p2 = c.user("two");
        assert_eq!(c.tell(CLAUDE, &[], &[p1], &[p2]), None);
        c.agent(CLAUDE, "second answer");
        c.handoff(CLAUDE, CODEX);
        c.user("three");
        c.agent(CODEX, "third answer");
        c.handoff(CODEX, CLAUDE);
        let p4 = c.user("four");
        let s = c.tell(CLAUDE, &[], &[p1, p2], &[p4]).unwrap();
        assert!(s.contains("## User\n\nthree\n\n## Codex (another agent)\n\nthird answer"));
        assert!(
            !s.contains("answer\n\n## You") && !s.contains("second"),
            "{s}"
        );
        assert!(!s.contains("four"));
    }

    #[test]
    fn a_move_is_told_in_its_own_words() {
        let mut c = Chat::default();
        let p1 = c.user("one");
        c.agent(CLAUDE, "answer");
        let moved = |context: &str| SessionPayload::Moved {
            from_branch: "main".into(),
            to_branch: "fix".into(),
            from_node: Some("pc".into()),
            to_node: Some("pc".into()),
            note: None,
            context: context.into(),
        };
        c.add(moved(""));
        assert_eq!(c.tell(CLAUDE, &[], &[p1], &[]), None, "it moved itself");
        c.add(moved("Look at the files."));
        assert_eq!(
            c.tell(CLAUDE, &[], &[p1], &[]).unwrap(),
            "The chat moved from main to fix. Look at the files."
        );
        assert!(c.tell(CLAUDE, &[], &[], &[]).unwrap().contains("Look at"));
    }

    #[test]
    fn the_check_is_news_in_brief() {
        let check = |state: CheckState, code: Option<i32>, output: &str| SessionPayload::Check {
            check_id: "c".into(),
            command: "make test".into(),
            state,
            exit_code: code,
            duration_ms: 42_000,
            output: output.into(),
            commit: "abc".into(),
            snapshot: None,
        };
        let mut c = Chat::default();
        let p1 = c.user("one");
        c.agent(CLAUDE, "all tests pass");
        c.add(check(CheckState::Running, None, ""));
        assert_eq!(c.tell(CLAUDE, &[], &[p1], &[]), None, "still running");
        let long = format!("{}\nerror: 2 tests failed", "x".repeat(5_000));
        c.add(check(CheckState::Failed, Some(2), &long));
        let s = c.tell(CLAUDE, &[], &[p1], &[]).unwrap();
        assert!(
            s.starts_with(
                "Turnout ran the repository's check after that: `make test` failed (exit code 2)."
            ) && s.ends_with("error: 2 tests failed\n```"),
            "{s}"
        );
        assert!(s.len() < OUTPUT + 300, "only its end");

        // An older failure is told without its output.
        c.add(check(CheckState::Passed, Some(0), "ok"));
        let s = c.tell(CLAUDE, &[], &[p1], &[]).unwrap();
        assert!(
            !s.contains("tests failed") && s.ends_with("`make test` passed."),
            "{s}"
        );
        c.add(check(CheckState::Stopped, None, ""));
        let s = c.tell(CODEX, &[], &[], &[]).unwrap();
        assert!(
            s.contains("`make test` passed.") && !s.contains("stopped"),
            "{s}"
        );
    }

    #[test]
    fn notes_for_the_user_and_requests() {
        use turnout_protocol::model::{ApprovalKind, ApprovalOption};
        let mut c = Chat::default();
        c.user("go");
        c.add(SessionPayload::ToolCall {
            tool_call_id: "setup".into(),
            title: "Ran the setup".into(),
            status: "completed".into(),
            raw: json!({ "turnout": "setup", "output": "x" }),
        });
        c.add(SessionPayload::ApprovalReq {
            request_id: "r".into(),
            title: "rm -rf build".into(),
            options: vec![ApprovalOption {
                id: "o1".into(),
                name: "Yes, once".into(),
                kind: ApprovalKind::AllowOnce,
            }],
        });
        c.add(SessionPayload::ApprovalRes {
            request_id: "r".into(),
            choice: "o1".into(),
        });
        c.agent(CLAUDE, "ok");
        let s = c.tell(CLAUDE, &[], &[], &[]).unwrap();
        assert!(!s.contains("setup"), "{s}");
        assert!(
            s.contains("- Asked the user: rm -rf build (Yes, once)"),
            "{s}"
        );
    }

    #[test]
    fn long_chats_lose_old_tools_first_then_old_messages() {
        let mut c = Chat::default();
        let long = |what: &str| format!("{what} {}", "x".repeat(9_000));
        c.user(&long("FIRST"));
        let mut pin = None;
        for i in 0..20 {
            c.tool(&format!("t{i}"), &format!("tool {i}."), "completed", "out");
            let id = c.agent(CLAUDE, &long(&format!("answer {i}.")));
            if i == 2 {
                pin = Some(id);
            }
            c.user(&format!("question {i}."));
        }
        c.tool("last", "the last tool", "completed", &"y".repeat(5_000));
        let s = c.tell(CODEX, &[pin.unwrap()], &[], &[]).unwrap();
        assert!(s.chars().count() < BUDGET + 2_000);
        assert!(s.contains(&long("FIRST")) && s.contains(&long("answer 2.")));
        assert!(!s.contains("answer 1.") && !s.contains("answer 3."));
        assert!(!s.contains("tool 18.") && s.contains("the last tool"));
        assert!(s.contains("question 19.") && s.contains("answer 19."));
        assert!(s.contains("entries left out here"));
        assert!(s.contains("characters left out"), "long output is cut");
    }

    #[test]
    fn pins_are_whole_and_never_push_out_what_was_said_last() {
        let mut c = Chat::default();
        c.user("start");
        let huge = format!("PIN{}END", "p".repeat(2 * BUDGET));
        let pin = c.agent(CLAUDE, &huge);
        c.user("and then?");
        c.agent(CLAUDE, &format!("recent {}", "r".repeat(20_000)));
        let s = c.tell(CODEX, &[pin], &[], &[]).unwrap();
        assert!(s.contains(&huge));
        assert!(s.contains("and then?") && s.contains(&"r".repeat(20_000)));
        let s = c.tell(CODEX, &[], &[], &[]).unwrap();
        assert!(s.contains("PIN") && s.contains("END") && !s.contains(&huge));
    }
}
