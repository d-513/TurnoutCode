//! Slash commands ([`turnout_protocol::commands`]): what an agent offers, kept per node, and
//! Turnout's `/clear`.
//!
//! `/clear` records a [`SessionPayload::Cleared`] marker. The conversation stays as it is for the
//! user; for agents it starts after the marker: [`after_clear`] is what `CatchUp` reads, so a
//! session that was given anything before it is told to start over ([`HubResponse::CatchUp`]
//! `reset`) and the new one is told only what came after. The marker sits in the turn of the last
//! message that was given (like a hand-off), so the next message comes behind it.
//!
//! [`HubResponse::CatchUp`]: turnout_protocol::rpc::HubResponse::CatchUp

use std::collections::HashSet;
use turnout_protocol::{
    commands::{AgentCommand, AgentCommands},
    events::ServerEvent,
    ids::{BlockId, NodeId, SessionEventId, UserId},
    model::{BlockStatus, HarnessKind, SessionEvent, SessionPayload},
    models::{AgentModel, AgentModels},
    now_ms,
};

use super::Scheduler;
use crate::{
    db,
    error::{ApiErr, ApiResult},
};

/// The ids up to and including the last `/clear` of a conversation (in its order), and what comes
/// after it: all of it if the chat was never cleared.
pub(super) fn after_clear(events: &[SessionEvent]) -> (HashSet<SessionEventId>, &[SessionEvent]) {
    let at = events
        .iter()
        .rposition(|e| matches!(e.payload, SessionPayload::Cleared {}));
    match at {
        Some(i) => (
            events[..=i].iter().map(|e| e.id).collect(),
            &events[i + 1..],
        ),
        None => (HashSet::new(), events),
    }
}

impl Scheduler {
    /// `POST /blocks/{id}/clear`. Only a chat that is at rest: an agent in the middle of a turn
    /// would go on in the session that is being forgotten.
    pub async fn clear(&self, id: BlockId) -> ApiResult<SessionEvent> {
        let _g = self.lock.lock().await;
        let b = self.block(id).await?;
        let at_rest = matches!(
            b.status,
            BlockStatus::Planned
                | BlockStatus::Completed
                | BlockStatus::Failed
                | BlockStatus::Stopped
        );
        if b.work.is_some() || !at_rest || !self.undelivered(id).await?.is_empty() {
            return Err(ApiErr::Conflict(
                "The agent is working or has a message waiting. Stop it first, then clear.".into(),
            ));
        }
        self.append_event(id, SessionPayload::Cleared {}).await
    }

    /// `GET /agent-commands`: what `harness` offers on `node`, else on the node of the chat
    /// `block`, else where it was last reported on one of `owner`'s nodes.
    pub async fn agent_commands_for(
        &self,
        owner: UserId,
        harness: HarnessKind,
        node: Option<NodeId>,
        block: Option<BlockId>,
    ) -> ApiResult<AgentCommands> {
        let db = &self.state.db;
        let node = match (node, block) {
            (Some(n), _) => Some(n),
            (None, Some(id)) => {
                let b = self.block(id).await?;
                match db::leases::get_hold(db, id).await? {
                    Some(h) => Some(h.node_id),
                    None => db::leases::holder(db, b.project_id, &b.branch)
                        .await?
                        .or(b.target_node_id),
                }
            }
            (None, None) => None,
        };
        if let Some(n) = node
            && let Some(c) = db::commands::get(db, n, harness).await?
        {
            return Ok(c);
        }
        Ok(db::commands::latest_for_user(db, owner, harness)
            .await?
            .unwrap_or(AgentCommands {
                harness,
                node_id: None,
                commands: Vec::new(),
                updated_at: 0,
            }))
    }

    /// `DaemonEvent::Commands`: whatever a node says about its own agents.
    pub(super) async fn commands_reported(
        &self,
        node: NodeId,
        harness: HarnessKind,
        commands: Vec<AgentCommand>,
    ) -> ApiResult<()> {
        let mut c = self.state.db.acquire().await?;
        if db::commands::set(&mut c, node, harness, &commands, now_ms()).await? {
            self.state
                .emit_for_node(
                    node,
                    ServerEvent::AgentCommandsChanged {
                        node_id: node,
                        harness,
                    },
                )
                .await;
        }
        Ok(())
    }

    /// `GET /agent-models`: what `harness` offers on `node`, else where it was last reported on
    /// one of `owner`'s nodes.
    pub async fn agent_models_for(
        &self,
        owner: UserId,
        harness: HarnessKind,
        node: Option<NodeId>,
    ) -> ApiResult<AgentModels> {
        let db = &self.state.db;
        if let Some(n) = node
            && let Some(m) = db::models::get(db, n, harness).await?
        {
            return Ok(m);
        }
        Ok(db::models::latest_for_user(db, owner, harness)
            .await?
            .unwrap_or(AgentModels {
                harness,
                node_id: None,
                models: Vec::new(),
                updated_at: 0,
            }))
    }

    /// `DaemonEvent::Models`: whatever a node says its own agents offer.
    pub(super) async fn models_reported(
        &self,
        node: NodeId,
        harness: HarnessKind,
        models: Vec<AgentModel>,
    ) -> ApiResult<()> {
        let mut c = self.state.db.acquire().await?;
        db::models::set(&mut c, node, harness, &models, now_ms()).await?;
        Ok(())
    }
}
