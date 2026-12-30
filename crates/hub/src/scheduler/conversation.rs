//! What goes into a chat and what its agents get to know of it: the user's messages on their way
//! to an agent, picking another agent, catching up, going back, pins.
//!
//! * Messages go to the agent with `StartBlock`. `blocks.delivered_seq` is the last one that did.
//!   One that is written while an agent works waits here until that turn ends, so it can still be
//!   changed, taken back, or go to another agent. Then the chat is queued again.
//! * Every event says which message it belongs to (`SessionEvent::turn`), and that makes the order
//!   of the conversation ([`in_order`]): the rest of an answer comes before a message that was
//!   written meanwhile. `seq` is only the order of arrival.
//! * Picking another agent only changes `blocks.harness`. When that one is started for the first
//!   time it becomes `blocks.agent`, which is recorded (`Handoff`).
//! * No agent is handed a context. Before a message goes to an agent, its node says what that
//!   agent's session knows ([`DaemonRequest::CatchUp`]) and gets what it missed: nothing, the
//!   turns of another agent, a move, or all of it ([`transcript`]).
//! * Going back removes a message, later ones and what belongs to them, for good. Agents that know
//!   them notice in the same way. One that is at work on an earlier message goes on; what a stopped
//!   one still reports belongs to a message that is gone ([`Turn`]), and is ignored.
//!
//! [`DaemonRequest::CatchUp`]: turnout_protocol::rpc::DaemonRequest::CatchUp
//! [`Turn`]: turnout_protocol::rpc::Turn
//! [`in_order`]: turnout_protocol::model::in_order

use super::{Scheduler, moves::Moving, transcript};
use crate::{
    db,
    error::{ApiErr, ApiResult},
};
use std::collections::HashSet;
use turnout_protocol::{
    api::{MoveChat, RewindRequest, UpdateBlockRequest},
    events::ServerEvent,
    ids::{BlockId, NodeId, ProjectId, SessionEventId},
    model::{
        Block, BlockStatus, HarnessKind, NodeStatus, SessionEvent, SessionEventType,
        SessionPayload, StepInput, StepKind,
    },
    now_ms,
    rpc::{HubRequest, HubResponse, UserMessage},
};

pub(super) fn message(e: SessionEvent) -> Option<UserMessage> {
    match e.payload {
        SessionPayload::UserPrompt {
            text, attachments, ..
        } => Some(UserMessage {
            event_id: e.id,
            text,
            said: None,
            attachments,
        }),
        SessionPayload::AgentMessage {
            from,
            to,
            from_title,
            text,
            kind,
            ..
        } if to == e.block_id => Some(UserMessage {
            event_id: e.id,
            text: super::agents::told(from, to, &from_title, kind, &text),
            said: None,
            attachments: Vec::new(),
        }),
        _ => None,
    }
}

/// A message as it is recorded: trimmed, with normalized attachment paths, not empty unless it
/// starts a step (`stepped`), whose brief says what to do.
pub(super) fn said(
    text: String,
    attachments: Vec<String>,
    stepped: bool,
) -> ApiResult<(String, Vec<String>)> {
    let text = text.trim().to_owned();
    let mut paths = Vec::with_capacity(attachments.len());
    for a in attachments {
        let p = turnout_protocol::artifacts::normalize_path(&a)
            .ok_or_else(|| ApiErr::BadRequest(format!("not a path in the artifacts: {a}")))?;
        if !paths.contains(&p) {
            paths.push(p);
        }
    }
    if text.is_empty() && paths.is_empty() && !stepped {
        return Err(ApiErr::BadRequest("prompt must not be empty".into()));
    }
    Ok((text, paths))
}

/// What a message that replaces another says ([`Scheduler::rewind`]).
struct Said {
    text: String,
    attachments: Vec<String>,
    step: Option<StepKind>,
    briefed: Option<super::steps::Briefed>,
}

impl Scheduler {
    /// What goes with a message must be in the project's artifacts.
    pub(super) async fn check_attached(&self, p: ProjectId, paths: &[String]) -> ApiResult<()> {
        let mut normal = Vec::with_capacity(paths.len());
        for a in paths {
            normal.push(
                turnout_protocol::artifacts::normalize_path(a).ok_or_else(|| {
                    ApiErr::BadRequest(format!("not a path in the artifacts: {a}"))
                })?,
            );
        }
        let missing = crate::artifacts::missing(&self.state, p, &normal).await?;
        if !missing.is_empty() {
            return Err(ApiErr::BadRequest(format!(
                "not in the project's artifacts: {}",
                missing.join(", ")
            )));
        }
        Ok(())
    }

    /// A message whose text says everything: a plain one, or one of Turnout's with a step.
    pub async fn prompt(
        &self,
        id: BlockId,
        text: String,
        attachments: Vec<String>,
        step: Option<StepKind>,
    ) -> ApiResult<SessionEvent> {
        self.prompt_step(id, text, attachments, step, None).await
    }

    /// `POST /blocks/{id}/prompt`: record the message, and start the agent unless it is at work.
    /// `step_input`: the user chose the step, whose brief the Hub writes ([`super::steps`]).
    pub async fn prompt_step(
        &self,
        id: BlockId,
        text: String,
        attachments: Vec<String>,
        step: Option<StepKind>,
        step_input: Option<StepInput>,
    ) -> ApiResult<SessionEvent> {
        let stepped = step.is_some() && step_input.is_some();
        let (text, mut attachments) = said(text, attachments, stepped)?;
        let (ev, idle) = {
            let _g = self.lock.lock().await;
            if self.rewinding.lock().unwrap().contains(&id) {
                return Err(ApiErr::Conflict(
                    "this chat is just going back to an earlier message".into(),
                ));
            }
            let b = self.block(id).await?;
            self.usable(b.project_id, &b.branch).await?;
            let briefed = self
                .prepare_step(
                    b.project_id,
                    &b.branch,
                    b.parent_branch.as_deref(),
                    step.zip(step_input),
                    !text.is_empty(),
                    &mut attachments,
                )
                .await?;
            self.check_attached(b.project_id, &attachments).await?;
            let idle = matches!(
                b.status,
                // Also a finished turn waiting for review: the reply continues the chat.
                BlockStatus::Completed
                    | BlockStatus::Failed
                    | BlockStatus::Stopped
                    | BlockStatus::NeedsApproval
            ) && db::leases::get_hold(&self.state.db, id).await?.is_none();
            let ev = self
                .record_prompt(id, text, attachments, step, briefed)
                .await?;
            self.task_message(id, ev.id).await?;
            // Whatever agents started goes on from here.
            self.user_wrote(id).await?;
            (ev, idle)
        };
        self.decline_questions(id).await?;
        if idle {
            self.submit(id).await?;
        }
        Ok(ev)
    }

    /// Messages that no agent has been given yet.
    pub(super) async fn undelivered(&self, id: BlockId) -> ApiResult<Vec<UserMessage>> {
        let db = &self.state.db;
        let after = db::blocks::delivered(db, id).await?;
        let events = db::events::prompts_after(db, id, after).await?;
        self.told(id, events).await
    }

    /// `PATCH /blocks/{id}`.
    pub async fn update(&self, id: BlockId, req: UpdateBlockRequest) -> ApiResult<Block> {
        let before = self.block(id).await?;
        let b = self.edit(id, &req).await?;
        if (
            &b.model,
            b.effort,
            b.permission_mode,
            b.use_browser,
            b.desktop_mode,
        ) != (
            &before.model,
            before.effort,
            before.permission_mode,
            before.use_browser,
            before.desktop_mode,
        ) {
            // Reach whichever node currently holds or runs this chat's session, screen or browser,
            // including idle chats whose screen/browser is still open on the branch holder.
            let target_node = match db::leases::get_hold(&self.state.db, id).await? {
                Some(h) => Some(h.node_id),
                None => self
                    .state
                    .desktops
                    .node_of(id)
                    .or_else(|| self.state.browsers.node_of(id))
                    .or(
                        match db::leases::get(&self.state.db, b.project_id, &b.branch).await? {
                            Some(l) => l.holder_node_id,
                            None => None,
                        },
                    ),
            };
            if let Some(node_id) = target_node {
                let req = HubRequest::ConfigureBlock {
                    block_id: id,
                    harness: b.harness,
                    permission_mode: b.permission_mode,
                    model: b.model.clone(),
                    effort: b.effort,
                    use_browser: b.use_browser,
                    desktop_mode: b.desktop_mode,
                };
                self.best_effort(node_id, req).await;
            }
        }
        if let Some(n) = req.target_node_id.filter(|n| Some(*n) != b.target_node_id) {
            let to = MoveChat {
                node_id: Some(n),
                ..Default::default()
            };
            return self.move_chat(id, to).await;
        }
        self.block(id).await
    }

    async fn edit(&self, id: BlockId, req: &UpdateBlockRequest) -> ApiResult<Block> {
        let db = &self.state.db;
        let _g = self.lock.lock().await;
        let mut b = self.block(id).await?;
        let mut renamed = false;
        let mut touched = false;
        if let Some(t) = &req.title {
            let t = t.trim();
            if t.is_empty() {
                return Err(ApiErr::BadRequest("title must not be empty".into()));
            }
            b.title = t.to_owned();
            renamed = true;
            touched = true;
        }
        if let Some(h) = req.harness
            && h != b.harness
        {
            if let Some(n) = req.target_node_id.or(b.target_node_id)
                && let Some(n) = db::nodes::get(db, n).await?
                && n.status == NodeStatus::Online
                && let Some(r) = &n.capabilities.runner
                && !r.harnesses.is_empty()
                && !r.harnesses.contains(&h)
            {
                return Err(ApiErr::Conflict(format!(
                    "{} is not installed on {}",
                    transcript::label(h),
                    n.name
                )));
            }
            b.harness = h;
            // Models belong to an agent; clear the previous agent's model unless a new one came along.
            if req.model.is_none() {
                b.model = None;
            }
            // Clamp effort to the new agent's nearest step unless an explicit effort came along.
            if req.effort.is_none() {
                b.effort = b.effort.nearest_for(h);
            }
            touched = true;
        }
        if let Some(m) = req.permission_mode {
            b.permission_mode = m;
            touched = true;
        }
        if let Some(m) = &req.model {
            b.model =
                turnout_protocol::models::clean_model(m.clone()).map_err(ApiErr::BadRequest)?;
            touched = true;
        }
        if let Some(e) = req.effort {
            b.effort = e;
            touched = true;
        }
        if let Some(v) = req.use_browser {
            b.use_browser = v;
            touched = true;
        }
        if let Some(v) = req.desktop_mode {
            b.desktop_mode = v;
            touched = true;
        }
        if let Some(pin) = req.pinned {
            b.pinned_at = if pin {
                Some(b.pinned_at.unwrap_or_else(now_ms))
            } else {
                None
            };
        }
        // Only bump updated_at when the chat itself changed — pinning shouldn't alter its activity time.
        if touched || req.pinned.is_none() {
            b.updated_at = now_ms();
        }
        db::blocks::save(db, &b).await?;
        // The user's own name: nothing automatic replaces it.
        if renamed {
            db::blocks::set_title_source(db, id, turnout_protocol::model::TitleSource::User)
                .await?;
        }
        self.emit_block(id).await;
        Ok(b)
    }

    /// `DaemonRequest::CatchUp`.
    pub(super) async fn catch_up(
        &self,
        node: NodeId,
        id: BlockId,
        harness: HarnessKind,
        known: &[SessionEventId],
        next: &[SessionEventId],
    ) -> ApiResult<HubResponse> {
        let db = &self.state.db;
        let b = self.working_on(node, id).await?;
        let all = db::events::conversation(db, id).await?;
        // After a `/clear` nothing before it is part of what an agent is told.
        let (before, events) = super::commands::after_clear(&all);
        let reset = known.iter().any(|k| before.contains(k));
        let known = if reset { &[] } else { known };
        let ids: HashSet<SessionEventId> = events.iter().map(|e| e.id).collect();
        let kept = known.iter().take_while(|k| ids.contains(*k)).count();
        let pins = db::pins::list(db, id).await?.into_iter().collect();
        Ok(HubResponse::CatchUp {
            kept: kept as u32,
            missed: transcript::missed(&b, events, &pins, harness, &known[..kept], next),
            reset,
        })
    }

    /// `POST /blocks/{id}/rewind`: remove a message of the user and everything after it in the
    /// conversation, and say `text` instead. The chat stays where it is. Files stay as they are,
    /// unless `restore_files`: then its branch goes back to where it was when the message went to
    /// the agent ([`Self::put_files_back`]).
    pub async fn rewind(&self, id: BlockId, req: RewindRequest) -> ApiResult<Block> {
        let db = &self.state.db;
        let event = req.event_id;
        let step = req.step;
        let stepped = step.is_some() && req.step_input.is_some();
        let b = self.block(id).await?;
        let text = match req.text {
            Some(t) => {
                let (t, mut attached) = said(t, req.attachments, stepped)?;
                self.usable(b.project_id, &b.branch).await?;
                let briefed = self
                    .prepare_step(
                        b.project_id,
                        &b.branch,
                        b.parent_branch.as_deref(),
                        step.zip(req.step_input),
                        !t.is_empty(),
                        &mut attached,
                    )
                    .await?;
                self.check_attached(b.project_id, &attached).await?;
                Some(Said {
                    text: t,
                    attachments: attached,
                    step,
                    briefed,
                })
            }
            None => None,
        };
        let ev = db::events::get(db, id, event)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("message {event}")))?;
        if !matches!(ev.payload, SessionPayload::UserPrompt { .. }) {
            return Err(ApiErr::BadRequest(
                "a chat can only go back to one of your own messages".into(),
            ));
        }
        if self.finishing.lock().unwrap().contains(&id) {
            return Err(ApiErr::Conflict(
                "the Hub is finishing this merge right now".into(),
            ));
        }
        let rewinding = Moving::start(&self.rewinding, id)
            .ok_or_else(|| ApiErr::Conflict("this chat is already going back".into()))?;
        if self.moving.lock().unwrap().contains(&id) {
            return Err(ApiErr::Conflict("this chat is just being moved".into()));
        }
        let files = match req.restore_files {
            true => Some(self.check_files_then(id, event).await?),
            false => None,
        };

        let stop = match db::leases::get_hold(db, id).await? {
            Some(h) if ev.seq <= db::blocks::delivered(db, id).await? => Some(h),
            // The message still waits for the end of a turn, which can go on.
            _ => None,
        };
        let stopping = stop.as_ref().and_then(|_| Moving::start(&self.moving, id));
        if let Some(h) = &stop {
            // If it can't be reached: nothing it still does counts any more.
            let req = HubRequest::StopBlock {
                block_id: id,
                project_id: h.project_id,
                branch: h.branch.clone(),
            };
            self.best_effort(h.node_id, req).await;
        }
        let cut = async {
            if let Some(then) = files {
                // Nothing of the chat may hold the branch while it moves.
                self.release_all_locked(id).await?;
                self.put_files_back(id, then).await?;
            }
            let _g = self.lock.lock().await;
            self.cut(id, &ev, stop.is_some(), text).await?;
            self.forget_removed_step(id).await
        }
        .await;
        drop((stopping, rewinding));
        self.backoff.lock().unwrap().remove(&id);
        if let Err(e) = cut {
            if stop.is_some() {
                let _g = self.lock.lock().await;
                self.release_all(id).await?;
                db::blocks::set_status(db, id, BlockStatus::Failed, now_ms()).await?;
                self.emit_block(id).await;
            }
            return Err(e);
        }
        self.schedule().await?;
        self.block(id).await
    }

    async fn release_all_locked(&self, id: BlockId) -> ApiResult<()> {
        let _g = self.lock.lock().await;
        self.release_all(id).await?;
        Ok(())
    }

    /// Caller holds the lock. `stopped`: an agent was working on what is removed.
    async fn cut(
        &self,
        id: BlockId,
        ev: &SessionEvent,
        stopped: bool,
        text: Option<Said>,
    ) -> ApiResult<()> {
        let db = &self.state.db;
        if db::events::get(db, id, ev.id).await?.is_none() {
            return Err(ApiErr::NotFound(format!("message {}", ev.id)));
        }
        if text.is_some() {
            let b = self.block(id).await?;
            self.usable(b.project_id, &b.branch).await?;
        }
        let mut before = db::events::conversation(db, id).await?;
        let at = before.iter().position(|e| e.id == ev.id);
        let removed = before.split_off(at.unwrap_or(before.len()));
        let began = before.iter().any(|e| {
            matches!(
                e.payload,
                SessionPayload::UserPrompt { .. } | SessionPayload::AgentMessage { .. }
            )
        });
        let agent = match removed.iter().find_map(|e| match e.payload {
            SessionPayload::Handoff { from, .. } => Some(from),
            _ => None,
        }) {
            _ if !began => None,
            Some(a) => Some(a),
            None => db::blocks::agent(db, id).await?,
        };
        let ids: Vec<SessionEventId> = removed.iter().map(|e| e.id).collect();
        let delivered = db::blocks::delivered(db, id).await?.min(ev.seq - 1);
        let pins = db::pins::list(db, id).await?;

        let mut tx = db::begin_write(db).await?;
        db::events::remove(&mut tx, id, &ids).await?;
        db::blocks::set_agent(&mut *tx, id, agent).await?;
        db::blocks::set_delivered(&mut *tx, id, delivered).await?;
        tx.commit().await?;

        self.replay.lock().unwrap().remove(&id);
        self.state
            .emit_for_block(
                id,
                ServerEvent::SessionRewound {
                    block_id: id,
                    removed: ids,
                },
            )
            .await;
        let left = db::pins::list(db, id).await?;
        if left != pins {
            self.state
                .emit_for_block(
                    id,
                    ServerEvent::PinsChanged {
                        block_id: id,
                        pins: left,
                    },
                )
                .await;
        }

        let mut b = self.block(id).await?;
        let working = !stopped && db::leases::get_hold(db, id).await?.is_some();
        if !working {
            self.state.live.forget(id);
            self.release_all(id).await?;
            db::leases::dequeue_block(db, id).await?;
            self.drop_requests(id).await?;
        }
        self.stay_where_it_is(&b, &removed).await?;
        let says = text.is_some();
        if let Some(s) = text {
            self.record_prompt(id, s.text, s.attachments, s.step, s.briefed)
                .await?;
        }
        if !working && !matches!(b.status, BlockStatus::Planned | BlockStatus::Blocked) {
            b.status = if says {
                self.queued(id).await?
            } else if b.status.is_terminal() {
                b.status
            } else if !self.undelivered(id).await?.is_empty() {
                self.queued(id).await?
            } else if b.reconciling || !db::blocks::children_of(db, id).await?.is_empty() {
                BlockStatus::Stopped // nothing was finished that others could build on
            } else {
                BlockStatus::Completed
            };
            db::blocks::set_status(db, id, b.status, now_ms()).await?;
        }
        self.emit_block(id).await;
        Ok(())
    }

    /// Moves are not undone by going back, so if the conversation no longer says how the chat got
    /// here, say it again.
    async fn stay_where_it_is(&self, b: &Block, removed: &[SessionEvent]) -> ApiResult<()> {
        let mut moves = removed.iter().filter_map(|e| match &e.payload {
            SessionPayload::Moved {
                from_branch,
                from_node,
                to_node,
                ..
            } => Some((from_branch, from_node, to_node)),
            _ => None,
        });
        let Some((from_branch, from_node, mut to_node)) = moves.next() else {
            return Ok(());
        };
        if let Some((.., to)) = moves.next_back() {
            to_node = to;
        }
        if *from_branch == b.branch && from_node == to_node {
            return Ok(());
        }
        let moved = SessionPayload::Moved {
            from_branch: from_branch.clone(),
            to_branch: b.branch.clone(),
            from_node: from_node.clone(),
            to_node: to_node.clone(),
            note: Some("It stayed here when you went back.".into()),
            context: "This may be another checkout than the one you worked in before, so look at \
                      the files before you rely on what was said about them."
                .into(),
        };
        self.append_event(b.id, moved).await?;
        Ok(())
    }

    /// `PUT` / `DELETE /blocks/{id}/pins/{event_id}`.
    pub async fn pin(
        &self,
        id: BlockId,
        event: SessionEventId,
        on: bool,
    ) -> ApiResult<Vec<SessionEventId>> {
        let db = &self.state.db;
        if on {
            let e = db::events::get(db, id, event)
                .await?
                .ok_or_else(|| ApiErr::NotFound(format!("message {event}")))?;
            if !matches!(
                e.event_type,
                SessionEventType::UserPrompt | SessionEventType::AgentMsg
            ) {
                return Err(ApiErr::BadRequest("only messages can be pinned".into()));
            }
        }
        let changed = db::pins::set(db, id, event, on).await?;
        let pins = db::pins::list(db, id).await?;
        if changed {
            self.state
                .emit_for_block(
                    id,
                    ServerEvent::PinsChanged {
                        block_id: id,
                        pins: pins.clone(),
                    },
                )
                .await;
        }
        Ok(pins)
    }
}
