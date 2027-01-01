//! Hides the values of credentials on this node in everything that leaves it for a chat: session
//! events and live text ([`crate::hub_client::HubLink::emit`]).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use turnout_protocol::{
    credentials::mask_known, events::utf16_len, ids::BlockId, model::SessionPayload,
    rpc::DaemonEvent,
};

/// Every value handed to a chat here since the daemon started. Never shrinks: a value that was
/// taken back may still be in an agent's memory.
#[derive(Clone, Default)]
pub struct Masker(Arc<Inner>);

#[derive(Default)]
struct Inner {
    secrets: RwLock<Vec<String>>,
    /// Per live text: where its next piece should start, and the end held back because it could
    /// be the beginning of a value.
    streams: Mutex<HashMap<(BlockId, String, String), Stream>>,
}

#[derive(Default)]
struct Stream {
    /// `at` the next piece should have, in the agent's text.
    next: u32,
    held: String,
}

/// Live texts followed at most; more means the oldest ones ended long ago.
const MAX_STREAMS: usize = 512;

/// Same length in UTF-16, so offsets of what follows stay right.
fn hide(text: &str, secrets: &[String]) -> String {
    let mut out = text.to_owned();
    for s in secrets {
        if out.contains(s.as_str()) {
            out = out.replace(s.as_str(), &"•".repeat(utf16_len(s) as usize));
        }
    }
    out
}

/// The longest end of `text` that is the beginning (not all) of a value.
fn open_end(text: &str, secrets: &[String]) -> usize {
    let mut best = 0;
    for s in secrets {
        for (i, _) in text
            .char_indices()
            .rev()
            .take(s.chars().count().saturating_sub(1))
        {
            let end = &text[i..];
            if end.len() < s.len() && s.starts_with(end) {
                best = best.max(end.len());
            }
        }
    }
    best
}

fn mask_value(v: &mut serde_json::Value, secrets: &[String]) -> bool {
    use serde_json::Value;
    match v {
        Value::String(s) => match mask_known(s, secrets) {
            Some(m) => {
                *s = m;
                true
            }
            None => false,
        },
        Value::Number(n) => match mask_known(&n.to_string(), secrets) {
            Some(m) => {
                *v = Value::String(m);
                true
            }
            None => false,
        },
        Value::Array(a) => a.iter_mut().fold(false, |h, x| mask_value(x, secrets) | h),
        Value::Object(o) => {
            let mut hit = false;
            let old = std::mem::take(o);
            for (k, mut x) in old {
                hit |= mask_value(&mut x, secrets);
                let key = match mask_known(&k, secrets) {
                    Some(m) => {
                        hit = true;
                        m
                    }
                    None => k,
                };
                // Two names that became one keep the first.
                o.entry(key).or_insert(x);
            }
            hit
        }
        Value::Bool(_) | Value::Null => false,
    }
}

impl Masker {
    /// Hide known values in a dashboard post's data. Strings and names are masked as they are; a
    /// number that is one is replaced by the text. `true`: something was hidden.
    pub fn mask_json(&self, v: &mut serde_json::Value) -> bool {
        let all = self.0.secrets.read().unwrap();
        !all.is_empty() && mask_value(v, &all)
    }

    pub fn add(&self, secrets: impl IntoIterator<Item = String>) {
        let mut all = self.0.secrets.write().unwrap();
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

    /// Hide known secret values in an arbitrary text string (e.g. `BgOutput`).
    pub fn hide_text(&self, text: &str) -> String {
        let all = self.0.secrets.read().unwrap();
        if all.is_empty() {
            return text.to_owned();
        }
        hide(text, &all)
    }

    /// Hide known values in `ev`. `false`: nothing of it may be sent now (a live piece that is all
    /// held back).
    pub fn mask(&self, ev: &mut DaemonEvent) -> bool {
        let all = self.0.secrets.read().unwrap();
        if all.is_empty() {
            return true;
        }
        match ev {
            DaemonEvent::SessionEvent(e) => {
                let Ok(json) = serde_json::to_string(&e.0.payload) else {
                    return true;
                };
                if let Some(masked) = mask_known(&json, &all)
                    && let Ok(p) = serde_json::from_str::<SessionPayload>(&masked)
                {
                    e.0.payload = p;
                }
                true
            }
            // A value can be split between two pieces: the end of a piece that could be its
            // beginning waits for the next piece. Without one, the finished event has the text.
            DaemonEvent::Live { chunk, .. } => {
                let key = (
                    chunk.block_id,
                    chunk.id.clone(),
                    format!("{:?}", chunk.part),
                );
                let mut streams = self.0.streams.lock().unwrap();
                if streams.len() > MAX_STREAMS && !streams.contains_key(&key) {
                    streams.clear();
                }
                let st = streams.entry(key).or_default();
                let held = if chunk.at == st.next && !st.held.is_empty() {
                    std::mem::take(&mut st.held)
                } else {
                    st.held.clear();
                    String::new()
                };
                let at = chunk.at - utf16_len(&held);
                st.next = chunk.at + utf16_len(&chunk.text);
                let whole = format!("{held}{}", chunk.text);
                let open = open_end(&whole, &all);
                let (send, keep) = whole.split_at(whole.len() - open);
                st.held = keep.to_owned();
                chunk.at = at;
                chunk.text = hide(send, &all);
                !chunk.text.is_empty()
            }
            DaemonEvent::BlockStatus {
                detail: Some(d), ..
            } => {
                *d = hide(d, &all);
                true
            }
            DaemonEvent::ChatTitle { title, .. } => {
                *title = hide(title, &all);
                true
            }
            DaemonEvent::AppOutput { text, .. } => {
                *text = hide(text, &all);
                true
            }
            _ => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use turnout_protocol::{
        agent_setup::MASK,
        events::{LiveChunk, LivePart},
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
                subagent: None,
            },
            turn: None,
        };
        m.mask(&mut live);
        let DaemonEvent::Live { chunk, .. } = live else {
            unreachable!()
        };
        assert_eq!(chunk.text, "x ••••••••••• y");
    }

    #[test]
    fn a_value_split_between_live_pieces_is_never_shown() {
        let m = Masker::default();
        m.add(["ghp_secretvalue".to_owned()]);
        let block = BlockId::new();
        let piece = |at: u32, text: &str| DaemonEvent::Live {
            chunk: LiveChunk {
                block_id: block,
                id: "a".into(),
                part: LivePart::Text,
                at,
                text: text.into(),
                subagent: None,
            },
            turn: None,
        };
        let mut sent = String::new();
        let mut at_next = 0;
        for (at, text) in [(0, "token: ghp_sec"), (14, "retva"), (19, "lue, done")] {
            let mut ev = piece(at, text);
            if m.mask(&mut ev) {
                let DaemonEvent::Live { chunk, .. } = ev else {
                    unreachable!()
                };
                assert_eq!(chunk.at, at_next, "pieces stay contiguous");
                at_next = chunk.at + utf16_len(&chunk.text);
                sent.push_str(&chunk.text);
                assert!(!sent.contains("ghp_sec"), "{sent}");
            }
        }
        assert_eq!(sent, format!("token: {}, done", "•".repeat(15)));
    }
}
