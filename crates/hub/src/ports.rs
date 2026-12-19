//! What listens on each chat's ports (`protocol/src/ports.rs`), kept in memory only: the node
//! that holds the chat reports it and resends it when it connects. It is also the list of ports
//! a tunnel (`BLOCK_TCP`, previews) may reach: a port the chat reports open, or one inside its
//! block. Nothing else on a node is reachable through the Hub.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use turnout_protocol::{
    ids::{BlockId, NodeId},
    ports::ChatPorts,
};

#[derive(Clone, Default)]
pub struct Ports(Arc<Mutex<HashMap<BlockId, (NodeId, ChatPorts)>>>);

impl Ports {
    /// `true` when this changed what is known. `None` only clears what `node` itself reported.
    pub fn set(&self, block: BlockId, node: NodeId, ports: Option<ChatPorts>) -> bool {
        let mut all = self.0.lock().unwrap();
        match ports {
            Some(p) => {
                let new = (node, p);
                all.insert(block, new.clone()).as_ref() != Some(&new)
            }
            None => {
                all.get(&block).is_some_and(|(n, _)| *n == node) && all.remove(&block).is_some()
            }
        }
    }

    pub fn of(&self, block: BlockId) -> Option<ChatPorts> {
        self.0.lock().unwrap().get(&block).map(|(_, p)| p.clone())
    }

    /// The node a chat's ports were reported by, if the tunnel to `port` is allowed: the port is
    /// open or inside the chat's block.
    pub fn node_for(&self, block: BlockId, port: u16) -> Option<NodeId> {
        let all = self.0.lock().unwrap();
        let (node, p) = all.get(&block)?;
        allows(p, port).then_some(*node)
    }

    /// Of these chats, the first that reports `port` open or has it in its block.
    pub fn among(&self, blocks: &[BlockId], port: u16) -> Option<(BlockId, NodeId)> {
        blocks
            .iter()
            .find_map(|b| self.node_for(*b, port).map(|n| (*b, n)))
    }

    /// The lowest open web port among these chats, else the start of the first one's block.
    pub fn default_port(&self, blocks: &[BlockId]) -> Option<(BlockId, NodeId, u16)> {
        let all = self.0.lock().unwrap();
        let web = blocks
            .iter()
            .filter_map(|b| all.get(b).map(|(n, p)| (b, n, p)))
            .flat_map(|(b, n, p)| {
                p.open
                    .iter()
                    .filter(|o| o.web)
                    .map(move |o| (o.port, *b, *n))
            })
            .min();
        if let Some((port, b, n)) = web {
            return Some((b, n, port));
        }
        blocks
            .iter()
            .find_map(|b| all.get(b).map(|(n, p)| (*b, *n, p.start)))
    }

    /// The node is gone: its ports with it. Returns the chats that lost theirs.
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

fn allows(p: &ChatPorts, port: u16) -> bool {
    (p.start..=p.end).contains(&port) || p.open.iter().any(|o| o.port == port)
}

#[cfg(test)]
mod tests {
    use super::*;
    use turnout_protocol::ports::OpenPort;

    fn open(port: u16, web: bool) -> OpenPort {
        OpenPort {
            port,
            addr: "127.0.0.1".into(),
            pid: 1,
            process: "node".into(),
            web,
            title: None,
            left_running: false,
            inner: None,
        }
    }

    fn ports(open: Vec<OpenPort>) -> ChatPorts {
        ChatPorts {
            start: 10100,
            end: 10199,
            open,
        }
    }

    #[test]
    fn only_the_reporting_node_clears_and_gates_ports() {
        let (reg, b, n1, n2) = (
            Ports::default(),
            BlockId::new(),
            NodeId::new(),
            NodeId::new(),
        );
        assert!(reg.set(b, n1, Some(ports(vec![open(3000, true)]))));
        assert!(!reg.set(b, n1, Some(ports(vec![open(3000, true)]))));
        assert!(!reg.set(b, n2, None), "another node can't clear it");
        assert_eq!(reg.node_for(b, 3000), Some(n1));
        assert_eq!(reg.node_for(b, 10150), Some(n1), "inside the block");
        assert_eq!(reg.node_for(b, 22), None);
        assert_eq!(reg.default_port(&[b]), Some((b, n1, 3000)));
        assert_eq!(reg.among(&[b], 3000), Some((b, n1)));
        assert_eq!(reg.forget_node(n1), vec![b]);
        assert_eq!(reg.node_for(b, 3000), None);
    }
}
