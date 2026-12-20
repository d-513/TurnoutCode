//! What each chat's browser shows now (`docs/Browser.md`), kept in memory only: the node that
//! holds the chat reports it and resends it when it connects. [`Shown`] is the same for screens
//! (`crate::desktop`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use turnout_protocol::{
    browser::BrowserState,
    ids::{BlockId, NodeId},
};

pub type Browsers = Shown<BrowserState>;

/// What a node reports a chat of its shows, per chat.
#[derive(Clone)]
pub struct Shown<T>(Arc<Mutex<HashMap<BlockId, (NodeId, T)>>>);

impl<T> Default for Shown<T> {
    fn default() -> Self {
        Self(Default::default())
    }
}

impl<T: Clone + PartialEq> Shown<T> {
    /// `true` when this changed what is known.
    pub fn set(&self, block: BlockId, node: NodeId, state: Option<T>) -> bool {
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

    pub fn of(&self, block: BlockId) -> Option<T> {
        self.0.lock().unwrap().get(&block).map(|(_, s)| s.clone())
    }

    /// The node that reported it.
    pub fn node_of(&self, block: BlockId) -> Option<NodeId> {
        self.0.lock().unwrap().get(&block).map(|(n, _)| *n)
    }

    /// The node is gone: what it showed with it. Returns the chats that lost theirs.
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
