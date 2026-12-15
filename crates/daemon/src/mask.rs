//! Hides the values of credentials on this node in everything that leaves it for a chat: session
//! events and live text ([`crate::hub_client::HubLink::emit`]).

use std::sync::{Arc, RwLock};
use turnout_protocol::{
    credentials::mask_known, events::utf16_len, model::SessionPayload, rpc::DaemonEvent,
};

/// Every value handed to a chat here since the daemon started. Never shrinks: a value that was
/// taken back may still be in an agent's memory.
#[derive(Clone, Default)]
pub struct Masker(Arc<RwLock<Vec<String>>>);

impl Masker {
    pub fn add(&self, secrets: impl IntoIterator<Item = String>) {
        let mut all = self.0.write().unwrap();
        for s in secrets {
            // JSON escapes some characters: hide both spellings.
            let escaped = serde_json::to_string(&s).unwrap_or_default();
            let escaped = escaped.trim_matches('"').to_owned();
            for v in [s, escaped] {
                if !all.contains(&v) {
                    all.push(v);
                }
            }
        }
    }

    pub fn mask(&self, ev: &mut DaemonEvent) {
        let all = self.0.read().unwrap();
        if all.is_empty() {
            return;
        }
        match ev {
            DaemonEvent::SessionEvent(e) => {
                let Ok(json) = serde_json::to_string(&e.0.payload) else {
                    return;
                };
                if let Some(masked) = mask_known(&json, &all)
                    && let Ok(p) = serde_json::from_str::<SessionPayload>(&masked)
                {
                    e.0.payload = p;
                }
            }
            // Same length, so the offsets of the pieces that follow stay right. A value split
            // between two pieces is only hidden in the finished event.
            DaemonEvent::Live { chunk, .. } => {
                let mut text = chunk.text.clone();
                for s in all.iter().filter(|s| chunk.text.contains(s.as_str())) {
                    text = text.replace(s.as_str(), &"•".repeat(utf16_len(s) as usize));
                }
                chunk.text = text;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use turnout_protocol::{
        agent_setup::MASK,
        events::{LiveChunk, LivePart},
        ids::BlockId,
        model::{HarnessKind, SessionEvent},
        rpc::Json,
    };

    #[test]
    fn events_and_live_text_are_masked() {
        let m = Masker::default();
        let mut ev = DaemonEvent::SessionEvent(Json(SessionEvent {
            id: Default::default(),
            block_id: BlockId::new(),
            seq: 1,
            event_type: turnout_protocol::model::SessionEventType::AgentMsg,
            payload: SessionPayload::AgentMsg {
                text: "the key is tok\"en-1234".into(),
                harness: HarnessKind::ClaudeCode,
            },
            turn: None,
            created_at: 0,
        }));
        m.mask(&mut ev);
        m.add(["tok\"en-1234".to_owned()]);
        m.mask(&mut ev);
        let DaemonEvent::SessionEvent(Json(e)) = &ev else {
            unreachable!()
        };
        assert_eq!(
            e.payload,
            SessionPayload::AgentMsg {
                text: format!("the key is {MASK}"),
                harness: HarnessKind::ClaudeCode
            }
        );
        let mut live = DaemonEvent::Live {
            chunk: LiveChunk {
                block_id: BlockId::new(),
                id: "a".into(),
                part: LivePart::Text,
                at: 0,
                text: "x tok\"en-1234 y".into(),
            },
            turn: None,
        };
        m.mask(&mut live);
        let DaemonEvent::Live { chunk, .. } = live else {
            unreachable!()
        };
        assert_eq!(chunk.text, "x ••••••••••• y");
    }
}
