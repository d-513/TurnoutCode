//! Thin wrapper over the system `git` binary (`tokio::process`). OWNER: W4.

use anyhow::Context;
use std::path::Path;
use tokio::process::Command;
use turnout_cas::unfinished::{self, Op};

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
    // Messages in English: the retry below reads one.
    cmd.env("LC_MESSAGES", "C").env_remove("LANGUAGE");
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.stdin(std::process::Stdio::null());
    let mut tries = 0;
    let out = loop {
        let out = cmd
            .output()
            .await
            .with_context(|| format!("spawning git {}", args.join(" ")))?;
        // Two writers of one repository's config (a chat starting while its branch's upstream is
        // set, say): git doesn't wait for the other, so do it here.
        if !out.status.success()
            && tries < 20
            && String::from_utf8_lossy(&out.stderr).contains("could not lock config file")
        {
            tries += 1;
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            continue;
        }
        break out;
    };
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

/// Checked-out branch; `None` on a detached `HEAD`.
pub async fn current_branch(dir: &Path) -> Option<String> {
    git(dir, &["symbolic-ref", "--quiet", "--short", "HEAD"])
        .await
        .ok()
        .filter(|b| !b.is_empty())
}

/// The operation that was started in this worktree and not completed.
pub async fn unfinished(dir: &Path) -> Option<Op> {
    unfinished::current(dir).await.ok().flatten()
}

/// Git has to be left alone in that folder until somebody has sorted it out there.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Unfinished(pub String);

/// At most this many paths are listed in a message.
const LISTED: usize = 20;

pub fn list_paths(paths: &[String]) -> String {
    let mut s = paths[..paths.len().min(LISTED)].join(", ");
    if paths.len() > LISTED {
        s.push_str(&format!(" and {} more", paths.len() - LISTED));
    }
    s
}

/// Whoever commits here without having a name in Git.
pub async fn identity(dir: &Path) -> &'static [&'static str] {
    match git(dir, &["config", "user.email"]).await {
        Ok(_) => &[],
        Err(_) => &[
            "-c",
            "user.name=Turnout",
            "-c",
            "user.email=turnout@localhost",
        ],
    }
}

/// `git add` those of `paths` (files or folders) that were in conflict and have no markers any
/// more: somebody has resolved them without Git knowing.
pub async fn mark_resolved(dir: &Path, paths: &[String]) -> anyhow::Result<()> {
    let args = ["diff", "--name-only", "--diff-filter=U", "-z", "--"];
    let spec: Vec<_> = paths.iter().map(|p| format!(":(literal){p}")).collect();
    let args = [
        &args[..],
        &spec.iter().map(String::as_str).collect::<Vec<_>>(),
    ]
    .concat();
    let found = git(dir, &args).await?;
    for f in found.split('\0').filter(|f| !f.is_empty()) {
        let text = tokio::fs::read(dir.join(f)).await.unwrap_or_default();
        if !unfinished::has_markers(&text) {
            let f = format!(":(literal){f}");
            git(dir, &["add", "--all", "--", &f]).await?;
        }
    }
    Ok(())
}

/// Commit everything in the worktree (unsigned, hooks skipped: nobody is there to answer a
/// prompt) and return the tip of `branch`. Clean worktree: no commit. A merge whose conflicts are
/// all resolved is concluded, with both parents. Refuses ([`Unfinished`]) as long as there are
/// conflicts or another operation is going on, and if there are changes on another branch, where
/// a commit would record the wrong thing.
pub async fn commit_all(dir: &Path, branch: &str, message: &str) -> anyhow::Result<String> {
    let op = unfinished(dir).await;
    let left = unfinished::unresolved(dir).await?;
    if !left.is_empty() {
        let what = op.map_or_else(String::new, |op| {
            format!("a {op} is not finished on {branch}: ")
        });
        return Err(Unfinished(format!(
            "{what}there are unresolved conflicts in {}. Resolve them{} first",
            list_paths(&left),
            if op.is_some() { " or abort it" } else { "" }
        ))
        .into());
    }
    if let Some(op) = op.filter(|op| !matches!(op, Op::Merge | Op::Bisect)) {
        return Err(Unfinished(format!(
            "a {op} is not finished on {branch}. Finish or abort it first"
        ))
        .into());
    }
    let clean = is_clean(dir).await?;
    let on = current_branch(dir).await;
    if on.as_deref() != Some(branch) {
        anyhow::ensure!(
            clean,
            "{} is not on {branch} but on {}, and has uncommitted changes; commit them there first",
            dir.display(),
            on.as_deref().unwrap_or("a detached commit")
        );
        // What was done there belongs to that branch; this one has nothing left over.
        let tip = format!("refs/heads/{branch}^{{commit}}");
        return git(dir, &["rev-parse", "--verify", "--quiet", &tip]).await;
    }
    // Even if it changes no file, it is the commit that has both parents.
    let merging = op == Some(Op::Merge);
    if clean && !merging {
        return head_commit(dir).await;
    }
    git(dir, &["add", "--all"]).await?;
    if !merging && git_ok(dir, &["diff", "--cached", "--quiet"]).await {
        return head_commit(dir).await;
    }
    let mut message = message.to_owned();
    if merging {
        let prepared = std::fs::read_to_string(unfinished::git_dir(dir).join("MERGE_MSG"));
        message = unfinished::merge_message(&prepared.unwrap_or_default(), &message);
    }
    let mut args = vec!["-c", "commit.gpgsign=false"];
    args.extend(identity(dir).await);
    args.extend(["commit", "--quiet", "--no-verify", "-m", &message]);
    git(dir, &args).await?;
    head_commit(dir).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn commit_all_commits_everything_once() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        let w = |p: &str, c: &str| std::fs::write(d.join(p), c).unwrap();
        git(d, &["init", "-q", "-b", "feat"]).await.unwrap();
        for (k, v) in [("user.name", "Me"), ("user.email", "me@x")] {
            git(d, &["config", k, v]).await.unwrap();
        }
        w(".gitignore", "secret\n");
        w("a", "1\n");
        w("secret", "s");
        let first = commit_all(d, "feat", "first").await.unwrap();
        assert_eq!(
            git(d, &["log", "-1", "--format=%an %s"]).await.unwrap(),
            "Me first"
        );
        assert_eq!(git(d, &["ls-files"]).await.unwrap(), ".gitignore\na");
        assert_eq!(commit_all(d, "feat", "again").await.unwrap(), first);
        // Not the branch we were asked about: there is none, then one with nothing left.
        assert!(commit_all(d, "main", "x").await.is_err());
        git(d, &["branch", "idle"]).await.unwrap();
        assert_eq!(commit_all(d, "idle", "x").await.unwrap(), first);
        w("a", "2\n");
        let e = commit_all(d, "idle", "x").await.unwrap_err();
        assert!(e.to_string().contains("not on idle but on feat"), "{e}");
        w("a", "1\n");

        // An unfinished merge must not be committed with conflict markers in it.
        git(d, &["checkout", "-q", "-b", "other"]).await.unwrap();
        w("a", "other\n");
        commit_all(d, "other", "o").await.unwrap();
        git(d, &["checkout", "-q", "feat"]).await.unwrap();
        w("a", "feat\n");
        commit_all(d, "feat", "f").await.unwrap();
        assert!(git(d, &["merge", "other"]).await.is_err());
        let refused = async |why: &str| {
            let e = commit_all(d, "feat", "bad").await.unwrap_err();
            assert!(e.is::<Unfinished>() && e.to_string().contains(why), "{e}");
        };
        refused("a merge is not finished on feat: there are unresolved conflicts in a.").await;
        git(d, &["add", "a"]).await.unwrap();
        refused("unresolved conflicts in a.").await;
        // Resolved: it is a merge and stays one, even if it changes nothing.
        w("a", "feat\n");
        git(d, &["add", "a"]).await.unwrap();
        let tip = commit_all(d, "feat", "My work").await.unwrap();
        let log = ["log", "-1", "--format=%P|%B"];
        let (parents, message) = (
            git(d, &["rev-parse", "feat~1", "other"]).await.unwrap(),
            "Merge branch 'other' into feat\n\nMy work",
        );
        assert_eq!(
            git(d, &log).await.unwrap(),
            format!("{}|{message}", parents.replace('\n', " "))
        );
        assert_eq!(commit_all(d, "feat", "again").await.unwrap(), tip);

        // Others are for whoever started them.
        w("a", "x\n");
        commit_all(d, "feat", "x").await.unwrap();
        assert!(git(d, &["cherry-pick", "other"]).await.is_err());
        w("a", "y\n");
        git(d, &["add", "a"]).await.unwrap();
        refused("a cherry-pick is not finished on feat").await;
    }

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
