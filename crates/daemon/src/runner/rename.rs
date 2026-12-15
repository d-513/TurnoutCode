//! `git branch -m new` in a branch's folder: when the old name is gone there and the new one
//! carries what the Hub had of the old one, the branch is called `new` in Turnout from then on
//! (lanes, chats, snapshots), and its folder stays where it is.

use super::{
    Runner,
    cas_sync::{last_manifest_key, last_push_key, restored_key},
    git::{current_branch, git_ok},
};
use std::path::Path;
use turnout_protocol::{
    ids::{BlockId, ProjectId},
    rpc::DaemonRequest,
};

impl Runner {
    /// Whether the folder of chat `id` was renamed to `to`. If so, the Hub and this node call the
    /// branch `to` afterwards. `Err`: it was, but the Hub refused, and says why.
    pub(super) async fn renamed(&self, id: BlockId, to: &str) -> anyhow::Result<bool> {
        let Some(b) = self.block(id) else {
            return Ok(false);
        };
        let (dir, p, from) = (b.workspace.path.clone(), b.project.id, b.branch.clone());
        if !self.is_rename(p, &dir, &from, to).await? {
            return Ok(false);
        }
        self.link
            .request(DaemonRequest::RenameBranch {
                block_id: id,
                from: from.clone(),
                to: to.to_owned(),
            })
            .await?;
        self.cas.unwatch(p, &from);
        let keys =
            [last_push_key, last_manifest_key, restored_key].map(|k| (k(p, &from), k(p, to)));
        self.cache.rename_branch(p, &from, to, &keys).await?;
        for st in self.blocks.lock().unwrap().values_mut() {
            if st.project.id == p && st.branch == from {
                st.branch = to.to_owned();
                st.workspace.branch = to.to_owned();
            }
        }
        if let Err(e) = self.cas.watch(p, to, &dir) {
            tracing::warn!(error = %e, "cas watcher failed to start");
        }
        if let Err(e) = self.cas.sync_now(p, to, &dir).await {
            tracing::warn!(branch = %to, error = %e, "syncing the renamed branch failed");
        }
        tracing::info!(%from, %to, "branch renamed in its folder");
        Ok(true)
    }

    async fn is_rename(
        &self,
        p: ProjectId,
        dir: &Path,
        from: &str,
        to: &str,
    ) -> anyhow::Result<bool> {
        if current_branch(dir).await.as_deref() != Some(to)
            || git_ok(dir, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{from}")]).await
            // Another folder of this node is that branch's.
            || self.cache.workspace(p, to).await?.is_some()
        {
            return Ok(false);
        }
        Ok(match self.cas.last_push(p, from).await? {
            Some(last) => git_ok(dir, &["merge-base", "--is-ancestor", &last, to]).await,
            None => true,
        })
    }
}
