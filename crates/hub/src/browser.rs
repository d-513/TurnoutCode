//! What each chat's browser shows now (`docs/Browser.md`), kept in memory only: the node that
//! holds the chat reports it and resends it when it connects.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use turnout_protocol::{
    browser::BrowserState,
    ids::{BlockId, NodeId},
};

#[derive(Clone, Default)]
pub struct Browsers(Arc<Mutex<HashMap<BlockId, (NodeId, BrowserState)>>>);

impl Browsers {
    /// `true` when this changed what is known.
    pub fn set(&self, block: BlockId, node: NodeId, state: Option<BrowserState>) -> bool {
        let mut all = self.0.lock().unwrap();
        match state {
            Some(s) => {
                let new = (node, s);
                all.insert(block, new.clone()).as_ref() != Some(&new)
            }
            None => {
                all.get(&block).is_some_and(|(n, _)| *n == node) && all.remove(&block).is_some()
            }
        }
    }

    pub fn of(&self, block: BlockId) -> Option<BrowserState> {
        self.0.lock().unwrap().get(&block).map(|(_, s)| s.clone())
    }

    /// The node is gone: its browsers with it. Returns the chats that lost theirs.
    pub fn forget_node(&self, node: NodeId) -> Vec<BlockId> {
        let mut all = self.0.lock().unwrap();
        let gone: Vec<BlockId> = all
            .iter()
            .filter(|(_, (n, _))| *n == node)
            .map(|(b, _)| *b)
            .collect();
        for b in &gone {
            all.remove(b);
        }
        gone
    }
}
