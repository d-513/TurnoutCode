//! What nodes say about their folders not being on the Hub yet ([`turnout_protocol::sync`]).
//! Kept in memory only: a node resends everything when it connects.

use super::Scheduler;
use crate::{db, error::ApiResult};
use std::collections::HashMap;
use std::sync::Mutex;
use turnout_protocol::{
    events::ServerEvent,
    ids::{NodeId, ProjectId},
    rpc::HubRequest,
    sync::{BranchSync, BranchSyncView, SyncMode},
};

type Reports = HashMap<(ProjectId, String), (NodeId, BranchSync)>;

#[derive(Default, Clone)]
pub(crate) struct SyncStates(std::sync::Arc<Mutex<Reports>>);

impl SyncStates {
    fn put(&self, node: NodeId, s: BranchSync) {
        self.0
            .lock()
            .unwrap()
            .insert((s.project_id, s.branch.clone()), (node, s));
    }

    fn of_project(&self, p: ProjectId) -> Vec<(NodeId, BranchSync)> {
        let all = self.0.lock().unwrap();
        let mut v: Vec<_> = all
            .iter()
            .filter(|((id, _), _)| *id == p)
            .map(|(_, v)| v.clone())
            .collect();
        v.sort_by(|a, b| a.1.branch.cmp(&b.1.branch));
        v
    }
}

impl Scheduler {
    /// A node's report about one of its folders. Only the node that holds the branch counts.
    pub(super) async fn node_synced(&self, node: NodeId, s: BranchSync) -> ApiResult<()> {
        let holder = db::leases::holder(&self.state.db, s.project_id, &s.branch).await?;
        if holder != Some(node) {
            return Ok(());
        }
        let (project_id, branch) = (s.project_id, s.branch.clone());
        self.sync_states.put(node, s);
        if let Some(view) = self.sync_view(project_id, &branch).await? {
            self.state
                .emit_for_project(project_id, ServerEvent::SyncChanged { project_id, view })
                .await;
        }
        Ok(())
    }

    async fn sync_view(
        &self,
        project_id: ProjectId,
        branch: &str,
    ) -> ApiResult<Option<BranchSyncView>> {
        let all = self.sync_states.of_project(project_id);
        let Some((node, sync)) = all.into_iter().find(|(_, s)| s.branch == branch) else {
            return Ok(None);
        };
        Ok(self.view_of(node, sync).await?)
    }

    async fn view_of(
        &self,
        node: NodeId,
        sync: BranchSync,
    ) -> Result<Option<BranchSyncView>, sqlx::Error> {
        let Some(n) = db::nodes::get(&self.state.db, node).await? else {
            return Ok(None);
        };
        Ok(Some(BranchSyncView {
            node_id: node,
            node_name: n.name,
            node_online: self.state.nodes.is_online(node).await,
            node_last_seen: n.last_seen_at,
            sync,
        }))
    }

    /// `GET /projects/{id}/branch-sync`: the branches whose reporting node still holds them.
    pub async fn branch_sync(&self, project_id: ProjectId) -> ApiResult<Vec<BranchSyncView>> {
        let mut out = Vec::new();
        for (node, s) in self.sync_states.of_project(project_id) {
            let holder = db::leases::holder(&self.state.db, project_id, &s.branch).await?;
            if holder == Some(node)
                && let Some(v) = self.view_of(node, s).await?
            {
                out.push(v);
            }
        }
        Ok(out)
    }

    /// The setting changed: every node that is connected hears it (the others in `Welcome`).
    pub async fn sync_mode_changed(&self, mode: SyncMode) {
        for node in self.state.nodes.online_nodes().await {
            if let Err(e) = self
                .dispatch
                .request(node, HubRequest::SetSyncMode { mode })
                .await
            {
                tracing::warn!(%node, error = %e.message, "telling a node the sync mode failed");
            }
        }
    }
}
