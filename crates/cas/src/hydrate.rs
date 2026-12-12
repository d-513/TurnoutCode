//! Apply a manifest onto a worktree (blueprint §4 "Hydration on Target Node").
//! Precondition: caller already ran `git fetch turnout` and checked out `base_commit`.
//!
//! OWNER: workstream W1 (cas).
//!
//! Order: validate every path -> verify every blob is present -> remove `deleted` paths
//! (pruning emptied parent dirs) -> atomically write `files` + `env_files` (temp file +
//! rename, preserving the mode of any file being replaced). Paths may never escape the
//! worktree: absolute paths, `..`, `.git` components, and writes through symlinked parent
//! directories are rejected.

use crate::{BlobStore, CasError, Result};
use std::path::{Component, Path, PathBuf};
use turnout_protocol::cas::CasManifest;

/// Reject absolute paths, `..`, `.`/empty segments, backslashes, NULs and `.git` components.
pub fn validate_rel_path(p: &str) -> Result<()> {
    let bad = || CasError::InvalidPath(p.to_owned());
    if p.is_empty() || p.contains('\0') || p.contains('\\') || p.starts_with('/') {
        return Err(bad());
    }
    for seg in p.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.eq_ignore_ascii_case(".git") {
            return Err(bad());
        }
    }
    for c in Path::new(p).components() {
        if !matches!(c, Component::Normal(_)) {
            return Err(bad());
        }
    }
    Ok(())
}

/// Write every `files` / `env_files` blob from `store` into `worktree` and remove
/// `deleted` paths. Rejects absolute paths and `..` components.
/// All referenced blobs must already be in `store` (download missing ones first).
pub async fn apply_manifest(
    worktree: &Path,
    store: &BlobStore,
    manifest: &CasManifest,
) -> Result<()> {
    let writes: Vec<_> = manifest
        .files
        .iter()
        .chain(manifest.env_files.iter())
        .collect();
    for p in manifest
        .deleted
        .iter()
        .chain(writes.iter().map(|(p, _)| *p))
    {
        validate_rel_path(p)?;
    }
    let hashes: Vec<_> = writes.iter().map(|(_, h)| (*h).clone()).collect();
    if let Some(h) = store.missing(&hashes).await.into_iter().next() {
        return Err(CasError::BlobNotFound(h));
    }

    let root = tokio::fs::canonicalize(worktree).await?;

    for rel in &manifest.deleted {
        let target = root.join(rel);
        ensure_inside(&root, &target).await?;
        match tokio::fs::symlink_metadata(&target).await {
            Ok(m) if m.is_dir() => tokio::fs::remove_dir_all(&target).await?,
            Ok(_) => tokio::fs::remove_file(&target).await?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        }
        prune_empty_parents(&root, &target).await;
    }

    for (rel, hash) in writes {
        let target = root.join(rel);
        let parent = target.parent().unwrap_or(&root).to_path_buf();
        make_dirs(&root, &parent).await?;
        ensure_inside(&root, &target).await?;
        let bytes = store.read_bytes(hash).await?;
        write_atomic(&target, &bytes).await?;
    }
    Ok(())
}

/// Create `dir` (inside `root`). A file or symlink in the way is an error: a tracked file
/// that became a directory is listed in `deleted` and has already been removed.
async fn make_dirs(root: &Path, dir: &Path) -> Result<()> {
    let rel = dir.strip_prefix(root).map_err(|_| invalid(dir))?;
    let mut cur = root.to_path_buf();
    for c in rel.components() {
        cur.push(c);
        match tokio::fs::symlink_metadata(&cur).await {
            Ok(m) if m.is_dir() => {}
            Ok(_) => return Err(invalid(&cur)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                tokio::fs::create_dir(&cur).await?;
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// The canonical parent of `target` must stay under `root` (defends against symlinked dirs).
async fn ensure_inside(root: &Path, target: &Path) -> Result<()> {
    let Some(parent) = target.parent() else {
        return Err(invalid(target));
    };
    match tokio::fs::canonicalize(parent).await {
        Ok(p) if p.starts_with(root) => Ok(()),
        Ok(_) => Err(invalid(target)),
        // Parent doesn't exist yet: nothing on disk can redirect us.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

async fn prune_empty_parents(root: &Path, target: &Path) {
    let mut cur: Option<PathBuf> = target.parent().map(Path::to_path_buf);
    while let Some(dir) = cur {
        if dir == root || !dir.starts_with(root) {
            break;
        }
        // remove_dir only succeeds on empty dirs.
        if tokio::fs::remove_dir(&dir).await.is_err() {
            break;
        }
        cur = dir.parent().map(Path::to_path_buf);
    }
}

async fn write_atomic(target: &Path, bytes: &[u8]) -> Result<()> {
    let existing_perms = match tokio::fs::symlink_metadata(target).await {
        Ok(m) if m.is_dir() => {
            tokio::fs::remove_dir_all(target).await?;
            None
        }
        Ok(m) if m.is_file() => Some(m.permissions()),
        _ => None,
    };
    let name = target
        .file_name()
        .ok_or_else(|| invalid(target))?
        .to_string_lossy();
    let tmp = target.with_file_name(format!(".{name}.turnout-{}.tmp", std::process::id()));
    let res = async {
        tokio::fs::write(&tmp, bytes).await?;
        if let Some(perms) = existing_perms {
            tokio::fs::set_permissions(&tmp, perms).await?;
        }
        tokio::fs::rename(&tmp, target).await?;
        Ok(())
    }
    .await;
    if res.is_err() {
        let _ = tokio::fs::remove_file(&tmp).await;
    }
    res
}

fn invalid(p: &Path) -> CasError {
    CasError::InvalidPath(p.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_validation() {
        for ok in [
            "a",
            "a/b.rs",
            ".env.local",
            "dir/.gitignore",
            "x/.github/ci.yml",
        ] {
            validate_rel_path(ok).unwrap();
        }
        for bad in [
            "",
            "/etc/passwd",
            "../x",
            "a/../b",
            "a//b",
            "./a",
            "a/.",
            ".git/config",
            "sub/.GIT/hooks/x",
            "a\\b",
            "nul\0",
        ] {
            assert!(
                validate_rel_path(bad).is_err(),
                "{bad:?} should be rejected"
            );
        }
    }

    #[tokio::test]
    async fn rejects_traversal_without_touching_disk() {
        let dir = tempfile::tempdir().unwrap();
        let store = BlobStore::open(dir.path().join("s")).await.unwrap();
        let h = store.put_bytes(b"x").await.unwrap();
        let wt = dir.path().join("wt");
        std::fs::create_dir(&wt).unwrap();
        let m = CasManifest {
            files: [("../escape".to_string(), h)].into(),
            ..Default::default()
        };
        assert!(matches!(
            apply_manifest(&wt, &store, &m).await,
            Err(CasError::InvalidPath(_))
        ));
        assert!(!dir.path().join("escape").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rejects_symlinked_parent_escape() {
        let dir = tempfile::tempdir().unwrap();
        let store = BlobStore::open(dir.path().join("s")).await.unwrap();
        let h = store.put_bytes(b"x").await.unwrap();
        let wt = dir.path().join("wt");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, wt.join("link")).unwrap();
        let m = CasManifest {
            files: [("link/pwn".to_string(), h)].into(),
            ..Default::default()
        };
        assert!(apply_manifest(&wt, &store, &m).await.is_err());
        assert!(!outside.join("pwn").exists());
    }

    #[tokio::test]
    async fn missing_blob_fails_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        let store = BlobStore::open(dir.path().join("s")).await.unwrap();
        let wt = dir.path().join("wt");
        std::fs::create_dir(&wt).unwrap();
        std::fs::write(wt.join("keep"), "k").unwrap();
        let m = CasManifest {
            files: [("a".to_string(), crate::hash_bytes(b"absent"))].into(),
            deleted: vec!["keep".into()],
            ..Default::default()
        };
        assert!(matches!(
            apply_manifest(&wt, &store, &m).await,
            Err(CasError::BlobNotFound(_))
        ));
        assert!(wt.join("keep").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn preserves_mode_and_replaces_file_with_dir() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let store = BlobStore::open(dir.path().join("s")).await.unwrap();
        let wt = dir.path().join("wt");
        std::fs::create_dir(&wt).unwrap();
        std::fs::write(wt.join("run.sh"), "old").unwrap();
        std::fs::set_permissions(wt.join("run.sh"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        std::fs::write(wt.join("thing"), "file").unwrap();
        let a = store.put_bytes(b"#!/bin/sh\n").await.unwrap();
        let b = store.put_bytes(b"nested").await.unwrap();
        let m = CasManifest {
            files: [("run.sh".to_string(), a), ("thing/inner".to_string(), b)].into(),
            deleted: vec!["thing".into()],
            ..Default::default()
        };
        apply_manifest(&wt, &store, &m).await.unwrap();
        let meta = std::fs::metadata(wt.join("run.sh")).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o755);
        assert_eq!(std::fs::read(wt.join("thing/inner")).unwrap(), b"nested");
    }
}
