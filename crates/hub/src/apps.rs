//! Applications on the Hub (`protocol/src/apps.rs`): what runs on the nodes, kept in memory only.
//!
//! The node that has a run reports it (`DaemonEvent::App`, `AppOutput`, and the ports of the run's
//! owner id), resends all of them when it connects, and the Hub forgets a node's runs when it
//! disconnects. A run is only ever changed by the node it came from. The Hub keeps the end of each
//! run's output ([`Ring`]) for people who open the page later, and is the gate for previews: a
//! run's open ports and its block are reachable through it ([`Apps::previewable`]).

use crate::{
    code,
    error::{ApiErr, ApiResult},
    state::AppState,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use turnout_protocol::{
    api::{CodeQuery, CodeVersion},
    apps::{AppChat, AppOutput, AppRun, BranchApps, ProjectApps, Ring},
    config::{AppCommand, REPO_CONFIG_FILE, RepoConfig},
    desktop::DesktopState,
    ids::{BlockId, NodeId, ProjectId, RunId},
    model::{BlockStatus, NodeStatus},
    ports::ChatPorts,
};

/// Most runs the Hub keeps of one node: a node says what it likes, and a sandbox is not trusted.
const PER_NODE: usize = 100;

struct Entry {
    node: NodeId,
    run: AppRun,
    ring: Ring,
}

/// What a report changed.
#[derive(Default)]
pub struct Changed {
    /// The run as it is now, if it is new or different.
    pub run: Option<AppRun>,
    /// Older runs of the same command and branch that this one replaced.
    pub replaced: Vec<AppRun>,
}

#[derive(Clone, Default)]
pub struct Apps(Arc<Mutex<HashMap<RunId, Entry>>>);

impl Apps {
    /// A node says how a run is. `None` in `Changed::run`: nothing new, or not accepted (it is
    /// another node's, or the node has too many).
    pub fn upsert(&self, node: NodeId, run: AppRun) -> Changed {
        self.put(node, run, false)
    }

    /// The node's answer to starting a run: its first state, so it never replaces what the node
    /// has reported since (its events may arrive before the answer).
    pub fn add(&self, node: NodeId, run: AppRun) -> Changed {
        self.put(node, run, true)
    }

    fn put(&self, node: NodeId, mut run: AppRun, only_new: bool) -> Changed {
        let mut all = self.0.lock().unwrap();
        run.node_id = node;
        let mut changed = Changed::default();
        match all.get_mut(&run.id) {
            Some(e) if e.node != node || only_new => return changed,
            Some(e) => {
                // What the node doesn't say is the Hub's.
                run.ports = e.run.ports.clone();
                run.desktop = e.run.desktop.clone();
                run.output_len = e.ring.end();
                if e.run != run {
                    e.run = run.clone();
                    changed.run = Some(run);
                }
                return changed;
            }
            None => {}
        }
        if all.values().filter(|e| e.node == node).count() >= PER_NODE {
            return changed;
        }
        let same: Vec<RunId> = all
            .values()
            .filter(|e| {
                e.run.project_id == run.project_id
                    && e.run.branch == run.branch
                    && e.run.command == run.command
            })
            .map(|e| e.run.id)
            .collect();
        for id in same {
            if let Some(e) = all.remove(&id) {
                changed.replaced.push(e.run);
            }
        }
        run.ports = None;
        run.desktop = None;
        run.output_len = 0;
        all.insert(
            run.id,
            Entry {
                node,
                run: run.clone(),
                ring: Ring::default(),
            },
        );
        changed.run = Some(run);
        changed
    }

    /// What a run wrote. `None`: unknown run, or another node's. Else the run with its new
    /// `output_len`.
    pub fn output(&self, node: NodeId, id: RunId, offset: u64, text: &str) -> Option<AppRun> {
        let mut all = self.0.lock().unwrap();
        let e = all.get_mut(&id).filter(|e| e.node == node)?;
        e.ring.put(offset, text);
        e.run.output_len = e.ring.end();
        Some(e.run.clone())
    }

    /// The node found what listens for a run's owner id ([`RunId::owner`]). `Some`: the run, if
    /// that changed it.
    pub fn set_ports(
        &self,
        node: NodeId,
        owner: BlockId,
        ports: Option<ChatPorts>,
    ) -> Option<AppRun> {
        let mut all = self.0.lock().unwrap();
        let e = all
            .get_mut(&RunId::from(owner))
            .filter(|e| e.node == node)?;
        (e.run.ports != ports).then(|| {
            e.run.ports = ports;
            e.run.clone()
        })
    }

    /// The node reported the virtual screen of a GUI run's owner id ([`RunId::owner`]). `Some`:
    /// the run, if its desktop state changed.
    pub fn set_desktop(
        &self,
        node: NodeId,
        owner: BlockId,
        desktop: Option<DesktopState>,
    ) -> Option<AppRun> {
        let mut all = self.0.lock().unwrap();
        let e = all
            .get_mut(&RunId::from(owner))
            .filter(|e| e.node == node)?;
        (e.run.desktop != desktop).then(|| {
            e.run.desktop = desktop;
            e.run.clone()
        })
    }

    /// Whether this owner id is a run (of any node).
    pub fn is_run(&self, owner: BlockId) -> bool {
        self.0.lock().unwrap().contains_key(&RunId::from(owner))
    }

    pub fn remove(&self, node: NodeId, id: RunId) -> Option<AppRun> {
        let mut all = self.0.lock().unwrap();
        all.get(&id).is_some_and(|e| e.node == node).then_some(())?;
        all.remove(&id).map(|e| e.run)
    }

    /// Forget a run whatever node it is on (the user cleared it, and the node is gone).
    pub fn drop_run(&self, id: RunId) -> Option<AppRun> {
        self.0.lock().unwrap().remove(&id).map(|e| e.run)
    }

    /// A branch or a project is deleted: its runs are not shown any more. `branch`: only that one.
    pub fn drop_of(&self, p: ProjectId, branch: Option<&str>) -> Vec<AppRun> {
        let mut all = self.0.lock().unwrap();
        let gone: Vec<RunId> = all
            .values()
            .filter(|e| e.run.project_id == p && branch.is_none_or(|b| e.run.branch == b))
            .map(|e| e.run.id)
            .collect();
        gone.into_iter()
            .filter_map(|id| all.remove(&id))
            .map(|e| e.run)
            .collect()
    }

    pub fn get(&self, id: RunId) -> Option<AppRun> {
        self.0.lock().unwrap().get(&id).map(|e| e.run.clone())
    }

    pub fn output_of(&self, id: RunId) -> Option<AppOutput> {
        self.0.lock().unwrap().get(&id).map(|e| e.ring.output())
    }

    /// Every run of a project, oldest first.
    pub fn of_project(&self, p: ProjectId) -> Vec<AppRun> {
        let mut v: Vec<AppRun> = self
            .0
            .lock()
            .unwrap()
            .values()
            .filter(|e| e.run.project_id == p)
            .map(|e| e.run.clone())
            .collect();
        v.sort_by_key(|r| (r.started_at, r.id));
        v
    }

    /// Runs of the project that are not over.
    pub fn live_in(&self, p: ProjectId) -> usize {
        self.of_project(p)
            .iter()
            .filter(|r| !r.state.over())
            .count()
    }

    /// The command's run on the branch, if there is one that is not over.
    pub fn live_of(&self, p: ProjectId, branch: &str, command: &str) -> Option<AppRun> {
        self.of_project(p)
            .into_iter()
            .find(|r| r.branch == branch && r.command == command && !r.state.over())
    }

    /// Whether any live (non-over) app command runs on `node`.
    pub fn has_live_on_node(&self, node: NodeId) -> bool {
        self.0
            .lock()
            .unwrap()
            .values()
            .any(|e| e.node == node && !e.run.state.over())
    }

    /// The node is gone: its runs with it.
    pub fn forget_node(&self, node: NodeId) -> Vec<AppRun> {
        let mut all = self.0.lock().unwrap();
        let gone: Vec<RunId> = all
            .values()
            .filter(|e| e.node == node)
            .map(|e| e.run.id)
            .collect();
        gone.into_iter()
            .filter_map(|id| all.remove(&id))
            .map(|e| e.run)
            .collect()
    }

    /// What a preview reaches among the runs of these branches: `port` if a run reports it open
    /// or has it in its block, else the lowest open web port, else the start of a block.
    pub fn preview(
        &self,
        p: ProjectId,
        branches: &[String],
        port: Option<u16>,
    ) -> Option<(String, NodeId, u16)> {
        let all = self.0.lock().unwrap();
        let mut here: Vec<&Entry> = all
            .values()
            .filter(|e| e.run.project_id == p && branches.contains(&e.run.branch))
            .filter(|e| !e.run.state.over())
            .collect();
        here.sort_by_key(|e| (e.run.started_at, e.run.id));
        fn with(e: &Entry) -> Option<(&Entry, ChatPorts)> {
            e.run.ports.clone().map(|ports| (e, ports))
        }
        match port {
            Some(port) => here.iter().find_map(|e| {
                let (e, ports) = with(e)?;
                let open = ports.open.iter().any(|o| o.port == port);
                (open || (ports.start..=ports.end).contains(&port))
                    .then(|| (e.run.branch.clone(), e.node, port))
            }),
            None => {
                let web = here
                    .iter()
                    .filter_map(|e| with(e))
                    .flat_map(|(e, p)| {
                        let (b, n) = (e.run.branch.clone(), e.node);
                        p.open
                            .into_iter()
                            .filter(|o| o.web)
                            .map(move |o| (o.port, b.clone(), n))
                    })
                    .min();
                if let Some((port, b, n)) = web {
                    return Some((b, n, port));
                }
                here.iter()
                    .find_map(|e| with(e).map(|(e, p)| (e.run.branch.clone(), e.node, p.start)))
            }
        }
    }
}

/// A branch's commands, from its `.turnout.toml`, and what is wrong with the file.
pub async fn commands_of(
    state: &AppState,
    p: ProjectId,
    branch: &str,
) -> (Vec<AppCommand>, Option<String>) {
    match repo_config(state, p, branch).await {
        Ok(c) => (c.commands, None),
        Err(e) => (vec![], Some(e)),
    }
}

/// A branch's `.turnout.toml` as the Hub knows it: the committed file with the uncommitted work the
/// node last synced laid over it; the defaults without one. `Err`: what is wrong with it.
pub async fn repo_config(
    state: &AppState,
    p: ProjectId,
    branch: &str,
) -> Result<RepoConfig, String> {
    let q = CodeQuery {
        branch: Some(branch.to_owned()),
        version: CodeVersion::Local,
        path: Some(REPO_CONFIG_FILE.to_owned()),
        ..Default::default()
    };
    let file = match code::file(state, p, &q).await {
        Ok(f) => f,
        // No file, no branch yet: nothing is set.
        Err(ApiErr::NotFound(_)) => return Ok(RepoConfig::default()),
        Err(e) => {
            tracing::debug!(%p, branch, error = ?e, "reading .turnout.toml failed");
            return Ok(RepoConfig::default());
        }
    };
    match file.text {
        Some(text) => RepoConfig::from_toml_str(&text),
        None => Ok(RepoConfig::default()),
    }
}

/// `GET /projects/{id}/apps`: the default branch, and every branch where something runs or a
/// chat has a port open, with the branches the page asked for besides.
pub async fn project_apps(
    state: &AppState,
    p: ProjectId,
    default_branch: &str,
    asked: &[String],
) -> ApiResult<ProjectApps> {
    let db = &state.db;
    let runs = state.apps.of_project(p);
    let blocks = crate::db::blocks::list_for_project(db, p).await?;
    let mut chats: HashMap<String, Vec<AppChat>> = HashMap::new();
    for b in blocks {
        let Some(ports) = state.ports.of(b.id).filter(|p| !p.open.is_empty()) else {
            continue;
        };
        chats.entry(b.branch.clone()).or_default().push(AppChat {
            block_id: b.id,
            title: b.title,
            status: b.status,
            ports,
        });
    }
    let mut names: Vec<String> = vec![default_branch.to_owned()];
    let rest = runs
        .iter()
        .map(|r| r.branch.clone())
        .chain(chats.keys().cloned())
        .chain(asked.iter().cloned());
    for b in rest {
        if !names.contains(&b) {
            names.push(b);
        }
    }
    // The others in a steady order.
    names[1..].sort();
    let mut branches = Vec::new();
    for branch in names {
        let (commands, config_error) = commands_of(state, p, &branch).await;
        let lease = crate::db::leases::get(db, p, &branch).await?;
        let mut here = chats.remove(&branch).unwrap_or_default();
        here.sort_by_key(|c| c.block_id);
        let busy = busy(
            state,
            p,
            &branch,
            lease.as_ref().map_or(0, |l| l.active_count),
        )
        .await?;
        branches.push(BranchApps {
            default: branch == default_branch,
            node_id: lease.and_then(|l| l.holder_node_id),
            preferred_node_id: crate::db::apps::node(db, p, &branch).await?,
            busy,
            commands,
            config_error,
            runs: runs
                .iter()
                .filter(|r| r.branch == branch)
                .cloned()
                .collect(),
            chats: here,
            branch,
        });
    }
    Ok(ProjectApps { branches })
}

/// Why a branch can't change nodes now: something uses it, other than applications.
pub async fn busy(
    state: &AppState,
    p: ProjectId,
    branch: &str,
    active: i64,
) -> ApiResult<Option<String>> {
    if active == 0 {
        return Ok(None);
    }
    if let Some(why) = crate::edit::in_use(state, p, branch).await? {
        return Ok(Some(why));
    }
    if crate::db::edits::on(&state.db, p, branch).await?.is_some() {
        return Ok(Some("you are editing it by hand".into()));
    }
    Ok(Some("a chat has it open".into()))
}

/// A node can take a branch to run something on: a computer that is up and runs chats.
pub fn can_run(n: &turnout_protocol::model::Node) -> bool {
    n.status == NodeStatus::Online && n.capabilities.runner.is_some()
}

/// A chat that works (not finished, not waiting to start).
pub fn works(s: BlockStatus) -> bool {
    matches!(s, BlockStatus::Running | BlockStatus::NeedsApproval)
}

#[cfg(test)]
mod tests {
    use super::*;
    use turnout_protocol::{
        apps::RunState,
        config::CommandKind,
        ports::{BLOCK_SIZE, POOL_START},
    };

    fn run(p: ProjectId, branch: &str, command: &str) -> AppRun {
        AppRun {
            id: RunId::new(),
            project_id: p,
            branch: branch.into(),
            node_id: NodeId::new(),
            command: command.into(),
            kind: CommandKind::Service,
            line: "x".into(),
            cwd: None,
            state: RunState::Running,
            exit_code: None,
            reason: None,
            started_at: 1,
            ended_at: None,
            started_by: None,
            ports: None,
            output_len: 0,
            gui: false,
            desktop: None,
        }
    }

    fn ports() -> ChatPorts {
        ChatPorts {
            start: POOL_START,
            end: POOL_START + BLOCK_SIZE - 1,
            open: vec![],
        }
    }

    #[test]
    fn a_run_is_its_nodes_and_one_per_command() {
        let (apps, p, n1, n2) = (
            Apps::default(),
            ProjectId::new(),
            NodeId::new(),
            NodeId::new(),
        );
        let first = run(p, "main", "dev");
        let c = apps.upsert(n1, first.clone());
        assert_eq!(
            c.run.as_ref().unwrap().node_id,
            n1,
            "the connection says which node"
        );
        assert!(apps.upsert(n1, first.clone()).run.is_none(), "nothing new");
        let mut later = first.clone();
        later.state = RunState::Exited;
        assert!(apps.upsert(n1, later).run.is_some());
        assert!(
            apps.add(n1, first.clone()).run.is_none(),
            "the answer to start never replaces a later report"
        );
        assert_eq!(apps.get(first.id).unwrap().state, RunState::Exited);
        apps.upsert(n1, first.clone());
        // Another node can't take it over, or change or clear it.
        assert!(apps.upsert(n2, first.clone()).run.is_none());
        assert!(apps.output(n2, first.id, 0, "x").is_none());
        assert!(
            apps.set_ports(n2, first.id.owner(), Some(ports()))
                .is_none()
        );
        assert!(apps.remove(n2, first.id).is_none());
        // Ports and output are the Hub's own, whatever a report says.
        assert!(
            apps.set_ports(n1, first.id.owner(), Some(ports()))
                .is_some()
        );
        assert!(
            apps.set_ports(n1, first.id.owner(), Some(ports()))
                .is_none()
        );
        assert_eq!(
            apps.output(n1, first.id, 0, "héllo\n").unwrap().output_len,
            6
        );
        let mut again = first.clone();
        again.state = RunState::Exited;
        let got = apps.upsert(n1, again).run.unwrap();
        assert_eq!((got.output_len, got.ports.is_some()), (6, true));
        // A new run of the same command replaces it.
        let second = run(p, "main", "dev");
        let c = apps.upsert(n1, second.clone());
        assert_eq!(c.replaced.len(), 1);
        assert!(apps.get(first.id).is_none() && apps.get(second.id).is_some());
        assert!(apps.is_run(second.id.owner()) && !apps.is_run(BlockId::new()));
        assert_eq!(apps.live_in(p), 1);
        assert!(apps.live_of(p, "main", "dev").is_some());
        assert!(apps.live_of(p, "main", "other").is_none());
        // What a preview may reach.
        let main = vec!["main".to_owned()];
        assert!(
            apps.preview(p, &main, None).is_none(),
            "no ports reported yet"
        );
        apps.set_ports(n1, second.id.owner(), Some(ports()));
        assert_eq!(
            apps.preview(p, &main, None),
            Some(("main".into(), n1, POOL_START))
        );
        assert_eq!(
            apps.preview(p, &main, Some(POOL_START + 3)).unwrap().2,
            POOL_START + 3
        );
        assert!(
            apps.preview(p, &main, Some(3000)).is_none(),
            "outside the block, not open"
        );
        assert!(apps.preview(p, &["other".to_owned()], None).is_none());
        assert_eq!(apps.forget_node(n1).len(), 1);
        assert!(apps.get(second.id).is_none());
    }

    #[test]
    fn a_node_can_only_have_so_many() {
        let (apps, p, n) = (Apps::default(), ProjectId::new(), NodeId::new());
        for i in 0..PER_NODE {
            assert!(apps.upsert(n, run(p, "b", &format!("c{i}"))).run.is_some());
        }
        assert!(apps.upsert(n, run(p, "b", "one-more")).run.is_none());
    }

    #[test]
    fn a_gui_runs_desktop_is_scoped_to_its_node_and_preserved_across_updates() {
        let (apps, p, n1, n2) = (
            Apps::default(),
            ProjectId::new(),
            NodeId::new(),
            NodeId::new(),
        );
        let mut r = run(p, "main", "desktop");
        r.gui = true;
        apps.upsert(n1, r.clone());
        let d = DesktopState {
            mode: turnout_protocol::desktop::DesktopMode::Isolated,
            width: 1280,
            height: 800,
            scale: 1,
            windows: vec![],
            taken_over: false,
        };
        // Another node cannot attach or clear a screen on n1's run.
        assert!(
            apps.set_desktop(n2, r.id.owner(), Some(d.clone()))
                .is_none()
        );
        let updated = apps
            .set_desktop(n1, r.id.owner(), Some(d.clone()))
            .expect("sets desktop");
        assert_eq!(updated.desktop.as_ref(), Some(&d));
        assert!(
            apps.set_desktop(n1, r.id.owner(), Some(d.clone()))
                .is_none(),
            "unchanged state returns None"
        );
        // Upserts from the node preserve the Hub's desktop state.
        let mut r2 = r.clone();
        r2.reason = Some("still running".into());
        let preserved = apps.upsert(n1, r2).run.unwrap();
        assert_eq!(preserved.desktop.as_ref(), Some(&d));
        // Clearing on close removes it.
        let cleared = apps.set_desktop(n1, r.id.owner(), None).unwrap();
        assert!(cleared.desktop.is_none());
    }
}
