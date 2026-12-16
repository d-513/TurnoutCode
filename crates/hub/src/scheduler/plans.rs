//! The agent's task lists ([`turnout_protocol::plans`]): a list that is reported again as it was
//! is not recorded twice (a resumed session, a node that replays). The chat's own list as a
//! summary is read with the block (`db::blocks`).

use super::Scheduler;
use crate::{db, error::ApiResult};
use turnout_protocol::{
    ids::BlockId,
    model::{SessionEventType, SessionPayload},
};

impl Scheduler {
    /// Whether the list in `payload` is what the chat has already, or a removal of nothing.
    pub(crate) async fn plan_unchanged(
        &self,
        block: BlockId,
        payload: &SessionPayload,
    ) -> ApiResult<bool> {
        let SessionPayload::Plan {
            plan_id,
            session_id,
            entries,
        } = payload
        else {
            return Ok(false);
        };
        let events =
            db::events::list_of_type(&self.state.db, block, SessionEventType::Plan).await?;
        let latest = events.into_iter().rev().find_map(|e| match e.payload {
            SessionPayload::Plan {
                plan_id: p,
                session_id: s,
                entries,
            } if p == *plan_id && s == *session_id => Some(entries),
            _ => None,
        });
        Ok(latest.unwrap_or_default() == *entries)
    }
}
