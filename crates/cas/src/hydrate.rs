//! Apply a manifest onto a worktree (blueprint §4 "Hydration on Target Node").
//! Precondition: caller already ran `git fetch turnout` and checked out `base_commit`.
//!
//! OWNER: workstream W1 (cas).

use crate::{BlobStore, CasError, Result};
use std::path::Path;
use turnout_protocol::cas::CasManifest;

/// Write every `files` / `env_files` blob from `store` into `worktree` and remove
/// `deleted` paths. Rejects absolute paths and `..` components.
/// All referenced blobs must already be in `store` (download missing ones first).
pub async fn apply_manifest(
    worktree: &Path,
    store: &BlobStore,
    manifest: &CasManifest,
) -> Result<()> {
    let _ = (worktree, store, manifest);
    Err(CasError::NotImplemented("hydrate::apply_manifest"))
}
