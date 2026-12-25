//! Terminals: shells on a branch's folder on a node (`protocol/src/terminals.rs`).
//!
//! A terminal opens where the branch is, like a command of the Application page does
//! ([`Scheduler::claim_branch`]): the node that has it, else the one asked for, else any computer
//! that is up; another node than the one that has it is a move, with the user's yes
//! (`branch_elsewhere`) and only while nothing works there. Opening one takes nothing from a chat
//! and keeps nobody out: terminals are not in [`Scheduler::in_the_way`], and a branch that leaves
//! its node takes its terminals with it.
//!
//! Sandboxes are not trusted: a terminal opens on one only for a project it has chats in (the
//! same rule as applications), a node's report is believed only for a branch it holds, and the
//! PTY socket goes only to the node that reported the terminal and holds its branch now.

use super::{
    Scheduler,
    apps::{Wanted, rpc_error},
    ops::validate_branch,
};
use crate::{
    db,
    error::{ApiErr, ApiResult},
};
use turnout_protocol::{
    events::ServerEvent,
    ids::{NodeId, ProjectId, TerminalId},
    rpc::{DaemonEvent, DaemonResponse, HubRequest, rpc_error_codes as codes},
    terminals::{BranchTerminals, OpenTerminalRequest, OpenTerminalSpec, Terminal},
};

impl Scheduler {
    /// `GET /projects/{id}/terminals?branch=`.
    pub async fn branch_terminals(&self, p: ProjectId, branch: &str) -> ApiResult<BranchTerminals> {
        let db = &self.state.db;
        let project = db::projects::get(db, p)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("project {p}")))?;
        validate_branch(branch)?;
        Ok(BranchTerminals {
            branch: branch.to_owned(),
            node_id: db::leases::holder(db, p, branch).await?,
            busy: self.in_the_way(&project, branch).await?,
            terminals: self.state.terminals.of_branch(p, branch),
        })
    }

    /// `POST /projects/{id}/terminals`.
    pub async fn open_terminal(
        &self,
        p: ProjectId,
        req: OpenTerminalRequest,
    ) -> ApiResult<Terminal> {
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
        let owner = self
            .state
            .project_owner(p)
            .await
            .ok_or_else(|| ApiErr::NotFound(format!("project {p}")))?;
        let nodes = db::nodes::list_for_user(db, owner).await?;
        let claimed = self
            .claim_branch(
                &project,
                &branch,
                &nodes,
                Wanted {
                    node: req.node_id,
                    by_name: None,
                    move_branch: req.move_branch,
                },
            )
            .await?;
        let node = claimed.node;
        let spec = OpenTerminalSpec {
            project,
            branch,
            lease_epoch: claimed.lease_epoch,
            restore_snapshot: claimed.restore.clone(),
        };
        let t = match self
            .dispatch
            .request(node, HubRequest::OpenTerminal(Box::new(spec)))
            .await
        {
            Ok(DaemonResponse::Terminal(t)) => t,
            Ok(_) => {
                return Err(ApiErr::Internal(anyhow::anyhow!(
                    "unexpected answer to OpenTerminal"
                )));
            }
            Err(e) => return Err(rpc_error(e, "the node could not open a terminal")),
        };
        self.terminal_put(node, t.clone()).await?;
        Ok(self.state.terminals.get(t.id).unwrap_or(t))
    }

    /// `DELETE /terminals/{id}`.
    pub async fn close_terminal(&self, id: TerminalId) -> ApiResult<()> {
        let t = self
            .state
            .terminals
            .get(id)
            .ok_or_else(|| ApiErr::NotFound(format!("terminal {id}")))?;
        let req = HubRequest::CloseTerminal { terminal_id: id };
        match self.dispatch.request(t.node_id, req).await {
            // Not there any more: neither here.
            Ok(_) => {}
            Err(e) if e.code == codes::NOT_FOUND => {}
            Err(e) => return Err(rpc_error(e, "the node could not close it")),
        }
        if let Some(t) = self.state.terminals.drop_terminal(id) {
            self.state
                .emit_for_project(
                    t.project_id,
                    ServerEvent::TerminalRemoved {
                        project_id: t.project_id,
                        terminal_id: id,
                    },
                )
                .await;
        }
        Ok(())
    }

    /// `POST /terminals/{id}/ports/{port}/stop`.
    pub async fn stop_terminal_port(&self, id: TerminalId, port: u16) -> ApiResult<Terminal> {
        let t = self
            .state
            .terminals
            .get(id)
            .ok_or_else(|| ApiErr::NotFound(format!("terminal {id}")))?;
        if !t
            .ports
            .as_ref()
            .is_some_and(|p| p.open.iter().any(|o| o.port == port))
        {
            return Err(ApiErr::NotFound(format!(
                "nothing in this terminal listens on port {port}"
            )));
        }
        let req = HubRequest::StopPort {
            block_id: id.owner(),
            port,
        };
        match self.dispatch.request(t.node_id, req).await {
            Ok(_) => Ok(t),
            Err(e) if e.code == codes::NOT_FOUND => Err(ApiErr::NotFound(
                "nothing listens on that port any more".into(),
            )),
            Err(e) => Err(rpc_error(e, "the node could not stop it")),
        }
    }

    /// What a node says about its terminals.
    pub(super) async fn terminal_event(&self, node: NodeId, ev: DaemonEvent) -> ApiResult<()> {
        match ev {
            DaemonEvent::Terminal(t) => self.terminal_put(node, t).await,
            DaemonEvent::TerminalGone { terminal_id } => {
                if let Some(t) = self.state.terminals.remove(node, terminal_id) {
                    self.state
                        .emit_for_project(
                            t.project_id,
                            ServerEvent::TerminalRemoved {
                                project_id: t.project_id,
                                terminal_id,
                            },
                        )
                        .await;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    async fn terminal_put(&self, node: NodeId, t: Terminal) -> ApiResult<()> {
        if self.state.terminals.get(t.id).is_none() {
            // A node may only have a terminal on a branch it has.
            let holder = db::leases::holder(&self.state.db, t.project_id, &t.branch).await?;
            if holder != Some(node) {
                tracing::warn!(%node, branch = %t.branch, "a terminal on a branch the node doesn't have was ignored");
                return Ok(());
            }
        }
        if let Some(terminal) = self.state.terminals.upsert(node, t) {
            let pid = terminal.project_id;
            self.state
                .emit_for_project(pid, ServerEvent::TerminalChanged { terminal })
                .await;
        }
        Ok(())
    }

    /// A node went away: its terminals are no longer known.
    pub(super) fn terminals_forget_node(&self, node: NodeId) {
        for t in self.state.terminals.forget_node(node) {
            self.state.emit_project_sync(
                t.project_id,
                ServerEvent::TerminalRemoved {
                    project_id: t.project_id,
                    terminal_id: t.id,
                },
            );
        }
    }
}
