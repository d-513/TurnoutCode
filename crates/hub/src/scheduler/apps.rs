//! Applications: running a command of `.turnout.toml` on a branch (`protocol/src/apps.rs`).
//!
//! A run lives on the node that has the branch (`branch_leases.holder_node_id`); this module only
//! decides **where** and asks that node. It never takes the branch from a chat or an editor:
//!
//! * the branch is on a node and no other is asked for: it runs there, next to its chats;
//! * the branch has no node: the node named in the request, else the one remembered for the
//!   branch (`app_nodes`), else the command's `node`, else any computer that is up, and the
//!   branch's lease goes there;
//! * another node is asked for than the one that has it: that is a move, which only happens with
//!   leave (`move_branch`) and while nothing uses the branch (no chat works there, nobody edits
//!   it): the old node saves the branch to the Hub and lets go (`FlushAndRelease`, which stops what
//!   ran there), the lease goes to the new one. A node that is offline can't be asked: the lease
//!   is taken from it like Force Unlock does (new epoch), and what it did meanwhile arrives as
//!   a branch of its own.
//!
//! Sandboxes are not trusted: only a node that has chats of the project can be given its code,
//! and the Hub never starts anything on one by itself. Whatever a node reports about runs is
//! believed only for branches it holds.

use super::{Scheduler, cleanup::Busy, ops::validate_branch};
use crate::{
    apps as registry, db,
    error::{ApiErr, ApiResult},
};
use turnout_protocol::{
    apps::{AppRun, StartAppRequest, StartAppSpec},
    events::ServerEvent,
    ids::{NodeId, ProjectId, RunId},
    model::{IsolationTier, Node, NodeStatus, Project},
    now_ms,
    rpc::{DaemonEvent, DaemonResponse, HubRequest, RpcError, rpc_error_codes as codes},
};

/// Where a command goes.
#[derive(Debug, PartialEq)]
pub(super) enum Placement {
    /// The branch is on this node already.
    Stay(NodeId),
    /// The branch has no node: it goes here.
    Fresh(NodeId),
    /// The branch goes from one node to another.
    Move { from: NodeId, to: NodeId },
}

/// What [`place`] decides from.
pub(super) struct Facts<'a> {
    pub branch: &'a str,
    /// The node that has the branch.
    pub holder: Option<&'a Node>,
    pub nodes: &'a [Node],
    /// What the request asks for.
    pub wanted: Option<NodeId>,
    pub remembered: Option<NodeId>,
    /// The command's `node`, by name.
    pub by_name: Option<NodeId>,
    pub move_branch: bool,
    /// Why the branch can't change nodes now, if it can't.
    pub busy: Option<String>,
}

/// What a caller asks of [`Scheduler::claim_branch`].
pub(super) struct Wanted {
    pub node: Option<NodeId>,
    /// A node named by what is started (a command's `node`).
    pub by_name: Option<NodeId>,
    pub move_branch: bool,
}

/// The branch is the node's and ready to be used there.
pub(super) struct Claimed {
    pub node: NodeId,
    pub lease_epoch: i64,
    pub restore: Option<turnout_protocol::cas::CasManifest>,
    /// Keeps a branch that just moved in `transfers` until the caller is done with it.
    pub _moving: Option<Busy>,
}

fn is_up(n: &Node) -> bool {
    matches!(n.status, NodeStatus::Online | NodeStatus::Draining)
}

/// Pure: the rules above.
pub(super) fn place(f: &Facts) -> ApiResult<Placement> {
    let node = |id: NodeId| f.nodes.iter().find(|n| n.id == id);
    let eligible = |n: &Node| registry::can_run(n);
    let wanted = match f.wanted {
        Some(id) => {
            let n = node(id).ok_or_else(|| ApiErr::NotFound(format!("node {id}")))?;
            if n.capabilities.runner.is_none() {
                return Err(ApiErr::Conflict(format!("{} doesn't run anything", n.name)));
            }
            if !is_up(n) {
                return Err(ApiErr::NodeOffline(format!("{} is offline", n.name)));
            }
            if n.status == NodeStatus::Draining && f.holder.map(|h| h.id) != Some(n.id) {
                return Err(ApiErr::Conflict(format!(
                    "{} is not taking new work",
                    n.name
                )));
            }
            Some(n)
        }
        None => None,
    };
    let branch = f.branch;
    if let Some(h) = f.holder {
        let stays = wanted.is_none_or(|w| w.id == h.id);
        if stays {
            return match is_up(h) && h.capabilities.runner.is_some() {
                true => Ok(Placement::Stay(h.id)),
                false => Err(ApiErr::NodeOffline(format!(
                    "{branch} is on {}, which is offline. Pick another node to move it there, or wait for {}.",
                    h.name, h.name
                ))),
            };
        }
        let to = wanted.expect("not staying means another node was asked for");
        if let Some(why) = &f.busy {
            return Err(ApiErr::Conflict(format!(
                "{branch} is on {} and can't move to {} now: {why}.",
                h.name, to.name
            )));
        }
        if !f.move_branch {
            return Err(ApiErr::Elsewhere(format!(
                "{branch} is on {}. Moving it to {} stops what runs there now.",
                h.name, to.name
            )));
        }
        return Ok(Placement::Move {
            from: h.id,
            to: to.id,
        });
    }
    if let Some(w) = wanted {
        return Ok(Placement::Fresh(w.id));
    }
    // Remembered, or the command's own: if it is up. Else any computer, one that is not a sandbox.
    let usable = |id: Option<NodeId>| id.and_then(node).filter(|n| eligible(n));
    if let Some(n) = usable(f.remembered).or_else(|| usable(f.by_name)) {
        return Ok(Placement::Fresh(n.id));
    }
    let mut any: Vec<&Node> = f
        .nodes
        .iter()
        .filter(|n| eligible(n) && n.isolation_tier != IsolationTier::Sandboxed)
        .collect();
    any.sort_by(|a, b| (&a.name, a.id).cmp(&(&b.name, b.id)));
    any.first()
        .map(|n| Placement::Fresh(n.id))
        .ok_or_else(|| ApiErr::NodeOffline("no computer is up to run it".into()))
}

pub(super) fn rpc_error(e: RpcError, what: &str) -> ApiErr {
    match e.code.as_str() {
        codes::NOT_FOUND => ApiErr::NotFound(e.message),
        codes::BUSY | codes::UNSUPPORTED | codes::UNFINISHED | codes::STALE_EPOCH => {
            ApiErr::Conflict(e.message)
        }
        _ => ApiErr::NodeOffline(format!("{what}: {}", e.message)),
    }
}

impl Scheduler {
    /// `POST /projects/{id}/apps/runs`.
    pub async fn start_app(&self, p: ProjectId, req: StartAppRequest) -> ApiResult<AppRun> {
        let db = &self.state.db;
        let project = db::projects::get(db, p)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("project {p}")))?;
        let branch = req.branch.trim().to_owned();
        validate_branch(&branch)?;
        self.usable(p, &branch).await?;
        if !self.state.repos.ensure_local(p, &branch).await? {
            return Err(ApiErr::NotFound(format!("branch {branch}")));
        }
        let (commands, broken) = registry::commands_of(&self.state, p, &branch).await;
        if let Some(e) = broken {
            return Err(ApiErr::BadRequest(format!(
                ".turnout.toml of {branch} has a mistake: {e}"
            )));
        }
        let cmd = commands
            .iter()
            .find(|c| c.name == req.command)
            .ok_or_else(|| {
                ApiErr::NotFound(format!("{branch} has no command \"{}\"", req.command))
            })?;
        if self.state.apps.live_of(p, &branch, &cmd.name).is_some() {
            return Err(ApiErr::Conflict(format!(
                "\"{}\" is running on {branch} already. Restart it instead.",
                cmd.name
            )));
        }
        let owner = self
            .state
            .project_owner(p)
            .await
            .ok_or_else(|| ApiErr::NotFound(format!("project {p}")))?;
        let nodes = db::nodes::list_for_user(db, owner).await?;
        let by_name = cmd.node.as_deref().and_then(|name| {
            let n = nodes.iter().find(|n| n.name.eq_ignore_ascii_case(name));
            n.map(|n| n.id)
        });
        let claimed = self
            .claim_branch(
                &project,
                &branch,
                &nodes,
                Wanted {
                    node: req.node_id,
                    by_name,
                    move_branch: req.move_branch,
                },
            )
            .await?;
        let node = claimed.node;
        let spec = StartAppSpec {
            project,
            branch: branch.clone(),
            lease_epoch: claimed.lease_epoch,
            restore_snapshot: claimed.restore.clone(),
            command: cmd.name.clone(),
        };
        let run = match self
            .dispatch
            .request(node, HubRequest::StartApp(Box::new(spec)))
            .await
        {
            Ok(DaemonResponse::App(run)) => run,
            Ok(_) => {
                return Err(ApiErr::Internal(anyhow::anyhow!(
                    "unexpected answer to StartApp"
                )));
            }
            Err(e) => return Err(rpc_error(e, "the node could not start it")),
        };
        if req.node_id.is_some()
            && let Err(e) = db::apps::set_node(db, p, &branch, node, now_ms()).await
        {
            tracing::warn!(error = %e, "remembering the node for applications failed");
        }
        self.app_put(node, run.clone(), true).await?;
        Ok(self.state.apps.get(run.id).unwrap_or(run))
    }

    /// The branch on the node it is to be used on (`place`): stays, comes to a node, or moves
    /// (with the user's yes), and is made ready there. What applications and terminals share.
    pub(super) async fn claim_branch(
        &self,
        project: &Project,
        branch: &str,
        nodes: &[Node],
        want: Wanted,
    ) -> ApiResult<Claimed> {
        let db = &self.state.db;
        let p = project.id;
        let remembered = db::apps::node(db, p, branch).await?;
        let key = (p, branch.to_owned());

        // What the branch is like now, and where that sends the command.
        let (placement, lease, busy) = {
            let _g = self.lock.lock().await;
            let now = now_ms();
            db::leases::ensure(db, p, branch, now).await?;
            let lease = db::leases::get(db, p, branch)
                .await?
                .ok_or_else(|| ApiErr::Internal(anyhow::anyhow!("lease row vanished")))?;
            if self.transfers.lock().unwrap().contains(&key) {
                return Err(ApiErr::Conflict(format!(
                    "{branch} is just moving between nodes. Try again in a moment."
                )));
            }
            let holder = nodes
                .iter()
                .find(|n| Some(n.id) == lease.holder_node_id)
                .cloned();
            let facts = Facts {
                branch,
                holder: holder.as_ref(),
                nodes,
                wanted: want.node,
                remembered,
                by_name: want.by_name,
                move_branch: want.move_branch,
                busy: self.in_the_way(project, branch).await?,
            };
            let placement = place(&facts)?;
            // A sandbox is given the code of projects it works on, and that only by its chats.
            let target = match placement {
                Placement::Stay(n) | Placement::Fresh(n) | Placement::Move { to: n, .. } => n,
            };
            let to = nodes.iter().find(|n| n.id == target);
            if to.is_some_and(|n| n.isolation_tier == IsolationTier::Sandboxed)
                && !db::blocks::node_works_on(db, target, p).await?
            {
                return Err(ApiErr::Conflict(
                    "a sandbox only gets the code of projects it has chats in. Start a chat there first".into(),
                ));
            }
            // Nobody takes the branch somewhere else while it moves.
            let busy = match placement {
                Placement::Move { .. } => {
                    self.transfers.lock().unwrap().insert(key.clone());
                    Some(Busy(vec![(self.transfers.clone(), key.clone())]))
                }
                _ => None,
            };
            (placement, lease, busy)
        };

        let node = match placement {
            Placement::Stay(n) => n,
            Placement::Fresh(n) => {
                let _g = self.lock.lock().await;
                db::leases::set_holder(db, p, branch, Some(n), now_ms()).await?;
                self.emit_lease(p, branch).await;
                n
            }
            Placement::Move { from, to } => {
                self.hand_over(p, branch, from, to, lease.lease_epoch)
                    .await?;
                to
            }
        };

        let now = now_ms();
        let lease_now = db::leases::get(db, p, branch)
            .await?
            .unwrap_or(lease.clone());
        if let Err(e) = self
            .state
            .repos
            .ensure_initial_commit(p, &project.default_branch)
            .await
        {
            tracing::warn!(%p, error = %e, "seeding initial commit failed");
        }
        self.reserve_workspace(node, p, branch, now).await?;
        // For a branch that has just come to this node the old holder is what `lease` says.
        let shared = !db::leases::users_of_branch(db, p, branch).await?.is_empty();
        let restore = self.restore_for(p, branch, node, &lease, shared).await?;
        Ok(Claimed {
            node,
            lease_epoch: lease_now.lease_epoch,
            restore,
            _moving: busy,
        })
    }

    /// The branch goes from `from` to `to`: `from` saves it to the Hub and lets go, then the
    /// lease is `to`'s. Caller keeps the branch in `transfers`.
    async fn hand_over(
        &self,
        p: ProjectId,
        branch: &str,
        from: NodeId,
        to: NodeId,
        epoch: i64,
    ) -> ApiResult<()> {
        let db = &self.state.db;
        let up = db::nodes::get(db, from).await?.is_some_and(|n| is_up(&n));
        let mut offline = !up;
        if up {
            let req = HubRequest::FlushAndRelease {
                project_id: p,
                branch: branch.to_owned(),
                lease_epoch: epoch,
            };
            match self.dispatch.request(from, req).await {
                Ok(_) => {}
                Err(e) if e.code == codes::NODE_OFFLINE || e.code == codes::TIMEOUT => {
                    offline = true;
                }
                Err(e) => return Err(rpc_error(e, "the node could not hand the branch over")),
            }
        }
        let _g = self.lock.lock().await;
        let now = now_ms();
        if offline {
            // Whatever it did while out of reach is not this branch's any more.
            db::leases::fence(db, p, branch, now).await?;
        }
        db::leases::set_holder(db, p, branch, Some(to), now).await?;
        self.emit_lease(p, branch).await;
        Ok(())
    }

    /// `POST /apps/runs/{id}/stop`; `forget`: `DELETE /apps/runs/{id}`.
    pub async fn stop_app(&self, id: RunId, forget: bool) -> ApiResult<AppRun> {
        let run = self
            .state
            .apps
            .get(id)
            .ok_or_else(|| ApiErr::NotFound(format!("run {id}")))?;
        let req = HubRequest::StopApp { run_id: id, forget };
        match self.dispatch.request(run.node_id, req).await {
            Ok(DaemonResponse::App(r)) => {
                self.app_reported(run.node_id, r).await?;
            }
            Ok(_) => {}
            // The node doesn't have it any more: neither will the Hub.
            Err(e) if e.code == codes::NOT_FOUND => {
                self.forget_app(&run);
                return Ok(run);
            }
            Err(e) => return Err(rpc_error(e, "the node could not stop it")),
        }
        if forget {
            self.forget_app(&run);
        }
        Ok(self.state.apps.get(id).unwrap_or(run))
    }

    fn forget_app(&self, run: &AppRun) {
        if let Some(r) = self.state.apps.drop_run(run.id) {
            self.state.emit_project_sync(
                r.project_id,
                ServerEvent::AppRemoved {
                    project_id: r.project_id,
                    run_id: r.id,
                },
            );
        }
    }

    /// `POST /apps/runs/{id}/restart`: where it is, as it was started.
    pub async fn restart_app(&self, id: RunId) -> ApiResult<AppRun> {
        let run = self
            .state
            .apps
            .get(id)
            .ok_or_else(|| ApiErr::NotFound(format!("run {id}")))?;
        if !run.state.over() {
            self.stop_app(id, false).await?;
        }
        self.start_app(
            run.project_id,
            StartAppRequest {
                branch: run.branch,
                command: run.command,
                node_id: Some(run.node_id),
                move_branch: false,
            },
        )
        .await
    }

    /// `POST /apps/runs/{id}/ports/{port}/stop`.
    pub async fn stop_app_port(&self, id: RunId, port: u16) -> ApiResult<AppRun> {
        let run = self
            .state
            .apps
            .get(id)
            .ok_or_else(|| ApiErr::NotFound(format!("run {id}")))?;
        if !run
            .ports
            .as_ref()
            .is_some_and(|p| p.open.iter().any(|o| o.port == port))
        {
            return Err(ApiErr::NotFound(format!(
                "nothing of this run listens on port {port}"
            )));
        }
        let req = HubRequest::StopPort {
            block_id: id.owner(),
            port,
        };
        match self.dispatch.request(run.node_id, req).await {
            Ok(_) => Ok(run),
            Err(e) if e.code == codes::NOT_FOUND => Err(ApiErr::NotFound(
                "nothing listens on that port any more".into(),
            )),
            Err(e) => Err(rpc_error(e, "the node could not stop it")),
        }
    }

    /// `POST /apps/runs/{id}/desktop/take`: take a GUI run's Sway screen over for interactive
    /// mouse & keyboard testing or give it back, optionally focusing a window.
    pub async fn take_app_desktop(
        &self,
        id: RunId,
        taken: bool,
        focus: Option<i64>,
    ) -> ApiResult<turnout_protocol::desktop::DesktopState> {
        let run = self
            .state
            .apps
            .get(id)
            .ok_or_else(|| ApiErr::NotFound(format!("run {id}")))?;
        if run.desktop.is_none() {
            return Err(ApiErr::NotFound("this run has no screen".into()));
        }
        let req = HubRequest::DesktopTake {
            block_id: id.owner(),
            taken,
            focus,
        };
        match self.dispatch.request(run.node_id, req).await {
            Ok(DaemonResponse::Desktop(desktop)) => {
                if let Some(updated) =
                    self.state
                        .apps
                        .set_desktop(run.node_id, id.owner(), Some(desktop.clone()))
                {
                    self.state
                        .emit_for_project(
                            updated.project_id,
                            ServerEvent::AppChanged { run: updated },
                        )
                        .await;
                }
                Ok(desktop)
            }
            Ok(_) => Err(ApiErr::Internal(anyhow::anyhow!(
                "unexpected answer to DesktopTake"
            ))),
            Err(e) if e.code == codes::NOT_FOUND => {
                Err(ApiErr::NotFound("this run has no screen".into()))
            }
            Err(e) => Err(rpc_error(e, "the node could not update the screen")),
        }
    }

    /// What a node says about its runs ([`DaemonEvent::App`], `AppOutput`, `AppGone`). Only for
    /// branches it has.
    pub(super) async fn app_event(&self, node: NodeId, ev: DaemonEvent) -> ApiResult<()> {
        match ev {
            DaemonEvent::App(run) => self.app_reported(node, run).await,
            DaemonEvent::AppOutput {
                run_id,
                offset,
                text,
            } => {
                if self
                    .state
                    .apps
                    .output(node, run_id, offset, &text)
                    .is_some()
                    && let Some(run) = self.state.apps.get(run_id)
                {
                    self.state.emit_project_sync(
                        run.project_id,
                        ServerEvent::AppOutput {
                            run_id,
                            offset,
                            text,
                        },
                    );
                }
                Ok(())
            }
            DaemonEvent::AppGone { run_id } => {
                if let Some(r) = self.state.apps.remove(node, run_id) {
                    self.state
                        .emit_for_project(
                            r.project_id,
                            ServerEvent::AppRemoved {
                                project_id: r.project_id,
                                run_id,
                            },
                        )
                        .await;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    pub(crate) async fn app_reported(&self, node: NodeId, run: AppRun) -> ApiResult<()> {
        self.app_put(node, run, false).await
    }

    /// `first`: the node's answer to `StartApp`, which never replaces a later report.
    async fn app_put(&self, node: NodeId, run: AppRun, first: bool) -> ApiResult<()> {
        if self.state.apps.get(run.id).is_none() {
            // A node may only start something on a branch it has.
            let holder = db::leases::holder(&self.state.db, run.project_id, &run.branch).await?;
            if holder != Some(node) {
                tracing::warn!(%node, branch = %run.branch, "a run on a branch the node doesn't have was ignored");
                return Ok(());
            }
        }
        let changed = if first {
            self.state.apps.add(node, run)
        } else {
            self.state.apps.upsert(node, run)
        };
        for r in changed.replaced {
            self.state
                .emit_for_project(
                    r.project_id,
                    ServerEvent::AppRemoved {
                        project_id: r.project_id,
                        run_id: r.id,
                    },
                )
                .await;
        }
        if let Some(run) = changed.run {
            let pid = run.project_id;
            self.state
                .emit_for_project(pid, ServerEvent::AppChanged { run })
                .await;
        }
        Ok(())
    }

    /// A node went away: what it ran is no longer known.
    pub(super) fn apps_forget_node(&self, node: NodeId) {
        for r in self.state.apps.forget_node(node) {
            self.state.emit_project_sync(
                r.project_id,
                ServerEvent::AppRemoved {
                    project_id: r.project_id,
                    run_id: r.id,
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use turnout_protocol::model::{NodeCapabilities, RunnerCapabilities};

    fn node(name: &str, status: NodeStatus, tier: IsolationTier, runner: bool) -> Node {
        Node {
            id: NodeId::new(),
            parent_node_id: None,
            name: name.into(),
            endpoint_id: None,
            isolation_tier: tier,
            capabilities: NodeCapabilities {
                build: None,
                runner: runner.then(RunnerCapabilities::default),
                built_in: vec![],
            },
            sandbox_backend: None,
            provider_instance: None,
            project_id: None,
            status,
            last_seen_at: 0,
        }
    }

    fn up(name: &str) -> Node {
        node(name, NodeStatus::Online, IsolationTier::Host, true)
    }

    fn facts<'a>(nodes: &'a [Node], holder: Option<&'a Node>) -> Facts<'a> {
        Facts {
            branch: "main",
            holder,
            nodes,
            wanted: None,
            remembered: None,
            by_name: None,
            move_branch: false,
            busy: None,
        }
    }

    #[test]
    fn a_branch_that_is_somewhere_runs_there() {
        let (a, b) = (up("a"), up("b"));
        let nodes = [a.clone(), b.clone()];
        let mut f = facts(&nodes, Some(&b));
        f.remembered = Some(a.id);
        assert_eq!(place(&f).unwrap(), Placement::Stay(b.id));
        f.wanted = Some(b.id);
        assert_eq!(place(&f).unwrap(), Placement::Stay(b.id));
    }

    #[test]
    fn a_branch_that_is_nowhere_goes_where_it_is_told_then_where_it_was() {
        let (a, b, c) = (up("a"), up("b"), up("c"));
        let nodes = [a.clone(), b.clone(), c.clone()];
        let mut f = facts(&nodes, None);
        assert_eq!(place(&f).unwrap(), Placement::Fresh(a.id), "any, by name");
        f.by_name = Some(c.id);
        assert_eq!(
            place(&f).unwrap(),
            Placement::Fresh(c.id),
            "the command's node"
        );
        f.remembered = Some(b.id);
        assert_eq!(
            place(&f).unwrap(),
            Placement::Fresh(b.id),
            "what was chosen before"
        );
        f.wanted = Some(a.id);
        assert_eq!(
            place(&f).unwrap(),
            Placement::Fresh(a.id),
            "what is asked for now"
        );
        // One that is down is skipped, unless it is the one asked for.
        let down = node("down", NodeStatus::Offline, IsolationTier::Host, true);
        let nodes = [down.clone(), b.clone()];
        let mut f = facts(&nodes, None);
        f.remembered = Some(down.id);
        assert_eq!(place(&f).unwrap(), Placement::Fresh(b.id));
        f.wanted = Some(down.id);
        assert!(matches!(place(&f), Err(ApiErr::NodeOffline(_))));
    }

    #[test]
    fn nobody_is_placed_in_a_sandbox_unasked_or_where_nothing_runs() {
        let sand = node("sand", NodeStatus::Online, IsolationTier::Sandboxed, true);
        let route = node("route", NodeStatus::Online, IsolationTier::Host, false);
        let nodes = [sand.clone(), route.clone()];
        let mut f = facts(&nodes, None);
        assert!(matches!(place(&f), Err(ApiErr::NodeOffline(_))));
        f.wanted = Some(route.id);
        assert!(matches!(place(&f), Err(ApiErr::Conflict(_))));
        // Asked for, a sandbox is a candidate (the caller checks that it works on the project).
        f.wanted = Some(sand.id);
        assert_eq!(place(&f).unwrap(), Placement::Fresh(sand.id));
    }

    #[test]
    fn another_node_means_moving_the_branch_when_nothing_uses_it_and_the_user_agrees() {
        let (a, b) = (up("a"), up("b"));
        let nodes = [a.clone(), b.clone()];
        let mut f = facts(&nodes, Some(&a));
        f.wanted = Some(b.id);
        assert!(matches!(place(&f), Err(ApiErr::Elsewhere(_))));
        f.move_branch = true;
        assert_eq!(
            place(&f).unwrap(),
            Placement::Move {
                from: a.id,
                to: b.id
            }
        );
        f.busy = Some("\"fix it\" is working on main".into());
        let Err(ApiErr::Conflict(why)) = place(&f) else {
            panic!("a chat works there");
        };
        assert!(why.contains("fix it"), "{why}");
    }

    #[test]
    fn a_holder_that_is_down_is_not_run_on_but_can_be_left() {
        let a = node("a", NodeStatus::Offline, IsolationTier::Host, true);
        let b = up("b");
        let nodes = [a.clone(), b.clone()];
        let mut f = facts(&nodes, Some(&a));
        let Err(ApiErr::NodeOffline(why)) = place(&f) else {
            panic!("a is down");
        };
        assert!(why.contains("offline") && why.contains("a"), "{why}");
        f.wanted = Some(b.id);
        f.move_branch = true;
        assert_eq!(
            place(&f).unwrap(),
            Placement::Move {
                from: a.id,
                to: b.id
            }
        );
    }

    #[test]
    fn a_draining_node_keeps_what_it_has_but_gets_nothing_new() {
        let d = node("d", NodeStatus::Draining, IsolationTier::Host, true);
        let b = up("b");
        let nodes = [d.clone(), b.clone()];
        let mut f = facts(&nodes, Some(&d));
        assert_eq!(place(&f).unwrap(), Placement::Stay(d.id));
        let mut g = facts(&nodes, Some(&b));
        g.wanted = Some(d.id);
        g.move_branch = true;
        assert!(matches!(place(&g), Err(ApiErr::Conflict(_))));
        f.holder = None;
        assert_eq!(
            place(&f).unwrap(),
            Placement::Fresh(b.id),
            "d is not picked"
        );
    }
}
