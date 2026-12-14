//! What agents are writing right now, per chat. Only in memory: whoever opens a chat in the
//! middle of a sentence gets its beginning from here (`BlockDetail::live`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use turnout_protocol::{
    events::{LiveChunk, LiveItem, LivePart, utf16_len},
    ids::BlockId,
    model::{SessionEvent, SessionPayload},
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
        });
        true
    }

    /// `e` has been stored: forget what it makes obsolete.
    pub fn settle(&self, e: &SessionEvent) {
        let done = match &e.payload {
            SessionPayload::ToolCall {
                tool_call_id,
                status,
                ..
            } if status == "completed" || status == "failed" => tool_call_id.clone(),
            _ => e.id.to_string(),
        };
        if let Some(items) = self.0.lock().unwrap().get_mut(&e.block_id) {
            items.retain(|i| i.id != done && i.part != LivePart::Thought);
        }
    }

    /// The agent has stopped working.
    pub fn clear(&self, id: BlockId) {
        self.0.lock().unwrap().remove(&id);
    }

    pub fn of(&self, id: BlockId) -> Vec<LiveItem> {
        self.0.lock().unwrap().get(&id).cloned().unwrap_or_default()
    }
}
