//! What agents are writing right now, per chat. Only in memory: whoever opens a chat in the
//! middle of a sentence gets its beginning from here (`BlockDetail::live`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use turnout_protocol::{
    events::{LiveChunk, LiveItem, LivePart, utf16_len},
    ids::BlockId,
    model::{CheckState, SessionEvent, SessionPayload},
};

#[derive(Clone, Default)]
pub struct Live(Arc<Mutex<HashMap<BlockId, Vec<LiveItem>>>>);

impl Live {
    /// `false`: doesn't follow what is here (its beginning was lost), so it is of no use.
    pub fn append(&self, c: &LiveChunk) -> bool {
        let mut all = self.0.lock().unwrap();
        let items = all.entry(c.block_id).or_default();
        if let Some(i) = items.iter_mut().find(|i| i.id == c.id && i.part == c.part) {
            let follows = utf16_len(&i.text) == c.at;
            if follows {
                i.text.push_str(&c.text);
            }
            return follows;
        }
        if c.at != 0 {
            return false;
        }
        items.retain(|i| i.part != LivePart::Thought);
        items.push(LiveItem {
            id: c.id.clone(),
            part: c.part,
            text: c.text.clone(),
            subagent: c.subagent.clone(),
        });
        true
    }

    /// `e` has been stored: forget what it makes obsolete.
    pub fn settle(&self, e: &SessionEvent) {
        // A command went to the background: what it printed in the turn is in the call, what it
        // prints from now on comes as `Background`.
        if let SessionPayload::ToolCall {
            tool_call_id,
            status,
            ..
        } = &e.payload
            && status == "background"
        {
            if let Some(items) = self.0.lock().unwrap().get_mut(&e.block_id) {
                items.retain(|i| {
                    (i.id != *tool_call_id || i.part == LivePart::Background)
                        && i.part != LivePart::Thought
                });
            }
            return;
        }
        let done = match &e.payload {
            SessionPayload::ToolCall {
                tool_call_id,
                status,
                ..
            }
            | SessionPayload::SubagentTool {
                tool_call_id,
                status,
                ..
            } if status == "completed" || status == "failed" => tool_call_id.clone(),
            SessionPayload::Check {
                check_id, state, ..
            } if *state != CheckState::Running => check_id.clone(),
            _ => e.id.to_string(),
        };
        if let Some(items) = self.0.lock().unwrap().get_mut(&e.block_id) {
            items.retain(|i| i.id != done && i.part != LivePart::Thought);
        }
    }

    /// The agent has stopped working. A check that runs after its turn goes on, and so do
    /// commands it left in the background.
    pub fn clear(&self, id: BlockId) {
        let mut all = self.0.lock().unwrap();
        if let Some(items) = all.get_mut(&id) {
            items.retain(|i| matches!(i.part, LivePart::Check | LivePart::Background));
            if items.is_empty() {
                all.remove(&id);
            }
        }
    }

    /// The chat is gone, or went back to before this.
    pub fn forget(&self, id: BlockId) {
        self.0.lock().unwrap().remove(&id);
    }

    pub fn of(&self, id: BlockId) -> Vec<LiveItem> {
        self.0.lock().unwrap().get(&id).cloned().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use turnout_protocol::{ids::SessionEventId, model::CheckState};

    #[test]
    fn a_check_outlives_the_turn_until_its_result() {
        let live = Live::default();
        let block_id = BlockId::new();
        let chunk = |id: &str, part, at, text: &str| LiveChunk {
            block_id,
            id: id.into(),
            part,
            at,
            text: text.into(),
            subagent: None,
        };
        assert!(live.append(&chunk("m", LivePart::Text, 0, "hi")));
        assert!(live.append(&chunk("c", LivePart::Check, 0, "running ")));
        assert!(live.append(&chunk("c", LivePart::Check, 8, "tests")));
        live.clear(block_id);
        assert_eq!(live.of(block_id).len(), 1);
        assert_eq!(live.of(block_id)[0].text, "running tests");
        let event = |state| SessionEvent {
            id: SessionEventId::new(),
            block_id,
            seq: 1,
            event_type: turnout_protocol::model::SessionEventType::Check,
            payload: SessionPayload::Check {
                check_id: "c".into(),
                command: "make test".into(),
                state,
                exit_code: None,
                duration_ms: 0,
                output: String::new(),
                commit: String::new(),
                snapshot: None,
            },
            turn: None,
            created_at: 0,
        };
        live.settle(&event(CheckState::Running));
        assert_eq!(live.of(block_id).len(), 1);
        live.settle(&event(CheckState::Passed));
        assert!(live.of(block_id).is_empty());
    }

    #[test]
    fn a_command_in_the_background_outlives_the_turn_until_its_call_ends() {
        let live = Live::default();
        let block_id = BlockId::new();
        let chunk = |part, at, text: &str| LiveChunk {
            block_id,
            id: "b".into(),
            part,
            at,
            text: text.into(),
            subagent: None,
        };
        let call = |status: &str| SessionEvent {
            id: SessionEventId::new(),
            block_id,
            seq: 1,
            event_type: turnout_protocol::model::SessionEventType::ToolCall,
            payload: SessionPayload::ToolCall {
                tool_call_id: "b".into(),
                title: "npm run dev".into(),
                status: status.into(),
                raw: serde_json::Value::Null,
            },
            turn: None,
            created_at: 0,
        };
        assert!(live.append(&chunk(
            LivePart::ToolOutput,
            0,
            "Command running in background"
        )));
        assert!(live.append(&chunk(LivePart::Background, 0, "")));
        // Its turn's output is in the call now.
        live.settle(&call("background"));
        assert!(live.append(&chunk(LivePart::Background, 0, "ready")));
        live.clear(block_id);
        let left = live.of(block_id);
        assert_eq!(
            (left.len(), left[0].part, left[0].text.as_str()),
            (1, LivePart::Background, "ready")
        );
        live.settle(&call("completed"));
        assert!(live.of(block_id).is_empty());
    }
}
