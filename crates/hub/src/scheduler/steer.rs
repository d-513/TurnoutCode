//! Send now: steering a waiting message into the turn that is running.
//!
//! A message written while an agent works waits at the Hub until the turn ends (see
//! `conversation.rs`), so it can still be changed or taken back. Send now is the user's explicit
//! way to give up that and have the agent take it at its next tool boundary
//! (`_session/steering`, [`HubRequest::Steer`]).
//!
//! What steering changes in the bookkeeping: the message counts as given (`delivered_seq`, so the
//! turn end doesn't send it again), and the agent is at work on it from now on ([`Work::turn`]).
//! Everything the agent says after that belongs to it (`db::events::given`), which puts the
//! message right where the agent was when it took it (`model::in_order`). A message that waits
//! behind older waiting ones takes those along, in order: the agent must not see them swapped.

use anyhow::Result;
use turnout_protocol::{
    api::SteerResponse,
    ids::{BlockId, SessionEventId},
    model::SessionPayload,
    rpc::HubRequest,
};

use super::Scheduler;
use crate::{
    db,
    error::{ApiErr, ApiResult},
    history,
};

/// What became of Send now.
#[derive(Debug, PartialEq)]
pub enum Steered {
    /// The agent has the message in its running turn.
    Delivered,
    /// It goes on waiting for the turn to end; why.
    Waits(String),
}

impl Steered {
    fn waits(why: &str) -> ApiResult<Self> {
        Ok(Self::Waits(why.to_owned()))
    }
}

impl Scheduler {
    /// Tries to deliver the waiting message `event` into the running turn of `block`.
    /// `true` = delivered (and marked delivered, so it is not sent again at turn end);
    /// `false` = it stays waiting.
    pub async fn try_steer(&self, block: BlockId, event: SessionEventId) -> Result<bool> {
        Ok(self.steer(block, event, true).await? == Steered::Delivered)
    }

    /// `POST /blocks/{id}/messages/{event}/steer`.
    pub async fn steer_now(
        &self,
        block: BlockId,
        event: SessionEventId,
    ) -> ApiResult<SteerResponse> {
        Ok(match self.steer(block, event, false).await? {
            Steered::Delivered => SteerResponse {
                delivered: true,
                reason: None,
            },
            Steered::Waits(why) => SteerResponse {
                delivered: false,
                reason: Some(why),
            },
        })
    }

    pub(super) async fn steer(
        &self,
        id: BlockId,
        event: SessionEventId,
        allow_agent: bool,
    ) -> ApiResult<Steered> {
        let db = &self.state.db;
        // Held until the node has answered: whatever the agent reports meanwhile (its turn
        // ending, say) is handled after the message is marked as given, not before.
        let _g = self.lock.lock().await;
        let b = self.block(id).await?;
        let ev = db::events::get(db, id, event)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("message {event}")))?;
        let allowed = match ev.payload {
            SessionPayload::UserPrompt { .. } => true,
            SessionPayload::AgentMessage { to, .. } if allow_agent && to == id => true,
            _ => false,
        };
        if !allowed {
            return Err(ApiErr::BadRequest(
                "only your own messages can be sent".into(),
            ));
        }
        let delivered = db::blocks::delivered(db, id).await?;
        if ev.seq <= delivered {
            return Steered::waits("The agent has this message already.");
        }
        let (Some(work), Some(hold)) = (b.work.clone(), db::leases::get_hold(db, id).await?) else {
            return Steered::waits("The agent is not at work: it gets the message when it starts.");
        };
        if self.rewinding.lock().unwrap().contains(&id) || self.moving.lock().unwrap().contains(&id)
        {
            return Steered::waits("The chat is just being moved or going back.");
        }
        if work.harness != b.harness {
            return Steered::waits(
                "You picked another agent for the next message. It gets it when this turn ends.",
            );
        }
        match work.can_steer {
            Some(true) => {}
            Some(false) => {
                return Steered::waits(
                    "This agent can't take a message while it works. It gets it when the turn ends.",
                );
            }
            None => return Steered::waits("The agent has not said yet if it takes messages now."),
        }
        // Older messages that wait too go first.
        let waiting: Vec<_> = db::events::prompts_after(db, id, delivered)
            .await?
            .into_iter()
            .take_while(|e| e.seq <= ev.seq)
            .collect();
        let messages = self.told(id, waiting).await?;
        let req = HubRequest::Steer {
            block_id: id,
            messages: messages.clone(),
        };
        if let Err(e) = self.dispatch.request(hold.node_id, req).await {
            tracing::info!(block_id = %id, code = %e.code, "send now: {}", e.message);
            return Ok(Steered::Waits(e.message));
        }
        db::blocks::set_delivered(db, id, ev.seq).await?;
        let work = turnout_protocol::model::Work {
            turn: event,
            ..work
        };
        db::blocks::set_work(db, id, Some(&work)).await?;
        history::remember_messages(&self.state, &b, &messages).await?;
        self.emit_block(id).await;
        Ok(Steered::Delivered)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::HubConfig, git::RepoStore, scheduler::Dispatch, state::AppState,
        transport::NodeRegistry,
    };
    use async_trait::async_trait;
    use std::sync::{Arc, Mutex};
    use turnout_protocol::{
        ids::{NodeId, ProjectId},
        model::{
            AgentMessageKind, Block, BlockStatus, HarnessKind, IsolationTier, Node,
            NodeCapabilities, NodeStatus, PermissionMode, Project, TitleSource, Work,
        },
        now_ms,
        rpc::{DaemonResponse, RpcResult},
    };

    #[derive(Default)]
    struct RecordingDispatch {
        steers: Mutex<Vec<HubRequest>>,
    }

    #[async_trait]
    impl Dispatch for RecordingDispatch {
        async fn request(&self, _node_id: NodeId, req: HubRequest) -> RpcResult<DaemonResponse> {
            if matches!(req, HubRequest::Steer { .. }) {
                self.steers.lock().unwrap().push(req);
            }
            Ok(DaemonResponse::Ack)
        }
    }

    async fn setup() -> (
        tempfile::TempDir,
        Arc<Scheduler>,
        Arc<RecordingDispatch>,
        BlockId,
        BlockId,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let config = HubConfig::for_test(dir.path().to_path_buf());
        let db = db::test_pool().await;
        let admin = crate::auth::ensure_bootstrap_admin(&db, &config)
            .await
            .unwrap()
            .unwrap();
        let (events, _) = tokio::sync::broadcast::channel(64);
        let state = AppState::new(
            Arc::new(config),
            db.clone(),
            events,
            NodeRegistry::new("test-ep".into()),
            RepoStore::new(dir.path().join("repos")),
            turnout_cas::BlobStore::open(dir.path().join("vault"))
                .await
                .unwrap(),
            crate::dashboards::Dashboards::new(dir.path().join("dashboards")),
        );
        let dispatch = Arc::new(RecordingDispatch::default());
        let sched = Arc::new(Scheduler::with_dispatch(state, dispatch.clone()));

        let now = now_ms();
        let project = Project {
            id: ProjectId::new(),
            name: "demo".into(),
            bare_repo_path: "/tmp/demo.git".into(),
            origin_url: None,
            forge: None,
            repo: None,
            default_branch: "main".into(),
            default_use_browser: true,
            default_desktop_mode: turnout_protocol::desktop::DesktopMode::Off,
            created_at: now,
        };
        db::projects::insert(&db, admin, &project).await.unwrap();

        let node = Node {
            id: NodeId::new(),
            parent_node_id: None,
            name: "laptop".into(),
            endpoint_id: Some("node-ep".into()),
            isolation_tier: IsolationTier::Sandboxed,
            capabilities: NodeCapabilities::default(),
            sandbox_backend: None,
            provider_instance: None,
            project_id: None,
            status: NodeStatus::Online,
            last_seen_at: now,
        };
        db::nodes::upsert(&db, Some(admin), &node).await.unwrap();

        let make_block = |title: &str| Block {
            id: BlockId::new(),
            project_id: project.id,
            title: title.into(),
            branch: "main".into(),
            parent_branch: None,
            harness: HarnessKind::Codex,
            permission_mode: PermissionMode::Auto,
            model: None,
            effort: turnout_protocol::model::Effort::DEFAULT,
            status: BlockStatus::Running,
            target_node_id: Some(node.id),
            use_browser: true,
            desktop_mode: turnout_protocol::desktop::DesktopMode::Off,
            files_changed: 0,
            lines_added: 0,
            lines_deleted: 0,
            created_at: now,
            updated_at: now,
            pinned_at: None,
            work: None,
            reconciling: false,
            task: None,
            reviewer: false,
            started_by: None,
            family_paused: false,
            plan: None,
        };
        let parent = make_block("parent");
        let child = make_block("child");
        db::blocks::insert(&db, &parent, TitleSource::User)
            .await
            .unwrap();
        db::blocks::insert(&db, &child, TitleSource::User)
            .await
            .unwrap();

        // Give `child` an active turn that supports steering and a lease hold.
        let initial_turn = SessionEventId::new();
        let ev0 = db::events::append(
            &db,
            initial_turn,
            child.id,
            &SessionPayload::UserPrompt {
                text: "initial".into(),
                attachments: vec![],
                step: None,
            },
            now,
            Some(initial_turn),
        )
        .await
        .unwrap()
        .unwrap();
        db::blocks::set_delivered(&db, child.id, ev0.seq)
            .await
            .unwrap();
        let work = Work {
            turn: initial_turn,
            harness: HarnessKind::Codex,
            since: now,
            can_steer: Some(true),
        };
        db::blocks::set_work(&db, child.id, Some(&work))
            .await
            .unwrap();
        db::leases::insert_hold(
            &db,
            &db::leases::LeaseHold {
                block_id: child.id,
                project_id: project.id,
                branch: "main".into(),
                node_id: node.id,
                lease_epoch: 1,
                acquired_at: now,
            },
        )
        .await
        .unwrap();

        (dir, sched, dispatch, parent.id, child.id)
    }

    #[tokio::test]
    async fn try_steer_delivers_agent_message_while_steer_now_rejects_it() {
        let (_dir, sched, dispatch, parent_id, child_id) = setup().await;
        let db = &sched.state.db;
        let msg_id = SessionEventId::new();
        let payload = SessionPayload::AgentMessage {
            from: parent_id,
            to: child_id,
            from_title: "parent".into(),
            to_title: "child".into(),
            text: "please check the failing test".into(),
            kind: AgentMessageKind::Message,
            steered: false,
        };
        let ev = db::events::append(db, msg_id, child_id, &payload, now_ms(), Some(msg_id))
            .await
            .unwrap()
            .unwrap();

        // HTTP `steer_now` must still reject AgentMessage.
        let err = sched.steer_now(child_id, ev.id).await.unwrap_err();
        assert!(
            matches!(err, ApiErr::BadRequest(_)),
            "expected BadRequest, got {err:?}"
        );

        // Internal `try_steer` delivers the AgentMessage mid-turn.
        assert!(sched.try_steer(child_id, ev.id).await.unwrap());
        assert_eq!(db::blocks::delivered(db, child_id).await.unwrap(), ev.seq);
        let b = db::blocks::get(db, child_id).await.unwrap().unwrap();
        assert_eq!(b.work.unwrap().turn, ev.id);

        let steers = dispatch.steers.lock().unwrap();
        assert_eq!(steers.len(), 1);
        match &steers[0] {
            HubRequest::Steer { block_id, messages } => {
                assert_eq!(*block_id, child_id);
                assert_eq!(messages.len(), 1);
                assert!(messages[0].text.contains("please check the failing test"));
            }
            other => panic!("unexpected request: {other:?}"),
        }
    }

    #[tokio::test]
    async fn try_steer_rejects_outgoing_agent_message() {
        let (_dir, sched, _dispatch, parent_id, child_id) = setup().await;
        let db = &sched.state.db;
        let msg_id = SessionEventId::new();
        // Recorded on `child_id`, but addressed to `parent_id` (outgoing record).
        let payload = SessionPayload::AgentMessage {
            from: child_id,
            to: parent_id,
            from_title: "child".into(),
            to_title: "parent".into(),
            text: "status update".into(),
            kind: AgentMessageKind::Message,
            steered: false,
        };
        let ev = db::events::append(db, msg_id, child_id, &payload, now_ms(), Some(msg_id))
            .await
            .unwrap()
            .unwrap();

        let err = sched.try_steer(child_id, ev.id).await.unwrap_err();
        assert!(err.to_string().contains("only your own messages"), "{err}");
    }
}
