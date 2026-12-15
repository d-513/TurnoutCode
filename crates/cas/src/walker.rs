//! Dirty-tree discovery via `git status --porcelain -z -uall` (respects `.gitignore`).
//!
//! OWNER: workstream W1 (cas).
//!
//! Classification rules (porcelain v1, `XY` status codes):
//!
//! | Entry                      | Result                                              |
//! |----------------------------|-----------------------------------------------------|
//! | `??` untracked             | `changed`                                           |
//! | `!!` ignored               | skipped (see [`ignored_files`] / `include_ignored`) |
//! | `R`/`C` in X or Y          | destination -> `changed`; rename source -> `deleted` |
//! | any `D`, not `A?`          | `deleted` (tracked in `HEAD`, gone from worktree)   |
//! | `AD`                       | skipped (never in `HEAD`, not on disk)               |
//! | `U?`, `?U`, `AA`, `DD`     | `unmerged`: the codes say what each side did, not    |
//! |                            | what is on disk, which is what [`dirty_tree`] looks at |
//! | everything else (M/A/T…)   | `changed`                                           |
//!
//! A path ending up in both lists (e.g. `D ` + `??` after `git rm --cached`) stays in
//! `changed` only. [`dirty_tree`] additionally drops `changed` paths that are not regular
//! files / symlinks on disk (e.g. dirty submodules).

use crate::{CasError, Result};
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Stdio;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

/// Repo-relative, `/`-separated paths.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DirtyTree {
    /// `HEAD` commit the dirty state applies to (`""` if `HEAD` is unborn).
    pub head_commit: String,
    /// Modified, added, renamed-destination, and untracked files that exist on disk.
    pub changed: Vec<String>,
    /// Tracked files missing from the working tree (incl. rename sources).
    pub deleted: Vec<String>,
    /// Paths with an unresolved conflict in the index, whether they exist on disk or not.
    pub unmerged: Vec<String>,
}

/// Run `git <args>` in `dir`, returning stdout. Non-zero exit -> [`CasError::Git`].
pub(crate) async fn git(dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    git_with(dir, args, &[], None).await
}

/// [`git`] with more environment and something to read.
pub(crate) async fn git_with(
    dir: &Path,
    args: &[&str],
    env: &[(&str, &str)],
    stdin: Option<Vec<u8>>,
) -> Result<Vec<u8>> {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "core.quotepath=off",
            "-c",
            "status.relativePaths=false",
        ])
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C")
        .envs(env.iter().copied())
        .kill_on_drop(true)
        .stdin(match stdin {
            Some(_) => Stdio::piped(),
            None => Stdio::null(),
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let pipe = child.stdin.take();
    let feed = async move {
        if let (Some(mut pipe), Some(data)) = (pipe, stdin) {
            // A failed write means git exited early: its stderr says why.
            let _ = pipe.write_all(&data).await;
        }
    };
    let (_, out) = tokio::join!(feed, child.wait_with_output());
    let out = out?;
    if !out.status.success() {
        return Err(CasError::Git {
            cmd: format!("git {}", args.join(" ")),
            stderr: String::from_utf8_lossy(&out.stderr).trim().to_owned(),
        });
    }
    Ok(out.stdout)
}

/// Run `git status --porcelain -z -uall` + `git rev-parse HEAD` in `worktree`.
pub async fn dirty_tree(worktree: &Path) -> Result<DirtyTree> {
    // Unborn `HEAD` (repo without commits): base_commit is `""` and every file is
    // reported as added/untracked by `git status`, so the snapshot is still complete.
    let head_commit = match git(
        worktree,
        &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
    )
    .await
    {
        Ok(head) => String::from_utf8_lossy(&head).trim().to_owned(),
        Err(_) => {
            git(worktree, &["rev-parse", "--git-dir"]).await?;
            String::new()
        }
    };
    let status = git(
        worktree,
        &[
            "status",
            "--porcelain",
            "-z",
            "-uall",
            "--ignore-submodules=all",
        ],
    )
    .await?;
    let Parsed {
        changed,
        mut deleted,
        unmerged,
    } = parse_porcelain_z(&status);
    let mut kept = Vec::with_capacity(changed.len() + unmerged.len());
    for p in changed {
        if on_disk(worktree, &p).await {
            kept.push(p);
        }
    }
    for p in &unmerged {
        match on_disk(worktree, p).await {
            true => kept.push(p.clone()),
            false => deleted.push(p.clone()),
        }
    }
    Ok(DirtyTree {
        head_commit,
        changed: kept,
        deleted,
        unmerged,
    })
}

async fn on_disk(worktree: &Path, p: &str) -> bool {
    tokio::fs::symlink_metadata(worktree.join(p))
        .await
        .is_ok_and(|m| m.is_file() || m.file_type().is_symlink())
}

/// Ignored files (not directories) in `worktree`, as reported by
/// `git ls-files --others --ignored --exclude-standard --directory -z`. Wholly ignored
/// directories (e.g. `target/`, `node_modules/`) are collapsed by git and skipped here, so
/// this stays cheap on big trees.
pub async fn ignored_files(worktree: &Path) -> Result<Vec<String>> {
    let out = git(
        worktree,
        &[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "-z",
        ],
    )
    .await?;
    Ok(out
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty() && !s.ends_with(b"/"))
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect())
}

/// Each list is sorted and deduplicated.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Parsed {
    pub changed: Vec<String>,
    pub deleted: Vec<String>,
    pub unmerged: Vec<String>,
}

/// Pure parser for `git status --porcelain -z -uall` output (v1 format).
pub fn parse_porcelain_z(output: &[u8]) -> Parsed {
    let mut changed = BTreeSet::new();
    let mut deleted = BTreeSet::new();
    let mut unmerged = BTreeSet::new();
    let mut fields = output.split(|b| *b == 0).filter(|f| !f.is_empty());
    while let Some(entry) = fields.next() {
        if entry.len() < 4 || entry[2] != b' ' {
            // Malformed; skip defensively.
            continue;
        }
        let (x, y) = (entry[0], entry[1]);
        let path = String::from_utf8_lossy(&entry[3..]).into_owned();
        let is_rename_or_copy = matches!(x, b'R' | b'C') || matches!(y, b'R' | b'C');
        // With -z, renames/copies are followed by the source path as a separate field.
        let orig = if is_rename_or_copy {
            fields
                .next()
                .map(|f| String::from_utf8_lossy(f).into_owned())
        } else {
            None
        };
        match (x, y) {
            (b'?', b'?') => {
                changed.insert(path);
            }
            (b'!', b'!') => {}
            (b'U', _) | (_, b'U') | (b'A', b'A') | (b'D', b'D') => {
                unmerged.insert(path);
            }
            _ if is_rename_or_copy => {
                if y == b'D' {
                    // Renamed/copied in index, then destination deleted from worktree.
                } else {
                    changed.insert(path);
                }
                if (x == b'R' || y == b'R')
                    && let Some(o) = orig
                {
                    deleted.insert(o);
                }
            }
            (b'A', b'D') => {}
            _ if x == b'D' || y == b'D' => {
                deleted.insert(path);
            }
            _ => {
                changed.insert(path);
            }
        }
    }
    let deleted = deleted
        .into_iter()
        .filter(|p| !changed.contains(p))
        .collect();
    Parsed {
        changed: changed.into_iter().collect(),
        deleted,
        unmerged: unmerged.into_iter().collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn z(entries: &[&str]) -> Vec<u8> {
        let mut v = Vec::new();
        for e in entries {
            v.extend_from_slice(e.as_bytes());
            v.push(0);
        }
        v
    }

    fn parse(entries: &[&str]) -> (Vec<String>, Vec<String>) {
        let p = parse_porcelain_z(&z(entries));
        (p.changed, p.deleted)
    }

    #[test]
    fn parses_all_status_kinds() {
        let out = z(&[
            " M src/mod.rs",
            "M  staged.rs",
            "MM both.rs",
            "A  added.rs",
            "AM added_mod.rs",
            "AD added_then_gone.rs",
            " D wt_deleted.rs",
            "D  idx_deleted.rs",
            "R  new_name.rs",
            "old_name.rs",
            "RM renamed_mod.rs",
            "renamed_src.rs",
            "C  copy.rs",
            "copy_src.rs",
            " T typechange",
            "UU conflict.rs",
            "AA both_added.rs",
            "DU we_deleted.rs",
            "UD they_deleted.rs",
            "DD both_renamed.rs",
            "?? untracked dir/with space.txt",
            "!! ignored.log",
        ]);
        let Parsed {
            changed,
            deleted,
            unmerged,
        } = parse_porcelain_z(&out);
        assert_eq!(
            unmerged,
            [
                "both_added.rs",
                "both_renamed.rs",
                "conflict.rs",
                "they_deleted.rs",
                "we_deleted.rs"
            ]
        );
        assert_eq!(
            changed,
            vec![
                "added.rs".to_string(),
                "added_mod.rs".into(),
                "both.rs".into(),
                "copy.rs".into(),
                "new_name.rs".into(),
                "renamed_mod.rs".into(),
                "src/mod.rs".into(),
                "staged.rs".into(),
                "typechange".into(),
                "untracked dir/with space.txt".into(),
            ]
        );
        assert_eq!(
            deleted,
            vec![
                "idx_deleted.rs".to_string(),
                "old_name.rs".into(),
                "renamed_src.rs".into(),
                "wt_deleted.rs".into(),
            ]
        );
    }

    #[test]
    fn rename_then_dest_deleted() {
        let (c, d) = parse(&["RD new.rs", "old.rs"]);
        assert!(c.is_empty());
        assert_eq!(d, vec!["old.rs".to_string()]);
    }

    #[test]
    fn rm_cached_then_untracked_stays_changed() {
        let (c, d) = parse(&["D  f.txt", "?? f.txt"]);
        assert_eq!(c, vec!["f.txt".to_string()]);
        assert!(d.is_empty());
    }

    #[test]
    fn empty_and_malformed() {
        assert_eq!(parse_porcelain_z(b""), Parsed::default());
        let (c, d) = parse(&["x", " M ok.rs"]);
        assert_eq!(c, vec!["ok.rs".to_string()]);
        assert!(d.is_empty());
    }

    #[test]
    fn unicode_and_newline_paths_survive() {
        let mut out = b"?? weird\nname.txt\0".to_vec();
        out.extend_from_slice(" M café.rs\0".as_bytes());
        let c = parse_porcelain_z(&out).changed;
        assert_eq!(c, vec!["café.rs".to_string(), "weird\nname.txt".into()]);
    }
}
