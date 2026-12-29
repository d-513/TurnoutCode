//! Pure conversation timeline builder, live streaming merger, tool call formatter, and pending
//! user-action detector (mirrors `apps/web/src/lib/timeline.ts` and `lib/tools.ts`).

use std::collections::{HashMap, HashSet};
use turnout_protocol::events::{LiveChunk, LiveItem, LivePart, utf16_len};
use turnout_protocol::ids::GrantId;
use turnout_protocol::model::{
    AgentMessageKind, ApprovalOption, CheckState, HarnessKind, SessionEvent, SessionPayload,
    StepKind, SubagentState, in_order,
};
use turnout_protocol::plans::PlanEntry;
use turnout_protocol::questions::{Answer, QuestionField};

/// Apply an incoming `LiveChunk` (with UTF-16 `at` offset) into `live`.
pub fn apply_live_chunk(live: &mut Vec<LiveItem>, chunk: &LiveChunk) {
    if let Some(existing) = live
        .iter_mut()
        .find(|it| it.id == chunk.id && it.part == chunk.part && it.subagent == chunk.subagent)
    {
        existing.text = splice_utf16(&existing.text, chunk.at, &chunk.text);
    } else {
        live.push(LiveItem {
            id: chunk.id.clone(),
            part: chunk.part,
            text: chunk.text.clone(),
            subagent: chunk.subagent.clone(),
        });
    }
}

/// Remove live items superseded by a persisted `SessionEvent`.
pub fn prune_live_for_event(live: &mut Vec<LiveItem>, ev: &SessionEvent) {
    match &ev.payload {
        SessionPayload::AgentMsg { .. } => {
            let id = ev.id.to_string();
            live.retain(|it| {
                !((it.part == LivePart::Text && it.id == id && it.subagent.is_none())
                    || (it.part == LivePart::Thought && it.subagent.is_none()))
            });
        }
        SessionPayload::ToolCall {
            tool_call_id,
            status,
            ..
        } => {
            let done = matches!(status.as_str(), "completed" | "failed");
            live.retain(|it| {
                if it.subagent.is_none() && it.part == LivePart::Thought {
                    return false;
                }
                if done && it.id == *tool_call_id && it.subagent.is_none() {
                    return !matches!(
                        it.part,
                        LivePart::ToolInput | LivePart::ToolOutput | LivePart::Background
                    );
                }
                true
            });
        }
        SessionPayload::Check {
            check_id, state, ..
        } if *state != CheckState::Running => {
            live.retain(|it| !(it.part == LivePart::Check && it.id == *check_id));
        }
        _ => {}
    }
}

/// Splice `addition` into `base` at UTF-16 code-unit offset `at` (replacing anything past `at`).
pub fn splice_utf16(base: &str, at: u32, addition: &str) -> String {
    let cur = utf16_len(base);
    if at >= cur {
        let mut out = String::with_capacity(base.len() + addition.len());
        out.push_str(base);
        out.push_str(addition);
        return out;
    }
    let mut u16_seen = 0u32;
    let mut byte_cut = base.len();
    for (idx, ch) in base.char_indices() {
        if u16_seen >= at {
            byte_cut = idx;
            break;
        }
        u16_seen += ch.len_utf16() as u32;
    }
    let mut out = String::with_capacity(byte_cut + addition.len());
    out.push_str(&base[..byte_cut]);
    out.push_str(addition);
    out
}

#[derive(Clone, Debug)]
pub enum TimelineItem {
    User {
        text: String,
        step: Option<StepKind>,
        attachments: Vec<String>,
    },
    Agent {
        text: String,
        harness: HarnessKind,
        streaming: bool,
    },
    Thought {
        text: String,
    },
    Tool {
        tool_call_id: String,
        title: String,
        status: String,
        raw: serde_json::Value,
        live_input: Option<String>,
        live_output: Option<String>,
    },
    Diff {
        files_changed: i64,
        lines_added: i64,
        lines_deleted: i64,
        stat: String,
        patch: Option<String>,
    },
    Check {
        command: String,
        state: CheckState,
        exit_code: Option<i32>,
        duration_ms: i64,
        output: String,
    },
    Plan {
        entries: Vec<PlanEntry>,
    },
    Subagent {
        title: String,
        state: SubagentState,
        stop_reason: Option<String>,
        error: Option<String>,
        result: Option<String>,
        harness: HarnessKind,
    },
    Approval {
        request_id: String,
        title: String,
        options: Vec<ApprovalOption>,
        resolution: Option<String>,
    },
    Question {
        request_id: String,
        message: String,
        fields: Vec<QuestionField>,
        url: Option<String>,
        answer: Option<Answer>,
        note: Option<String>,
    },
    Credential {
        request_id: GrantId,
        name: String,
        tool: String,
        reason: String,
        allowed: Option<bool>,
        stopped: bool,
    },
    Verdict {
        ok: bool,
        problems: Vec<String>,
    },
    Artifact {
        files: Vec<(String, bool)>,
    },
    AgentMessage {
        from_title: String,
        to_title: String,
        text: String,
        kind: AgentMessageKind,
        steered: bool,
    },
    Handoff {
        from: HarnessKind,
        to: HarnessKind,
    },
    Moved {
        from_branch: String,
        to_branch: String,
        to_node: Option<String>,
        note: Option<String>,
    },
    Cleared,
    Media {
        name: String,
        mime: String,
        caption: Option<String>,
    },
}

/// Active item awaiting user interaction in the current chat.
#[derive(Clone, Debug, PartialEq)]
pub enum PendingAction {
    Approval {
        request_id: String,
        title: String,
        options: Vec<ApprovalOption>,
    },
    Question {
        request_id: String,
        message: String,
        fields: Vec<QuestionField>,
        url: Option<String>,
    },
    Credential {
        request_id: GrantId,
        name: String,
        tool: String,
        reason: String,
    },
    FamilyPaused,
}

/// Fold persisted `SessionEvent`s and in-memory `LiveItem`s into display items.
pub fn build_timeline(
    events: &[SessionEvent],
    live: &[LiveItem],
    harness: HarnessKind,
) -> Vec<TimelineItem> {
    let ordered = in_order(events.to_vec());
    let mut items: Vec<TimelineItem> = Vec::new();
    let mut tools: HashMap<String, usize> = HashMap::new();
    let mut checks: HashMap<String, usize> = HashMap::new();
    let mut subagents: HashMap<String, usize> = HashMap::new();
    let mut approvals: HashMap<String, usize> = HashMap::new();
    let mut questions: HashMap<String, usize> = HashMap::new();
    let mut credentials: HashMap<GrantId, usize> = HashMap::new();
    let mut seen_agent_msg_ids: HashSet<String> = HashSet::new();

    for ev in ordered {
        match ev.payload {
            SessionPayload::UserPrompt {
                text,
                attachments,
                step,
            } => {
                items.push(TimelineItem::User {
                    text,
                    step,
                    attachments,
                });
            }
            SessionPayload::AgentMsg { text, harness } => {
                seen_agent_msg_ids.insert(ev.id.to_string());
                if let Some(TimelineItem::Agent {
                    text: prev,
                    harness: prev_h,
                    streaming: false,
                }) = items.last_mut()
                    && *prev_h == harness
                {
                    prev.push_str(&text);
                } else {
                    items.push(TimelineItem::Agent {
                        text,
                        harness,
                        streaming: false,
                    });
                }
            }
            SessionPayload::ToolCall {
                tool_call_id,
                title,
                status,
                raw,
            } => {
                if let Some(req_id) = stopped_waiting_credential(&raw)
                    && let Some(&idx) = credentials.get(&req_id)
                    && let TimelineItem::Credential { stopped, .. } = &mut items[idx]
                {
                    *stopped = true;
                    continue;
                }
                if let Some(&idx) = tools.get(&tool_call_id) {
                    if let TimelineItem::Tool {
                        title: prev_title,
                        status: prev_status,
                        raw: prev_raw,
                        ..
                    } = &mut items[idx]
                    {
                        if !title.is_empty() {
                            *prev_title = title;
                        }
                        *prev_status = status;
                        *prev_raw = raw;
                    }
                } else {
                    tools.insert(tool_call_id.clone(), items.len());
                    items.push(TimelineItem::Tool {
                        tool_call_id,
                        title,
                        status,
                        raw,
                        live_input: None,
                        live_output: None,
                    });
                }
            }
            SessionPayload::Diff {
                files_changed,
                lines_added,
                lines_deleted,
                stat,
                patch,
            } => {
                items.push(TimelineItem::Diff {
                    files_changed,
                    lines_added,
                    lines_deleted,
                    stat,
                    patch,
                });
            }
            SessionPayload::Check {
                check_id,
                command,
                state,
                exit_code,
                duration_ms,
                output,
                ..
            } => {
                if let Some(&idx) = checks.get(&check_id) {
                    items[idx] = TimelineItem::Check {
                        command,
                        state,
                        exit_code,
                        duration_ms,
                        output,
                    };
                } else {
                    checks.insert(check_id, items.len());
                    items.push(TimelineItem::Check {
                        command,
                        state,
                        exit_code,
                        duration_ms,
                        output,
                    });
                }
            }
            SessionPayload::Plan {
                entries,
                session_id,
                ..
            } => {
                if session_id.is_none() && !entries.is_empty() {
                    // Replace the latest main plan item if the last item is also a plan.
                    if let Some(TimelineItem::Plan { entries: prev }) = items.last_mut() {
                        *prev = entries;
                    } else {
                        items.push(TimelineItem::Plan { entries });
                    }
                }
            }
            SessionPayload::Subagent {
                session_id,
                title,
                state,
                stop_reason,
                error,
                result,
                harness,
                ..
            } => {
                if let Some(&idx) = subagents.get(&session_id) {
                    items[idx] = TimelineItem::Subagent {
                        title,
                        state,
                        stop_reason,
                        error,
                        result,
                        harness,
                    };
                } else {
                    subagents.insert(session_id, items.len());
                    items.push(TimelineItem::Subagent {
                        title,
                        state,
                        stop_reason,
                        error,
                        result,
                        harness,
                    });
                }
            }
            SessionPayload::ApprovalReq {
                request_id,
                title,
                options,
            } => {
                approvals.insert(request_id.clone(), items.len());
                items.push(TimelineItem::Approval {
                    request_id,
                    title,
                    options,
                    resolution: None,
                });
            }
            SessionPayload::ApprovalRes { request_id, choice } => {
                if let Some(&idx) = approvals.get(&request_id)
                    && let TimelineItem::Approval { resolution, .. } = &mut items[idx]
                {
                    *resolution = Some(choice);
                }
            }
            SessionPayload::Question {
                request_id,
                message,
                fields,
                url,
                ..
            } => {
                questions.insert(request_id.clone(), items.len());
                items.push(TimelineItem::Question {
                    request_id,
                    message,
                    fields,
                    url,
                    answer: None,
                    note: None,
                });
            }
            SessionPayload::Answer {
                request_id,
                answer,
                note,
            } => {
                if let Some(&idx) = questions.get(&request_id)
                    && let TimelineItem::Question {
                        answer: prev_ans,
                        note: prev_note,
                        ..
                    } = &mut items[idx]
                {
                    *prev_ans = Some(answer);
                    *prev_note = note;
                }
            }
            SessionPayload::CredentialReq {
                request_id,
                name,
                tool,
                reason,
                ..
            } => {
                credentials.insert(request_id, items.len());
                items.push(TimelineItem::Credential {
                    request_id,
                    name,
                    tool,
                    reason,
                    allowed: None,
                    stopped: false,
                });
            }
            SessionPayload::CredentialRes {
                request_id,
                allowed,
            } => {
                if let Some(&idx) = credentials.get(&request_id)
                    && let TimelineItem::Credential { allowed: prev, .. } = &mut items[idx]
                {
                    *prev = Some(allowed);
                }
            }
            SessionPayload::Verdict { ok, problems } => {
                items.push(TimelineItem::Verdict { ok, problems });
            }
            SessionPayload::Artifact { path, deleted } => {
                if let Some(TimelineItem::Artifact { files }) = items.last_mut() {
                    if let Some(existing) = files.iter_mut().find(|(p, _)| *p == path) {
                        existing.1 = deleted;
                    } else {
                        files.push((path, deleted));
                    }
                } else {
                    items.push(TimelineItem::Artifact {
                        files: vec![(path, deleted)],
                    });
                }
            }
            SessionPayload::AgentMessage {
                from_title,
                to_title,
                text,
                kind,
                steered,
                ..
            } => {
                items.push(TimelineItem::AgentMessage {
                    from_title,
                    to_title,
                    text,
                    kind,
                    steered,
                });
            }
            SessionPayload::Handoff { from, to } => items.push(TimelineItem::Handoff { from, to }),
            SessionPayload::Moved {
                from_branch,
                to_branch,
                to_node,
                note,
                ..
            } => items.push(TimelineItem::Moved {
                from_branch,
                to_branch,
                to_node,
                note,
            }),
            SessionPayload::Cleared {} => items.push(TimelineItem::Cleared),
            SessionPayload::Media {
                name,
                mime,
                caption,
                ..
            } => items.push(TimelineItem::Media {
                name,
                mime,
                caption,
            }),
            SessionPayload::SubagentMsg { .. }
            | SessionPayload::SubagentTool { .. }
            | SessionPayload::StepBrief { .. } => {}
        }
    }

    // Merge live chunks (main agent only).
    for item in live.iter().filter(|l| l.subagent.is_none()) {
        if item.text.is_empty() {
            continue;
        }
        match item.part {
            LivePart::Text => {
                if seen_agent_msg_ids.contains(&item.id) {
                    continue;
                }
                items.push(TimelineItem::Agent {
                    text: item.text.clone(),
                    harness,
                    streaming: true,
                });
            }
            LivePart::Thought => {
                items.push(TimelineItem::Thought {
                    text: item.text.clone(),
                });
            }
            LivePart::ToolInput => {
                if let Some(&idx) = tools.get(&item.id)
                    && let TimelineItem::Tool { live_input, .. } = &mut items[idx]
                {
                    *live_input = Some(item.text.clone());
                } else {
                    tools.insert(item.id.clone(), items.len());
                    items.push(TimelineItem::Tool {
                        tool_call_id: item.id.clone(),
                        title: item.text.lines().next().unwrap_or("Tool").to_owned(),
                        status: "in_progress".into(),
                        raw: serde_json::Value::Null,
                        live_input: Some(item.text.clone()),
                        live_output: None,
                    });
                }
            }
            LivePart::ToolOutput | LivePart::Background => {
                if let Some(&idx) = tools.get(&item.id)
                    && let TimelineItem::Tool { live_output, .. } = &mut items[idx]
                {
                    *live_output = Some(item.text.clone());
                }
            }
            LivePart::Check => {
                if let Some(&idx) = checks.get(&item.id)
                    && let TimelineItem::Check { output, .. } = &mut items[idx]
                {
                    *output = item.text.clone();
                }
            }
        }
    }

    items
}

/// Find the most recent unresolved approval, question, or credential request in `items`.
pub fn detect_pending_action(items: &[TimelineItem], family_paused: bool) -> Option<PendingAction> {
    for item in items.iter().rev() {
        match item {
            TimelineItem::Approval {
                request_id,
                title,
                options,
                resolution: None,
            } => {
                return Some(PendingAction::Approval {
                    request_id: request_id.clone(),
                    title: title.clone(),
                    options: options.clone(),
                });
            }
            TimelineItem::Question {
                request_id,
                message,
                fields,
                url,
                answer: None,
                ..
            } => {
                return Some(PendingAction::Question {
                    request_id: request_id.clone(),
                    message: message.clone(),
                    fields: fields.clone(),
                    url: url.clone(),
                });
            }
            TimelineItem::Credential {
                request_id,
                name,
                tool,
                reason,
                allowed: None,
                stopped: false,
            } => {
                return Some(PendingAction::Credential {
                    request_id: *request_id,
                    name: name.clone(),
                    tool: tool.clone(),
                    reason: reason.clone(),
                });
            }
            _ => {}
        }
    }
    if family_paused {
        return Some(PendingAction::FamilyPaused);
    }
    None
}

/// Detect the Hub's marker `ToolCall` indicating the agent stopped waiting for a credential request.
fn stopped_waiting_credential(raw: &serde_json::Value) -> Option<GrantId> {
    if raw.get("turnout").and_then(|v| v.as_str()) != Some("credential") {
        return None;
    }
    raw.get("request_id")
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse::<GrantId>().ok())
}

/// Summarize a tool call into a clean one-line label (like Claude Code / Turnout web).
pub fn summarize_tool(
    title: &str,
    status: &str,
    raw: &serde_json::Value,
    live_input: Option<&str>,
) -> String {
    let base = if !title.trim().is_empty() {
        title.trim()
    } else if let Some(cmd) = raw
        .get("rawInput")
        .and_then(|v| v.get("command"))
        .and_then(|v| v.as_str())
    {
        cmd.trim()
    } else if let Some(inp) = live_input {
        inp.trim()
    } else {
        "Tool call"
    };
    let first = base.lines().next().unwrap_or(base);
    let mut summary = first.to_owned();

    if let Some(code) = raw.get("exitCode").and_then(|v| v.as_i64())
        && code != 0
    {
        summary.push_str(&format!("  exit {code}"));
    } else if status == "failed" && !summary.contains("failed") {
        summary.push_str("  failed");
    }
    summary
}

/// Extract human-readable detail lines for an expanded tool call (input, diff, or output).
pub fn tool_detail_lines(
    raw: &serde_json::Value,
    live_input: Option<&str>,
    live_output: Option<&str>,
) -> Vec<(bool, String)> {
    // Vec<(is_diff_or_code, line)>
    let mut lines: Vec<(bool, String)> = Vec::new();

    if let Some(cmd) = raw
        .get("rawInput")
        .and_then(|v| v.get("command"))
        .and_then(|v| v.as_str())
    {
        lines.push((false, format!("$ {cmd}")));
    } else if let Some(inp) = live_input.filter(|s| !s.trim().is_empty()) {
        for l in inp.lines().take(12) {
            lines.push((false, l.to_owned()));
        }
    } else if let Some(obj) = raw.get("rawInput").and_then(|v| v.as_object())
        && !obj.is_empty()
        && let Ok(pretty) = serde_json::to_string_pretty(obj)
    {
        for l in pretty.lines().take(12) {
            lines.push((false, l.to_owned()));
        }
    }

    // ACP `content` array (text / diff items).
    if let Some(arr) = raw.get("content").and_then(|v| v.as_array()) {
        for entry in arr {
            let kind = entry.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if kind == "diff" {
                if let Some(path) = entry.get("path").and_then(|v| v.as_str()) {
                    lines.push((false, format!("--- {path}")));
                }
                if let Some(old) = entry.get("oldText").and_then(|v| v.as_str()) {
                    for l in old.lines().take(20) {
                        lines.push((true, format!("-{l}")));
                    }
                }
                if let Some(new) = entry.get("newText").and_then(|v| v.as_str()) {
                    for l in new.lines().take(20) {
                        lines.push((true, format!("+{l}")));
                    }
                }
            } else if let Some(text) = entry
                .get("content")
                .and_then(|c| c.get("text"))
                .and_then(|v| v.as_str())
                .or_else(|| entry.get("text").and_then(|v| v.as_str()))
            {
                for l in text.lines().take(24) {
                    lines.push((false, l.to_owned()));
                }
            }
        }
    }

    // Raw output string or live output.
    if let Some(out) = raw.get("rawOutput").and_then(|v| v.as_str()) {
        for l in out.lines().take(24) {
            lines.push((false, l.to_owned()));
        }
    } else if let Some(out) = live_output.filter(|s| !s.trim().is_empty()) {
        for l in out.lines().take(24) {
            lines.push((false, l.to_owned()));
        }
    }

    if lines.is_empty() {
        lines.push((false, "(no output)".to_owned()));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use turnout_protocol::ids::{BlockId, SessionEventId};
    use turnout_protocol::model::ApprovalKind;

    fn ev(seq: i64, payload: SessionPayload) -> SessionEvent {
        SessionEvent {
            id: SessionEventId::new(),
            block_id: BlockId::new(),
            seq,
            event_type: payload.event_type(),
            payload,
            turn: None,
            created_at: seq * 1000,
        }
    }

    #[test]
    fn splices_utf16_live_chunks_accurately() {
        let mut live = Vec::new();
        let block_id = BlockId::new();
        apply_live_chunk(
            &mut live,
            &LiveChunk {
                block_id,
                id: "m1".into(),
                part: LivePart::Text,
                at: 0,
                text: "Hello 👋 ".into(),
                subagent: None,
            },
        );
        // "Hello 👋 " is 6 + 2 (surrogate pair) + 1 = 9 UTF-16 units.
        apply_live_chunk(
            &mut live,
            &LiveChunk {
                block_id,
                id: "m1".into(),
                part: LivePart::Text,
                at: 9,
                text: "world".into(),
                subagent: None,
            },
        );
        assert_eq!(live[0].text, "Hello 👋 world");

        // Overwriting from offset 6 replaces the emoji + rest.
        apply_live_chunk(
            &mut live,
            &LiveChunk {
                block_id,
                id: "m1".into(),
                part: LivePart::Text,
                at: 6,
                text: "Turnout".into(),
                subagent: None,
            },
        );
        assert_eq!(live[0].text, "Hello Turnout");
    }

    #[test]
    fn folds_tools_and_detects_open_approval() {
        let events = vec![
            ev(
                1,
                SessionPayload::UserPrompt {
                    text: "run tests".into(),
                    attachments: vec![],
                    step: None,
                },
            ),
            ev(
                2,
                SessionPayload::ToolCall {
                    tool_call_id: "t1".into(),
                    title: "Ran cargo test".into(),
                    status: "in_progress".into(),
                    raw: serde_json::json!({}),
                },
            ),
            ev(
                3,
                SessionPayload::ToolCall {
                    tool_call_id: "t1".into(),
                    title: "Ran cargo test".into(),
                    status: "completed".into(),
                    raw: serde_json::json!({"exitCode": 0}),
                },
            ),
            ev(
                4,
                SessionPayload::ApprovalReq {
                    request_id: "req-1".into(),
                    title: "Allow rm -rf target?".into(),
                    options: vec![ApprovalOption {
                        id: "allow".into(),
                        name: "Allow once".into(),
                        kind: ApprovalKind::AllowOnce,
                    }],
                },
            ),
        ];
        let items = build_timeline(&events, &[], HarnessKind::ClaudeCode);
        assert_eq!(items.len(), 3);
        let pending = detect_pending_action(&items, false);
        assert!(matches!(
            pending,
            Some(PendingAction::Approval { request_id, .. }) if request_id == "req-1"
        ));
    }

    #[test]
    fn dedupes_persisted_live_text_and_respects_stopped_credential_marker() {
        use turnout_protocol::ids::CredentialId;

        let msg_ev = ev(
            1,
            SessionPayload::AgentMsg {
                text: "Already saved".into(),
                harness: HarnessKind::ClaudeCode,
            },
        );
        let msg_id = msg_ev.id.to_string();
        let req_id = GrantId::new();
        let events = vec![
            msg_ev,
            ev(
                2,
                SessionPayload::CredentialReq {
                    request_id: req_id,
                    credential_id: CredentialId::new(),
                    name: "GitHub".into(),
                    tool: "gh".into(),
                    reason: "push".into(),
                },
            ),
            ev(
                3,
                SessionPayload::ToolCall {
                    tool_call_id: "cred-stop".into(),
                    title: "Stopped waiting".into(),
                    status: "completed".into(),
                    raw: serde_json::json!({
                        "turnout": "credential",
                        "request_id": req_id.to_string(),
                    }),
                },
            ),
        ];
        let live = vec![
            LiveItem {
                id: msg_id,
                part: LivePart::Text,
                text: "Already saved".into(),
                subagent: None,
            },
            LiveItem {
                id: "new-live".into(),
                part: LivePart::Text,
                text: "Fresh chunk".into(),
                subagent: None,
            },
        ];

        let items = build_timeline(&events, &live, HarnessKind::ClaudeCode);
        // Should have 1 persisted Agent + 1 stopped Credential + 1 fresh streaming Agent (no dup, no spurious ToolCall)
        let agent_texts: Vec<&str> = items
            .iter()
            .filter_map(|i| match i {
                TimelineItem::Agent { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(agent_texts, vec!["Already saved", "Fresh chunk"]);
        assert!(
            items
                .iter()
                .all(|i| !matches!(i, TimelineItem::Tool { .. }))
        );
        assert_eq!(detect_pending_action(&items, false), None);
    }
}
