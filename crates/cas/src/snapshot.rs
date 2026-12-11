//! Build a CAS manifest from a worktree and store its blobs locally.
//!
//! OWNER: workstream W1 (cas).

use crate::{BlobStore, CasError, Result};
use std::path::Path;
use turnout_protocol::{cas::CasManifest, config::RepoConfig};

/// Result of [`snapshot_worktree`].
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub manifest: CasManifest,
    /// Unique blobs referenced by the manifest (all present in the local store).
    pub blobs: Vec<turnout_protocol::cas::BlobHash>,
}

/// Walk `worktree`, hash dirty/untracked files plus `cfg.include_ignored` (as
/// `env_files`) into `store`, and return a manifest with the given `seq` / `branch`.
pub async fn snapshot_worktree(
    worktree: &Path,
    store: &BlobStore,
    branch: &str,
    seq: i64,
    cfg: &RepoConfig,
) -> Result<Snapshot> {
    let _ = (worktree, store, branch, seq, cfg);
    Err(CasError::NotImplemented("snapshot::snapshot_worktree"))
}
