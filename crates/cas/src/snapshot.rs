//! Build a CAS manifest from a worktree and store its blobs locally.
//!
//! OWNER: workstream W1 (cas).
//!
//! * `files`: every dirty / untracked (non-ignored) file from [`walker::dirty_tree`].
//! * `deleted`: tracked files missing from the worktree (incl. rename sources).
//! * `env_files`: **gitignored** files matching `.turnout.toml` `include_ignored` (literal
//!   paths or globs) or the built-in [`DEFAULT_ENV_PATTERNS`] (`.env`, `.env.*` at any depth).
//!
//! * `modes`: which of `files` are executable or symlinks.
//! * `unfinished`: the merge, … Git is in the middle of ([`crate::unfinished`]).

use crate::{BlobStore, Result, unfinished, walker};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use turnout_protocol::cas::{BlobHash, CasManifest, FileMode};
use turnout_protocol::config::RepoConfig;

/// Gitignored env files always carried in snapshots (in addition to `include_ignored`).
pub const DEFAULT_ENV_PATTERNS: &[&str] = &[".env", ".env.*"];

/// Result of [`snapshot_worktree`].
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub manifest: CasManifest,
    /// Unique blobs referenced by the manifest (all present in the local store).
    pub blobs: Vec<BlobHash>,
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
    let dirty = walker::dirty_tree(worktree).await?;
    let root = tokio::fs::canonicalize(worktree)
        .await
        .unwrap_or_else(|_| worktree.to_path_buf());

    let mut files = BTreeMap::new();
    let mut modes = BTreeMap::new();
    for rel in &dirty.changed {
        let path = worktree.join(rel);
        let (blob, mode) = match tokio::fs::symlink_metadata(&path).await {
            Ok(m) if m.file_type().is_symlink() => {
                let Ok(target) = tokio::fs::read_link(&path).await else {
                    continue;
                };
                let target = target.into_os_string().into_encoded_bytes();
                (
                    Some(store.put_bytes(&target).await?),
                    Some(FileMode::Symlink),
                )
            }
            Ok(m) => (
                put_if_file(store, &root, &path).await?,
                executable(&m).then_some(FileMode::Executable),
            ),
            Err(_) => continue, // gone again
        };
        if let Some(h) = blob {
            files.insert(rel.clone(), h);
            modes.extend(mode.map(|m| (rel.clone(), m)));
        }
    }
    let unfinished = unfinished::keep(worktree, &dirty).await?;

    let mut env_files = BTreeMap::new();
    for rel in env_candidates(worktree, cfg).await? {
        if files.contains_key(&rel) || dirty.deleted.contains(&rel) {
            continue;
        }
        if let Some(h) = put_if_file(store, &root, &worktree.join(&rel)).await? {
            env_files.insert(rel, h);
        }
    }

    let manifest = CasManifest {
        seq,
        branch: branch.to_owned(),
        base_commit: dirty.head_commit,
        files,
        deleted: dirty.deleted,
        env_files,
        modes,
        unfinished,
    };
    let blobs = manifest.blob_hashes().into_iter().cloned().collect();
    Ok(Snapshot { manifest, blobs })
}

fn executable(m: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    return std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o100 != 0;
    #[cfg(not(unix))]
    return {
        let _ = m;
        false
    };
}

/// Store `path` ONLY if it is a regular file (never following symlinks) and resolves inside `root`.
async fn put_if_file(store: &BlobStore, root: &Path, path: &Path) -> Result<Option<BlobHash>> {
    match tokio::fs::symlink_metadata(path).await {
        Ok(m) if m.file_type().is_file() => {}
        Ok(_) => return Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            tracing::debug!(path = %path.display(), "skipping vanished/dangling path");
            return Ok(None);
        }
        Err(e) => return Err(e.into()),
    }
    match tokio::fs::canonicalize(path).await {
        Ok(canon) if canon.starts_with(root) => {}
        Ok(_) => return Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    match store.put_file(path).await {
        Ok(h) => Ok(Some(h)),
        Err(crate::CasError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Ignored env/config files to include, sorted + deduplicated.
pub async fn env_candidates(worktree: &Path, cfg: &RepoConfig) -> Result<BTreeSet<String>> {
    let mut out = BTreeSet::new();
    let mut globs: Vec<&str> = DEFAULT_ENV_PATTERNS.to_vec();
    for p in &cfg.include_ignored {
        let p = p.trim().trim_start_matches("./");
        if p.is_empty() {
            continue;
        }
        if is_glob(p) {
            globs.push(p);
        } else if crate::hydrate::validate_rel_path(p).is_ok()
            && tokio::fs::symlink_metadata(worktree.join(p))
                .await
                .is_ok_and(|m| m.file_type().is_file())
        {
            // Literal paths are honoured even inside wholly-ignored directories (regular files only).
            out.insert(p.to_owned());
        }
    }
    for f in walker::ignored_files(worktree).await? {
        if globs.iter().any(|g| glob_match(g, &f)) {
            out.insert(f);
        }
    }
    Ok(out)
}

fn is_glob(p: &str) -> bool {
    p.contains(['*', '?', '['])
}

/// Minimal gitignore-flavoured glob: `*` (no `/`), `**` (anything), `?`, `[abc]`.
/// Patterns without `/` match the basename at any depth.
pub fn glob_match(pattern: &str, path: &str) -> bool {
    let pattern = pattern.trim_start_matches('/');
    if !pattern.contains('/') {
        let base = path.rsplit('/').next().unwrap_or(path);
        return glob_inner(pattern.as_bytes(), base.as_bytes());
    }
    glob_inner(pattern.as_bytes(), path.as_bytes())
}

fn glob_inner(p: &[u8], s: &[u8]) -> bool {
    // Memoized DP prevents exponential backtracking on crafted patterns like `*a*a*a*b`.
    let cols = s.len() + 1;
    let mut memo = vec![0u8; (p.len() + 1) * cols];
    fn rec(p: &[u8], s: &[u8], pi: usize, si: usize, cols: usize, memo: &mut [u8]) -> bool {
        let idx = pi * cols + si;
        if memo[idx] != 0 {
            return memo[idx] == 2;
        }
        let res = match p.get(pi) {
            None => si == s.len(),
            Some(b'*') if p.get(pi + 1) == Some(&b'*') => {
                let next_pi = if p.get(pi + 2) == Some(&b'/') {
                    pi + 3
                } else {
                    pi + 2
                };
                rec(p, s, next_pi, si, cols, memo)
                    || (si < s.len() && rec(p, s, pi, si + 1, cols, memo))
            }
            Some(b'*') => {
                rec(p, s, pi + 1, si, cols, memo)
                    || (si < s.len() && s[si] != b'/' && rec(p, s, pi, si + 1, cols, memo))
            }
            Some(b'?') => si < s.len() && s[si] != b'/' && rec(p, s, pi + 1, si + 1, cols, memo),
            Some(b'[') => {
                let rest = &p[pi + 1..];
                if let Some(rel_end) = rest.iter().position(|c| *c == b']') {
                    let class = &rest[..rel_end];
                    let (neg, class) = match class.first() {
                        Some(b'!' | b'^') => (true, &class[1..]),
                        _ => (false, class),
                    };
                    si < s.len()
                        && (class.contains(&s[si]) != neg)
                        && rec(p, s, pi + 1 + rel_end + 1, si + 1, cols, memo)
                } else {
                    si < s.len() && s[si] == b'[' && rec(p, s, pi + 1, si + 1, cols, memo)
                }
            }
            Some(&c) => si < s.len() && s[si] == c && rec(p, s, pi + 1, si + 1, cols, memo),
        };
        memo[idx] = if res { 2 } else { 1 };
        res
    }
    rec(p, s, 0, 0, cols, &mut memo)
}

#[cfg(test)]
mod tests {
    use super::glob_match;

    #[test]
    fn globs() {
        assert!(glob_match(".env", ".env"));
        assert!(glob_match(".env", "apps/web/.env"));
        assert!(glob_match(".env.*", ".env.local"));
        assert!(glob_match(".env.*", "a/b/.env.test"));
        assert!(!glob_match(".env.*", ".envrc"));
        assert!(!glob_match(".env.*", ".env"));
        assert!(glob_match("config/*.toml", "config/dev.toml"));
        assert!(!glob_match("config/*.toml", "config/x/dev.toml"));
        assert!(glob_match("config/**/*.toml", "config/x/y/dev.toml"));
        assert!(glob_match("**/secrets.json", "secrets.json"));
        assert!(glob_match("**/secrets.json", "a/b/secrets.json"));
        assert!(glob_match("file?.txt", "file1.txt"));
        assert!(!glob_match("file?.txt", "file10.txt"));
        assert!(glob_match("[ab].txt", "b.txt"));
        assert!(!glob_match("[!ab].txt", "b.txt"));
    }
}
