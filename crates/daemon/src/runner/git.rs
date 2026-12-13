//! Thin wrapper over the system `git` binary (`tokio::process`). OWNER: W4.

use anyhow::Context;
use std::path::Path;
use tokio::process::Command;

/// Run `git <args>` in `dir`; returns trimmed stdout, errors with stderr on failure.
pub async fn git(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    git_env(dir, args, &[]).await
}

pub async fn git_env(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> anyhow::Result<String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir).args(args);
    // Never block on credential / editor prompts in a daemon.
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true");
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.stdin(std::process::Stdio::null());
    let out = cmd
        .output()
        .await
        .with_context(|| format!("spawning git {}", args.join(" ")))?;
    if !out.status.success() {
        anyhow::bail!(
            "git {} (in {}) failed: {}",
            args.join(" "),
            dir.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_owned())
}

/// `git <args>` succeeded?
pub async fn git_ok(dir: &Path, args: &[&str]) -> bool {
    git(dir, args).await.is_ok()
}

/// `HEAD` commit of `dir`, or `""` when `HEAD` is unborn (fresh / empty repo, orphan
/// branch). Only errors if `dir` is not a git checkout at all.
pub async fn head_commit(dir: &Path) -> anyhow::Result<String> {
    match git(dir, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]).await {
        Ok(sha) => Ok(sha),
        Err(_) => {
            git(dir, &["rev-parse", "--git-dir"]).await?;
            Ok(String::new())
        }
    }
}

/// `HEAD` points at an unborn branch (no commits yet).
pub async fn is_unborn(dir: &Path) -> bool {
    !git_ok(dir, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]).await
}

pub async fn is_clean(dir: &Path) -> anyhow::Result<bool> {
    Ok(git(dir, &["status", "--porcelain"]).await?.is_empty())
}

/// `(files_changed, lines_added, lines_deleted, stat)` of the working tree vs `HEAD`.
/// Untracked (new, non-ignored) files count as changed with all their lines added and get
/// a ` <path> (new) | N +` line appended to the `--stat` text. Works on an unborn `HEAD`
/// (the `git diff HEAD` parts are then empty).
pub async fn diff_stats(dir: &Path) -> anyhow::Result<(i64, i64, i64, String)> {
    let numstat = git(dir, &["diff", "HEAD", "--numstat"])
        .await
        .unwrap_or_default();
    let (mut files, mut add, mut del) = (0i64, 0i64, 0i64);
    for line in numstat.lines() {
        let mut it = line.split('\t');
        let a = it.next().unwrap_or("-");
        let d = it.next().unwrap_or("-");
        files += 1;
        add += a.parse::<i64>().unwrap_or(0);
        del += d.parse::<i64>().unwrap_or(0);
    }
    let mut stat = git(dir, &["diff", "HEAD", "--stat"])
        .await
        .unwrap_or_default();
    // New (untracked) files: every line counts as added; binary / huge files as 0.
    let untracked = git(dir, &["ls-files", "--others", "--exclude-standard"])
        .await
        .unwrap_or_default();
    let mut new_lines = Vec::new();
    for path in untracked.lines().filter(|l| !l.is_empty()) {
        files += 1;
        let n = match tokio::fs::metadata(dir.join(path)).await {
            Ok(m) if m.is_file() && m.len() <= 4 * 1024 * 1024 => {
                match tokio::fs::read(dir.join(path)).await {
                    Ok(b) if !b.contains(&0) => {
                        let nl = b.iter().filter(|&&c| c == b'\n').count();
                        (nl + usize::from(!b.is_empty() && !b.ends_with(b"\n"))) as i64
                    }
                    _ => 0,
                }
            }
            _ => 0,
        };
        add += n;
        new_lines.push(format!(" {path} (new) | {n} +"));
    }
    if !new_lines.is_empty() {
        if !stat.is_empty() {
            stat.push('\n');
        }
        stat.push_str(&new_lines.join("\n"));
    }
    Ok((files, add, del, stat))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn unborn_head_and_untracked_stats() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        git(d, &["init", "-q", "-b", "main"]).await.unwrap();
        assert_eq!(head_commit(d).await.unwrap(), "");
        assert!(is_unborn(d).await);
        tokio::fs::write(d.join("a.txt"), "one\ntwo\nthree")
            .await
            .unwrap();
        tokio::fs::write(d.join("bin"), [0u8, 1, 2]).await.unwrap();
        let (files, add, del, stat) = diff_stats(d).await.unwrap();
        assert_eq!((files, add, del), (2, 3, 0));
        assert!(stat.contains("a.txt (new) | 3 +"), "{stat}");
        // Not a repo at all is still an error.
        let not_repo = tempfile::tempdir().unwrap();
        assert!(head_commit(not_repo.path()).await.is_err());
    }
}
