//! Dirty-tree discovery via `git status --porcelain -z -uall` (respects `.gitignore`).
//!
//! OWNER: workstream W1 (cas).

use crate::{CasError, Result};
use std::path::Path;

/// Repo-relative, `/`-separated paths.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DirtyTree {
    /// `HEAD` commit the dirty state applies to.
    pub head_commit: String,
    /// Modified, added, renamed-destination, and untracked files that exist on disk.
    pub changed: Vec<String>,
    /// Tracked files missing from the working tree (incl. rename sources).
    pub deleted: Vec<String>,
}

/// Run `git status --porcelain -z -uall` + `git rev-parse HEAD` in `worktree`.
pub async fn dirty_tree(worktree: &Path) -> Result<DirtyTree> {
    let _ = worktree;
    Err(CasError::NotImplemented("walker::dirty_tree"))
}

/// Pure parser for `git status --porcelain -z -uall` output (v1 format).
pub fn parse_porcelain_z(output: &[u8]) -> (Vec<String>, Vec<String>) {
    let _ = output;
    todo!("W1: parse_porcelain_z -> (changed, deleted)")
}
