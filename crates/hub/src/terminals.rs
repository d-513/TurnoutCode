//! Terminals on the Hub (`protocol/src/terminals.rs`): which shells the nodes have, in memory only.
//!
//! The node that has a terminal reports it (`DaemonEvent::Terminal`, `TerminalGone`, and the ports of
//! the terminal's owner id), resends all of them when it connects, and the Hub forgets a node's
//! terminals when it disconnects. A terminal is only ever changed by the node it came from, and a
//! new one is believed only from the node that holds its branch (`scheduler/terminals.rs`). The
//! registry is the gate for the PTY socket (only a terminal it knows, on the node that has it) and,
//! like runs, for previews of what listens in a terminal.

use crate::{
    error::{ApiErr, ApiResult},
    state::AppState,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use turnout_protocol::{
    ids::{BlockId, NodeId, ProjectId, TerminalId},
    ports::ChatPorts,
    terminals::{Terminal, TerminalState},
};

/// Most terminals the Hub keeps of one node: a node says what it likes, and a sandbox is not trusted.
const PER_NODE: usize = 100;

/// The node a PTY socket for this terminal goes to: the one that reported it, while it holds the
/// branch and is online.
pub async fn node_for(state: &AppState, id: TerminalId) -> ApiResult<NodeId> {
    let t = state
        .terminals
        .get(id)
        .ok_or_else(|| ApiErr::NotFound(format!("terminal {id}")))?;
    let holder = crate::db::leases::holder(&state.db, t.project_id, &t.branch).await?;
    if holder != Some(t.node_id) {
        return Err(ApiErr::Conflict(format!(
            "{} is no longer on this terminal's node",
            t.branch
        )));
    }
    if !state.nodes.is_online(t.node_id).await {
        return Err(ApiErr::NodeOffline("the terminal's node is offline".into()));
    }
    Ok(t.node_id)
}

#[derive(Clone, Default)]
pub struct Terminals(Arc<Mutex<HashMap<TerminalId, Terminal>>>);

impl Terminals {
    /// A node says how a terminal is. `Some`: it as it is now, if it is new or different and
    /// accepted (not another node's, not one too many).
    pub fn upsert(&self, node: NodeId, mut t: Terminal) -> Option<Terminal> {
        let mut all = self.0.lock().unwrap();
        t.node_id = node;
        match all.get_mut(&t.id) {
            Some(e) if e.node_id != node => None,
            Some(e) => {
                // The ports are the Hub's.
                t.ports = e.ports.clone();
                (*e != t).then(|| {
                    *e = t.clone();
                    t
                })
            }
            None => {
                if all.values().filter(|e| e.node_id == node).count() >= PER_NODE {
                    return None;
                }
                t.ports = None;
                all.insert(t.id, t.clone());
                Some(t)
            }
        }
    }

    /// The node found what listens for a terminal's owner id. `Some`: the terminal, if that
    /// changed it.
    pub fn set_ports(
        &self,
        node: NodeId,
        owner: BlockId,
        ports: Option<ChatPorts>,
    ) -> Option<Terminal> {
        let mut all = self.0.lock().unwrap();
        let e = all
            .get_mut(&TerminalId::from(owner))
            .filter(|e| e.node_id == node)?;
        (e.ports != ports).then(|| {
            e.ports = ports;
            e.clone()
        })
    }

    /// Whether this owner id is a terminal (of any node).
    pub fn is_terminal(&self, owner: BlockId) -> bool {
        self.0
            .lock()
            .unwrap()
            .contains_key(&TerminalId::from(owner))
    }

    pub fn get(&self, id: TerminalId) -> Option<Terminal> {
        self.0.lock().unwrap().get(&id).cloned()
    }

    /// Only the node it is on may say it is gone.
    pub fn remove(&self, node: NodeId, id: TerminalId) -> Option<Terminal> {
        let mut all = self.0.lock().unwrap();
        all.get(&id)
            .is_some_and(|e| e.node_id == node)
            .then_some(())?;
        all.remove(&id)
    }

    /// Forget a terminal whatever node it is on (closed by the user while its node was away).
    pub fn drop_terminal(&self, id: TerminalId) -> Option<Terminal> {
        self.0.lock().unwrap().remove(&id)
    }

    /// A branch or a project is deleted. `branch`: only that one.
    pub fn drop_of(&self, p: ProjectId, branch: Option<&str>) -> Vec<Terminal> {
        let mut all = self.0.lock().unwrap();
        let gone: Vec<TerminalId> = all
            .values()
            .filter(|e| e.project_id == p && branch.is_none_or(|b| e.branch == b))
            .map(|e| e.id)
            .collect();
        gone.into_iter().filter_map(|id| all.remove(&id)).collect()
    }

    /// The branch's terminals, oldest first.
    pub fn of_branch(&self, p: ProjectId, branch: &str) -> Vec<Terminal> {
        let mut v: Vec<Terminal> = self
            .0
            .lock()
            .unwrap()
            .values()
            .filter(|e| e.project_id == p && e.branch == branch)
            .cloned()
            .collect();
        v.sort_by_key(|t| (t.started_at, t.number, t.id));
        v
    }

    /// Every terminal of a project, oldest first.
    pub fn of_project(&self, p: ProjectId) -> Vec<Terminal> {
        let mut v: Vec<Terminal> = self
            .0
            .lock()
            .unwrap()
            .values()
            .filter(|e| e.project_id == p)
            .cloned()
            .collect();
        v.sort_by_key(|t| (t.started_at, t.number, t.id));
        v
    }

    /// Whether any live (non-exited) terminal runs on `node`.
    pub fn has_live_on_node(&self, node: NodeId) -> bool {
        self.0
            .lock()
            .unwrap()
            .values()
            .any(|e| e.node_id == node && e.state != TerminalState::Exited)
    }

    /// The node is gone: its terminals with it.
    pub fn forget_node(&self, node: NodeId) -> Vec<Terminal> {
        let mut all = self.0.lock().unwrap();
        let gone: Vec<TerminalId> = all
            .values()
            .filter(|e| e.node_id == node)
            .map(|e| e.id)
            .collect();
        gone.into_iter().filter_map(|id| all.remove(&id)).collect()
    }

    /// What a preview reaches among the terminals of these branches: `port` if a terminal reports
    /// it open or has it in its block, else the lowest open web port.
    pub fn preview(
        &self,
        p: ProjectId,
        branches: &[String],
        port: Option<u16>,
    ) -> Option<(String, NodeId, u16)> {
        let here: Vec<(Terminal, ChatPorts)> = self
            .of_project(p)
            .into_iter()
            .filter(|t| branches.contains(&t.branch) && t.state != TerminalState::Exited)
            .filter_map(|t| t.ports.clone().map(|ports| (t, ports)))
            .collect();
        match port {
            Some(port) => here.iter().find_map(|(t, ports)| {
                let open = ports.open.iter().any(|o| o.port == port);
                (open || (ports.start..=ports.end).contains(&port))
                    .then(|| (t.branch.clone(), t.node_id, port))
            }),
            None => here
                .iter()
                .flat_map(|(t, ports)| {
                    ports
                        .open
                        .iter()
                        .filter(|o| o.web)
                        .map(move |o| (o.port, t.branch.clone(), t.node_id))
                })
                .min()
                .map(|(port, b, n)| (b, n, port)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use turnout_protocol::ports::OpenPort;

    fn term(p: ProjectId, branch: &str, number: u32) -> Terminal {
        Terminal {
            id: TerminalId::new(),
            project_id: p,
            branch: branch.into(),
            node_id: NodeId::new(),
            number,
            shell: "/bin/sh".into(),
            state: TerminalState::Running,
            exit_code: None,
            reason: None,
            started_at: number as i64,
            ended_at: None,
            ports: None,
        }
    }

    #[test]
    fn a_terminal_is_changed_only_by_its_node_and_goes_with_it() {
        let (a, b, p) = (NodeId::new(), NodeId::new(), ProjectId::new());
        let ts = Terminals::default();
        let one = term(p, "main", 1);
        let got = ts.upsert(a, one.clone()).unwrap();
        assert_eq!(got.node_id, a, "the Hub says which node");
        assert!(ts.upsert(a, got.clone()).is_none(), "nothing new");
        let mut other = got.clone();
        other.state = TerminalState::Exited;
        assert!(ts.upsert(b, other.clone()).is_none(), "another node's");
        assert!(ts.remove(b, one.id).is_none());
        assert_eq!(ts.upsert(a, other).unwrap().state, TerminalState::Exited);

        let two = term(p, "main", 2);
        ts.upsert(a, two.clone());
        ts.upsert(b, term(p, "feat", 1));
        let numbers: Vec<u32> = ts.of_branch(p, "main").iter().map(|t| t.number).collect();
        assert_eq!(numbers, [1, 2]);
        assert!(ts.is_terminal(two.id.owner()) && !ts.is_terminal(BlockId::new()));

        assert_eq!(ts.forget_node(a).len(), 2);
        assert!(ts.of_branch(p, "main").is_empty());
        assert_eq!(ts.of_branch(p, "feat").len(), 1);
    }

    #[test]
    fn ports_are_the_hubs_and_reach_previews() {
        let (a, p) = (NodeId::new(), ProjectId::new());
        let ts = Terminals::default();
        let t = ts.upsert(a, term(p, "main", 1)).unwrap();
        let ports = ChatPorts {
            start: 20010,
            end: 20019,
            open: vec![OpenPort {
                port: 20010,
                addr: "127.0.0.1".into(),
                pid: 1,
                process: "vite".into(),
                web: true,
                title: None,
                left_running: false,
                inner: None,
            }],
        };
        assert!(
            ts.set_ports(NodeId::new(), t.id.owner(), Some(ports.clone()))
                .is_none()
        );
        assert_eq!(
            ts.set_ports(a, t.id.owner(), Some(ports.clone()))
                .unwrap()
                .ports,
            Some(ports)
        );
        // A later report of the node keeps them.
        let mut again = t.clone();
        again.ports = None;
        again.shell = "/bin/zsh".into();
        assert!(ts.upsert(a, again).unwrap().ports.is_some());

        let main = ["main".to_string()];
        assert_eq!(ts.preview(p, &main, None), Some(("main".into(), a, 20010)));
        assert_eq!(
            ts.preview(p, &main, Some(20015)),
            Some(("main".into(), a, 20015))
        );
        assert_eq!(ts.preview(p, &main, Some(3000)), None);
        assert_eq!(ts.preview(p, &["feat".to_string()], None), None);
    }
}
