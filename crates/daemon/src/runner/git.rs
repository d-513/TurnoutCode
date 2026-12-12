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

pub async fn head_commit(dir: &Path) -> anyhow::Result<String> {
    git(dir, &["rev-parse", "HEAD"]).await
}

pub async fn is_clean(dir: &Path) -> anyhow::Result<bool> {
    Ok(git(dir, &["status", "--porcelain"]).await?.is_empty())
}

/// `(files_changed, lines_added, lines_deleted, stat)` of the working tree vs `HEAD`
/// (including untracked files via intent-to-add-free `--no-index` is not attempted:
/// untracked files are counted as changed files only).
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
    let untracked = git(dir, &["ls-files", "--others", "--exclude-standard"])
        .await
        .unwrap_or_default();
    files += untracked.lines().filter(|l| !l.is_empty()).count() as i64;
    let stat = git(dir, &["diff", "HEAD", "--stat"])
        .await
        .unwrap_or_default();
    Ok((files, add, del, stat))
}
