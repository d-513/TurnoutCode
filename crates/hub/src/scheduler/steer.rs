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

use super::{Scheduler, conversation::message};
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
        Ok(self.steer(block, event).await? == Steered::Delivered)
    }

    /// `POST /blocks/{id}/messages/{event}/steer`.
    pub async fn steer_now(
        &self,
        block: BlockId,
        event: SessionEventId,
    ) -> ApiResult<SteerResponse> {
        Ok(match self.steer(block, event).await? {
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

    pub(super) async fn steer(&self, id: BlockId, event: SessionEventId) -> ApiResult<Steered> {
        let db = &self.state.db;
        // Held until the node has answered: whatever the agent reports meanwhile (its turn
        // ending, say) is handled after the message is marked as given, not before.
        let _g = self.lock.lock().await;
        let b = self.block(id).await?;
        let ev = db::events::get(db, id, event)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("message {event}")))?;
        if !matches!(ev.payload, SessionPayload::UserPrompt { .. }) {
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
        let messages: Vec<_> = db::events::prompts_after(db, id, delivered)
            .await?
            .into_iter()
            .take_while(|e| e.seq <= ev.seq)
            .filter_map(message)
            .collect();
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
