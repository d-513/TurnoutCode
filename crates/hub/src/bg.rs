//! Chat-scoped ad-hoc background commands (`protocol/src/bg.rs`), kept in memory only: the node
//! that runs the chat reports them and resends them when it connects.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use turnout_protocol::{
    bg::BgCommand,
    ids::{BlockId, NodeId},
};

type BgMap = HashMap<BlockId, (NodeId, Vec<BgCommand>)>;

#[derive(Clone, Default)]
pub struct BgRegistry(Arc<Mutex<BgMap>>);

impl BgRegistry {
    /// `true` when this changed what is known. An empty list only clears what `node` itself reported.
    pub fn set(&self, block: BlockId, node: NodeId, commands: Vec<BgCommand>) -> bool {
        let mut all = self.0.lock().unwrap();
        if commands.is_empty() {
            all.get(&block).is_some_and(|(n, _)| *n == node) && all.remove(&block).is_some()
        } else {
            let new = (node, commands);
            all.insert(block, new.clone()).as_ref() != Some(&new)
        }
    }

    pub fn of(&self, block: BlockId) -> Vec<BgCommand> {
        self.0
            .lock()
            .unwrap()
            .get(&block)
            .map(|(_, c)| c.clone())
            .unwrap_or_default()
    }

    /// The node that reported background commands for `block`.
    pub fn node_for(&self, block: BlockId) -> Option<NodeId> {
        self.0.lock().unwrap().get(&block).map(|(n, _)| *n)
    }

    /// The node is gone: its background commands with it. Returns the chats that lost theirs.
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

#[cfg(test)]
mod tests {
    use super::*;
    use turnout_protocol::bg::BgStatus;

    fn cmd(id: &str, status: BgStatus) -> BgCommand {
        BgCommand {
            id: id.into(),
            command: "sleep 60".into(),
            cwd: String::new(),
            status,
            exit_code: None,
            signal: None,
            started_at: 100,
            ended_at: None,
        }
    }

    #[test]
    fn only_reporting_node_clears_and_forgets() {
        let (reg, b, n1, n2) = (
            BgRegistry::default(),
            BlockId::new(),
            NodeId::new(),
            NodeId::new(),
        );
        assert!(reg.set(b, n1, vec![cmd("bg-1", BgStatus::Running)]));
        assert!(!reg.set(b, n1, vec![cmd("bg-1", BgStatus::Running)]));
        assert!(!reg.set(b, n2, vec![]), "another node cannot clear it");
        assert_eq!(reg.node_for(b), Some(n1));
        assert_eq!(reg.of(b).len(), 1);
        assert_eq!(reg.forget_node(n1), vec![b]);
        assert!(reg.of(b).is_empty());
        assert_eq!(reg.node_for(b), None);
    }
}
