//! Hub bare Git mirrors (blueprint §4 Layer 1, §5). OWNER: W3.
//! All operations shell out to system `git` via `tokio::process::Command`.

use std::path::{Path, PathBuf};
use turnout_protocol::ids::ProjectId;

#[derive(Clone, Debug)]
pub struct RepoStore {
    root: PathBuf,
}

impl RepoStore {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `<data_dir>/repos/<project-id>.git`
    pub fn bare_path(&self, project_id: ProjectId) -> PathBuf {
        self.root.join(format!("{project_id}.git"))
    }

    /// `git init --bare` (+ `remote add origin <url>` and initial `fetch --prune`).
    pub async fn init_bare(
        &self,
        project_id: ProjectId,
        origin_url: Option<&str>,
    ) -> anyhow::Result<PathBuf> {
        let _ = (project_id, origin_url);
        anyhow::bail!("TODO(W3): RepoStore::init_bare")
    }

    /// `git fetch origin --prune`; returns updated `(branch, new_head)` pairs.
    pub async fn fetch_origin(
        &self,
        project_id: ProjectId,
    ) -> anyhow::Result<Vec<(String, String)>> {
        let _ = project_id;
        anyhow::bail!("TODO(W3): RepoStore::fetch_origin")
    }

    /// `(behind, ahead)` of `refs/heads/<branch>` vs `refs/remotes/origin/<branch>`.
    pub async fn behind_ahead(
        &self,
        project_id: ProjectId,
        branch: &str,
    ) -> anyhow::Result<(i64, i64)> {
        let _ = (project_id, branch);
        anyhow::bail!("TODO(W3): RepoStore::behind_ahead")
    }

    /// Push `branch` to `origin` (only on explicit user action).
    pub async fn push_origin(&self, project_id: ProjectId, branch: &str) -> anyhow::Result<()> {
        let _ = (project_id, branch);
        anyhow::bail!("TODO(W3): RepoStore::push_origin")
    }

    /// Resolve a ref to a commit SHA.
    pub async fn rev_parse(
        &self,
        project_id: ProjectId,
        rev: &str,
    ) -> anyhow::Result<Option<String>> {
        let _ = (project_id, rev);
        anyhow::bail!("TODO(W3): RepoStore::rev_parse")
    }
}
