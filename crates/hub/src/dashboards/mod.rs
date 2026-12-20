//! Dashboards (`docs/Dashboards.md`, types in [`turnout_protocol::dashboards`]): pages agents make
//! for a project, with a sandboxed backend ([`engine`]) and data of their own ([`store`]).

pub mod engine;
pub mod store;
pub mod view;

use crate::{
    error::{ApiErr, ApiResult},
    scheduler::Scheduler,
};
use turnout_protocol::{
    dashboards::{DashboardInfo, DashboardNote, DashboardPost},
    ids::{BlockId, NodeId},
    model::Block,
};

impl Scheduler {
    /// `DaemonRequest::DashboardPost` and `DaemonEvent::DashboardPost`: run the backend's `post`
    /// once per post id. `Err(ApiErr::Rejected)`: what the backend threw.
    pub async fn dashboard_post(
        &self,
        _node: NodeId,
        _post: DashboardPost,
    ) -> ApiResult<serde_json::Value> {
        Err(ApiErr::NotFound("dashboards".into()))
    }

    /// `DaemonRequest::DashboardInfo`.
    pub async fn dashboard_info(
        &self,
        _node: NodeId,
        _chat: BlockId,
        name: &str,
    ) -> ApiResult<DashboardInfo> {
        Err(ApiErr::NotFound(format!("dashboard {name}")))
    }

    /// What this chat is told (`StartBlockSpec.dashboards`), sorted by name.
    pub(crate) async fn dashboard_notes(&self, _chat: &Block) -> ApiResult<Vec<DashboardNote>> {
        Ok(Vec::new())
    }
}
