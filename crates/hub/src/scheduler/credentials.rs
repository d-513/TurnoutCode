//! Handing credentials to chats (docs/Credentials.md): what a chat starts with, what its agent
//! may ask for, the user's answer, *Remove everywhere*. Nothing reaches a chat unless it is
//! allowed where the chat is (computer or sandbox) and for its project, and *auto* or answered.
//! A node only ever gets credentials for chats that are on it.

use super::{Scheduler, rpc_err};
use crate::{
    credentials::{self as store, allowed},
    crypto, db,
    db::credentials::CredentialRow,
    error::{ApiErr, ApiResult},
};
use turnout_protocol::{
    credentials::{ChatSetup, Delivered, Offer, OfferState, RequestOutcome, agents_of},
    ids::{BlockId, CredentialId, GrantId, NodeId},
    model::{
        Block, BlockStatus, CredentialPolicy, GrantState, HarnessKind, IsolationTier,
        SessionEventType, SessionPayload,
    },
    now_ms,
    rpc::{HubRequest, RpcError, rpc_error_codes as codes},
};

/// What an agent reads: the message, not the kind of error.
pub(super) fn to_rpc(e: ApiErr) -> RpcError {
    match e {
        ApiErr::NotFound(m) => rpc_err(codes::NOT_FOUND, m),
        ApiErr::Conflict(m) | ApiErr::BadRequest(m) => rpc_err(codes::UNSUPPORTED, m),
        e => super::api_to_rpc(e),
    }
}

impl Scheduler {
    /// The chat, which must be on `node`, and whether that node is a sandbox.
    async fn chat_on(&self, node: NodeId, block_id: BlockId) -> ApiResult<(Block, bool)> {
        let b = self.block(block_id).await?;
        if b.target_node_id != Some(node) {
            return Err(ApiErr::NotFound(format!(
                "chat {block_id} is not on this node"
            )));
        }
        let sandbox = db::nodes::get(&self.state.db, node)
            .await?
            .is_none_or(|n| n.isolation_tier == IsolationTier::Sandboxed);
        Ok((b, sandbox))
    }

    /// `DaemonRequest::ChatSetup`: the shared all-agents layer merged with the agent's profile.
    async fn agent_profile(
        &self,
        owner: turnout_protocol::ids::UserId,
        harness: HarnessKind,
    ) -> ApiResult<Option<turnout_protocol::model::HarnessProfileSecret>> {
        let db = &self.state.db;
        let shared =
            match db::harness::get_meta_by_name(db, owner, crate::api::access::SHARED_PROFILE_NAME)
                .await?
            {
                Some(meta) => match db::harness::get_blob(db, meta.id).await? {
                    Some(blob) => Some(
                        crypto::decrypt_profile(&store::key(&self.state)?, meta.id, &blob)
                            .map_err(|e| ApiErr::Internal(anyhow::anyhow!("{e}")))?,
                    ),
                    None => None,
                },
                None => None,
            };
        let specific = match db::harness::binding_for(db, owner, harness).await? {
            Some(id) => match db::harness::get_blob(db, id).await? {
                Some(blob) => Some(
                    crypto::decrypt_profile(&store::key(&self.state)?, id, &blob)
                        .map_err(|e| ApiErr::Internal(anyhow::anyhow!("{e}")))?,
                ),
                None => None,
            },
            None => None,
        };
        Ok(crate::api::access::merge_profiles(shared, specific))
    }

    /// The agent's setup and login for a session without a chat (a commit message) on `node`, in
    /// project `project`. No other credentials.
    pub(super) async fn agent_setup(
        &self,
        node: &turnout_protocol::model::Node,
        project: turnout_protocol::ids::ProjectId,
        harness: HarnessKind,
    ) -> ApiResult<ChatSetup> {
        let Some(owner) = self.state.project_owner(project).await else {
            return Ok(ChatSetup::default());
        };
        let sandbox = node.isolation_tier == IsolationTier::Sandboxed;
        let mut out = ChatSetup {
            profile: self.agent_profile(owner, harness).await?,
            ..Default::default()
        };
        for c in db::credentials::list_for_user(&self.state.db, owner).await? {
            if agents_of(&c.tool).contains(&harness)
                && allowed(&self.state, &c, project, sandbox).await?.is_ok()
            {
                out.logins.push(store::delivered(&self.state, &c).await?);
            }
        }
        Ok(out)
    }

    pub(super) async fn chat_setup(
        &self,
        node: NodeId,
        block_id: BlockId,
        harness: HarnessKind,
    ) -> ApiResult<ChatSetup> {
        let db = &self.state.db;
        let (b, sandbox) = self.chat_on(node, block_id).await?;
        let Some(owner) = self.state.project_owner(b.project_id).await else {
            return Ok(ChatSetup::default());
        };
        if harness != b.harness && b.work.as_ref().map(|w| w.harness) != Some(harness) {
            return Err(ApiErr::Conflict(format!("this chat doesn't use {harness}")));
        }
        let profile = self.agent_profile(owner, harness).await?;
        let grants = db::credentials::grants_of_block(db, block_id).await?;
        let state_of = |c: CredentialId| {
            grants
                .iter()
                .find(|g| g.credential_id == c)
                .map(|g| g.state)
        };
        let (git_name, git_email) = if sandbox {
            match db::users::get(db, owner).await? {
                Some(u) => (u.git_name, u.git_email),
                None => (None, None),
            }
        } else {
            (None, None)
        };
        let mut out = ChatSetup {
            profile,
            git_name,
            git_email,
            ..Default::default()
        };
        for c in db::credentials::list_for_user(db, owner).await? {
            if allowed(&self.state, &c, b.project_id, sandbox)
                .await?
                .is_err()
            {
                continue;
            }
            let agents = agents_of(&c.tool);
            let give = if agents.is_empty() {
                match state_of(c.id) {
                    Some(GrantState::Given) => true,
                    Some(GrantState::Removed | GrantState::Denied) => false,
                    _ => c.policy == CredentialPolicy::Auto,
                }
            } else {
                agents.contains(&harness)
            };
            if !give {
                continue;
            }
            let d = store::delivered(&self.state, &c).await?;
            db::credentials::set_grant(
                db,
                c.id,
                block_id,
                GrantState::Given,
                None,
                Some(node),
                now_ms(),
            )
            .await?;
            if agents.is_empty() {
                out.credentials.push(d);
            } else {
                out.logins.push(d);
            }
        }
        Ok(out)
    }

    /// `DaemonRequest::Credentials`: what the chat's agent could get, names only.
    pub(super) async fn credential_offers(
        &self,
        node: NodeId,
        block_id: BlockId,
    ) -> ApiResult<Vec<Offer>> {
        let db = &self.state.db;
        let (b, sandbox) = self.chat_on(node, block_id).await?;
        let Some(owner) = self.state.project_owner(b.project_id).await else {
            return Ok(Vec::new());
        };
        let grants = db::credentials::grants_of_block(db, block_id).await?;
        let mut out = Vec::new();
        for c in db::credentials::list_for_user(db, owner).await? {
            if !agents_of(&c.tool).is_empty() {
                continue;
            }
            let state = match allowed(&self.state, &c, b.project_id, sandbox).await? {
                Err(why) => OfferState::NotHere(why),
                Ok(()) => match grants
                    .iter()
                    .find(|g| g.credential_id == c.id)
                    .map(|g| g.state)
                {
                    Some(GrantState::Given) => OfferState::Given,
                    Some(GrantState::Asked) => OfferState::Asked,
                    _ if c.policy == CredentialPolicy::Auto => OfferState::Auto,
                    _ => OfferState::Ask,
                },
            };
            out.push(Offer {
                name: c.name,
                tool: c.tool,
                state,
                env: c.env_names,
                files: c.file_paths,
            });
        }
        Ok(out)
    }

    /// `DaemonRequest::RequestCredential`.
    pub(super) async fn request_credential(
        &self,
        node: NodeId,
        block_id: BlockId,
        name: &str,
        reason: &str,
    ) -> ApiResult<RequestOutcome> {
        let db = &self.state.db;
        let (b, sandbox) = self.chat_on(node, block_id).await?;
        let owner = self
            .state
            .project_owner(b.project_id)
            .await
            .ok_or_else(|| ApiErr::NotFound(format!("project {}", b.project_id)))?;
        let name = name.trim();
        let c = match db::credentials::by_name(db, owner, name).await? {
            Some(c) => c,
            None => db::credentials::list_for_user(db, owner)
                .await?
                .into_iter()
                .find(|c| c.name.eq_ignore_ascii_case(name))
                .ok_or_else(|| {
                    ApiErr::NotFound(format!(
                        "There is no credential called \"{name}\". `credentials` lists them."
                    ))
                })?,
        };
        if !agents_of(&c.tool).is_empty() {
            return Err(ApiErr::Conflict(format!(
                "\"{}\" is an agent's login: its agent gets it when it starts.",
                c.name
            )));
        }
        if let Err(why) = allowed(&self.state, &c, b.project_id, sandbox).await? {
            return Err(ApiErr::Conflict(format!(
                "\"{}\" is {why}. Ask the user to allow it in Settings → Credentials.",
                c.name
            )));
        }
        let reason = reason.trim();
        let current = db::credentials::grants_of_block(db, block_id)
            .await?
            .into_iter()
            .find(|g| g.credential_id == c.id);
        if current
            .as_ref()
            .is_some_and(|g| g.state == GrantState::Given)
            || c.policy == CredentialPolicy::Auto
        {
            let reason = (!reason.is_empty()).then_some(reason);
            db::credentials::set_grant(
                db,
                c.id,
                block_id,
                GrantState::Given,
                reason,
                Some(node),
                now_ms(),
            )
            .await?;
            return Ok(RequestOutcome::Given(
                store::delivered(&self.state, &c).await?,
            ));
        }
        // Still waited for: the same request. One nobody waits for any more (an earlier turn
        // ended) gives way to a new one, which replaces its card.
        if let Some(g) = current.filter(|g| g.state == GrantState::Asked)
            && !self.stopped_waiting(block_id, g.id).await?
        {
            return Ok(RequestOutcome::Asked(g.id));
        }
        let id = db::credentials::set_grant(
            db,
            c.id,
            block_id,
            GrantState::Asked,
            Some(reason),
            Some(node),
            now_ms(),
        )
        .await?;
        self.append_event(
            block_id,
            SessionPayload::CredentialReq {
                request_id: id,
                credential_id: c.id,
                name: c.name.clone(),
                tool: c.tool.clone(),
                reason: reason.to_owned(),
            },
        )
        .await?;
        {
            let _g = self.lock.lock().await;
            if self.block(block_id).await?.status == BlockStatus::Running {
                db::blocks::set_status(db, block_id, BlockStatus::NeedsApproval, now_ms()).await?;
            }
        }
        self.emit_block(block_id).await;
        Ok(RequestOutcome::Asked(id))
    }

    /// The user answers a request for a credential (`POST /blocks/{id}/credential-requests/{id}`).
    pub async fn answer_credential(
        &self,
        block_id: BlockId,
        request: GrantId,
        allow: bool,
    ) -> ApiResult<Block> {
        let db = &self.state.db;
        let g = db::credentials::grant(db, request)
            .await?
            .filter(|g| g.block_id == block_id)
            .ok_or_else(|| ApiErr::NotFound(format!("request {request}")))?;
        if g.state != GrantState::Asked {
            return Err(ApiErr::Conflict("this request was answered already".into()));
        }
        let b = self.block(block_id).await?;
        let c = db::credentials::get(db, g.credential_id)
            .await?
            .ok_or_else(|| ApiErr::NotFound("that credential was deleted".into()))?;
        let mut give = Vec::new();
        if allow {
            let sandbox = match b.target_node_id {
                Some(n) => db::nodes::get(db, n)
                    .await?
                    .is_none_or(|n| n.isolation_tier == IsolationTier::Sandboxed),
                None => false,
            };
            if let Err(why) = allowed(&self.state, &c, b.project_id, sandbox).await? {
                return Err(ApiErr::Conflict(format!(
                    "\"{}\" is {why} now. Change that in Settings → Credentials first.",
                    c.name
                )));
            }
            give.push(store::delivered(&self.state, &c).await?);
        }
        let state = if allow {
            GrantState::Given
        } else {
            GrantState::Denied
        };
        db::credentials::set_grant_state(db, request, state, b.target_node_id, now_ms()).await?;
        self.append_event(
            block_id,
            SessionPayload::CredentialRes {
                request_id: request,
                allowed: allow,
            },
        )
        .await?;
        self.after_gate(block_id).await?;
        if let Some(node) = b.target_node_id {
            let update = HubRequest::Credentials {
                block_id,
                give,
                take: Vec::new(),
                answered: Some((request, allow)),
            };
            // Offline: it comes with the chat's next start.
            if let Err(e) = self.dispatch.request(node, update).await {
                tracing::info!(%block_id, error = %e.message, "credential not delivered now");
            }
        }
        self.block(block_id).await
    }

    /// Whether the chat was told that nobody waits for `request` any more.
    async fn stopped_waiting(&self, block: BlockId, request: GrantId) -> ApiResult<bool> {
        let id = format!("turnout-credential-{request}");
        Ok(
            db::events::list_of_type(&self.state.db, block, SessionEventType::ToolCall)
                .await?
                .into_iter()
                .any(|e| matches!(e.payload, SessionPayload::ToolCall { tool_call_id, .. } if tool_call_id == id)),
        )
    }

    /// The agent's turn ended, or it was stopped or moved, before the user answered: nobody waits
    /// for that answer any more, which a note on each open request says (once). The request stays
    /// open; an answer given later goes to the agent with the next message.
    pub(super) async fn stop_waiting_for_credentials(&self, id: BlockId) -> ApiResult<()> {
        let db = &self.state.db;
        let open: Vec<GrantId> = db::credentials::grants_of_block(db, id)
            .await?
            .into_iter()
            .filter(|g| g.state == GrantState::Asked)
            .map(|g| g.id)
            .collect();
        if open.is_empty() {
            return Ok(());
        }
        let noted: Vec<String> = db::events::list_of_type(db, id, SessionEventType::ToolCall)
            .await?
            .into_iter()
            .filter_map(|e| match e.payload {
                SessionPayload::ToolCall { tool_call_id, .. } => Some(tool_call_id),
                _ => None,
            })
            .collect();
        for e in db::events::list_of_type(db, id, SessionEventType::CredentialReq).await? {
            let SessionPayload::CredentialReq {
                request_id, name, ..
            } = e.payload
            else {
                continue;
            };
            let tool_call_id = format!("turnout-credential-{request_id}");
            if !open.contains(&request_id) || noted.contains(&tool_call_id) {
                continue;
            }
            let note = SessionPayload::ToolCall {
                tool_call_id,
                title: format!("The agent stopped waiting for \u{201c}{name}\u{201d}"),
                status: "completed".into(),
                raw: serde_json::json!({
                    "turnout": "credential",
                    "request_id": request_id,
                    "output": "Giving it now hands it to this chat with the next message.",
                }),
            };
            self.append_event(id, note).await?;
        }
        Ok(())
    }

    /// Back to running once nothing waits for the user any more.
    async fn after_gate(&self, block_id: BlockId) -> ApiResult<()> {
        let db = &self.state.db;
        let asked = db::credentials::grants_of_block(db, block_id)
            .await?
            .iter()
            .any(|g| g.state == GrantState::Asked);
        let answered: Vec<String> =
            db::events::list_of_type(db, block_id, SessionEventType::ApprovalRes)
                .await?
                .into_iter()
                .filter_map(|e| match e.payload {
                    SessionPayload::ApprovalRes { request_id, .. } => Some(request_id),
                    _ => None,
                })
                .collect();
        let approval = db::events::list_of_type(db, block_id, SessionEventType::ApprovalReq)
            .await?
            .iter()
            .any(|e| matches!(&e.payload, SessionPayload::ApprovalReq { request_id, .. } if !answered.contains(request_id)));
        if asked || approval {
            return Ok(());
        }
        let _g = self.lock.lock().await;
        if self.block(block_id).await?.status == BlockStatus::NeedsApproval
            && db::leases::get_hold(db, block_id).await?.is_some()
        {
            db::blocks::set_status(db, block_id, BlockStatus::Running, now_ms()).await?;
            drop(_g);
            self.emit_block(block_id).await;
        }
        Ok(())
    }

    /// Take a credential back from every chat (*Remove everywhere*). Open requests are denied.
    pub async fn remove_credential_everywhere(&self, id: CredentialId) -> ApiResult<()> {
        let db = &self.state.db;
        for g in db::credentials::grants_of(db, id).await? {
            if !matches!(g.state, GrantState::Given | GrantState::Asked) {
                continue;
            }
            db::credentials::set_grant_state(db, g.id, GrantState::Removed, None, now_ms()).await?;
            let answered = (g.state == GrantState::Asked).then_some((g.id, false));
            if answered.is_some() {
                self.append_event(
                    g.block_id,
                    SessionPayload::CredentialRes {
                        request_id: g.id,
                        allowed: false,
                    },
                )
                .await?;
                self.after_gate(g.block_id).await?;
            }
            if let Some(node) = g.node_id {
                self.send_update(node, g.block_id, Vec::new(), vec![id], answered)
                    .await;
            }
        }
        Ok(())
    }

    /// After a credential changed: chats that have it get the new values, or lose it if it is no
    /// longer allowed for them. Agents' logins apply from the next start of an agent.
    pub async fn credential_changed(&self, c: &CredentialRow) -> ApiResult<()> {
        if !agents_of(&c.tool).is_empty() {
            return Ok(());
        }
        let db = &self.state.db;
        let new = store::delivered(&self.state, c).await?;
        for g in db::credentials::grants_of(db, c.id).await? {
            let Some(node) = g.node_id.filter(|_| g.state == GrantState::Given) else {
                continue;
            };
            let Some(b) = db::blocks::get(db, g.block_id).await? else {
                continue;
            };
            let sandbox = db::nodes::get(db, node)
                .await?
                .is_none_or(|n| n.isolation_tier == IsolationTier::Sandboxed);
            if allowed(&self.state, c, b.project_id, sandbox)
                .await?
                .is_ok()
            {
                self.send_update(node, g.block_id, vec![new.clone()], Vec::new(), None)
                    .await;
            } else {
                db::credentials::set_grant_state(db, g.id, GrantState::Removed, None, now_ms())
                    .await?;
                self.send_update(node, g.block_id, Vec::new(), vec![c.id], None)
                    .await;
            }
        }
        Ok(())
    }

    async fn send_update(
        &self,
        node: NodeId,
        block_id: BlockId,
        give: Vec<Delivered>,
        take: Vec<CredentialId>,
        answered: Option<(GrantId, bool)>,
    ) {
        let req = HubRequest::Credentials {
            block_id,
            give,
            take: take.clone(),
            answered,
        };
        if let Err(e) = self.dispatch.request(node, req).await {
            tracing::info!(%block_id, %node, error = %e.message, "credential update not delivered");
            // What was taken back must leave the node's folder once it is back.
            for credential_id in take {
                let r = db::credentials::Removal {
                    node_id: node,
                    block_id,
                    credential_id,
                };
                if let Err(e) = db::credentials::queue_removal(&self.state.db, &r, now_ms()).await {
                    tracing::warn!(error = %e, "can't remember a credential to take back");
                }
            }
        }
    }

    /// Take credentials out of chat folders on nodes that were offline when they were taken back
    /// (each tick, for nodes that are connected).
    pub(super) async fn finish_credential_removals(&self) -> ApiResult<()> {
        let db = &self.state.db;
        for r in db::credentials::removals(db).await? {
            let up = db::nodes::get(db, r.node_id).await?.is_some_and(|n| {
                matches!(
                    n.status,
                    turnout_protocol::model::NodeStatus::Online
                        | turnout_protocol::model::NodeStatus::Draining
                )
            });
            if !up {
                continue;
            }
            let req = HubRequest::Credentials {
                block_id: r.block_id,
                give: Vec::new(),
                take: vec![r.credential_id],
                answered: None,
            };
            match self.dispatch.request(r.node_id, req).await {
                Ok(_) => db::credentials::removal_done(db, &r).await?,
                Err(e) => {
                    tracing::info!(node = %r.node_id, error = %e.message, "credential still not taken back")
                }
            }
        }
        Ok(())
    }
}
