//! Reviewers change nothing. Their session runs in the agent's plan mode, write requests are
//! refused (`acp.rs`), and what a reviewer changed anyway is put back after its turn: the folder
//! is noted when its turn begins and compared when it ends.

use std::path::Path;

use turnout_cas::BlobStore;
use turnout_protocol::cas::CasManifest;
use turnout_protocol::config::RepoConfig;

use super::git::{self, git};

/// A folder as a reviewer found it.
#[derive(Clone, Debug)]
pub struct Before {
    head: String,
    branch: Option<String>,
    tree: CasManifest,
}

/// What a write request is about, from the ACP tool call's `kind`.
pub fn writes(kind: Option<&str>) -> bool {
    matches!(kind, Some("edit" | "delete" | "move"))
}

async fn state(dir: &Path, store: &BlobStore, cfg: &RepoConfig) -> anyhow::Result<Before> {
    let branch = git::current_branch(dir).await;
    let snap = turnout_cas::snapshot::snapshot_worktree(
        dir,
        store,
        branch.as_deref().unwrap_or(""),
        0,
        cfg,
    )
    .await?;
    Ok(Before {
        head: git::head_commit(dir).await?,
        branch,
        tree: snap.manifest,
    })
}

/// Note the folder before a reviewer's turn.
pub async fn note(dir: &Path, store: &BlobStore) -> anyhow::Result<Before> {
    let cfg = super::workspace::load_repo_config(dir)
        .await
        .unwrap_or_default();
    state(dir, store, &cfg).await
}

fn same(a: &Before, b: &Before) -> bool {
    a.head == b.head
        && a.branch == b.branch
        && a.tree.files == b.tree.files
        && a.tree.deleted == b.tree.deleted
        && a.tree.env_files == b.tree.env_files
        && a.tree.modes == b.tree.modes
}

/// After a reviewer's turn: put the folder back as it was. `Some(what)`: it had changed.
pub async fn put_back(
    dir: &Path,
    store: &BlobStore,
    before: &Before,
) -> anyhow::Result<Option<String>> {
    let cfg = super::workspace::load_repo_config(dir)
        .await
        .unwrap_or_default();
    let now = state(dir, store, &cfg).await?;
    if same(before, &now) {
        return Ok(None);
    }
    let mut what = Vec::new();
    if now.head != before.head {
        what.push(format!(
            "moved the branch to {}",
            &now.head[..now.head.len().min(7)]
        ));
    }
    let changed: Vec<&String> = now
        .tree
        .files
        .keys()
        .chain(now.tree.deleted.iter())
        .chain(before.tree.files.keys())
        .chain(before.tree.deleted.iter())
        .filter(|p| {
            now.tree.files.get(*p) != before.tree.files.get(*p)
                || now.tree.deleted.contains(p) != before.tree.deleted.contains(p)
        })
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    if !changed.is_empty() {
        what.push(git::list_paths(
            &changed.into_iter().cloned().collect::<Vec<_>>(),
        ));
    }
    if let Some(b) = &before.branch
        && now.branch.as_ref() != Some(b)
    {
        git(dir, &["switch", "--discard-changes", b]).await?;
    }
    if !before.head.is_empty() {
        git(dir, &["reset", "--hard", &before.head]).await?;
    }
    // Not ignored files: builds and tests may have made those.
    git(dir, &["clean", "-fdq"]).await?;
    turnout_cas::hydrate::apply_manifest(dir, store, &before.tree).await?;
    Ok(Some(what.join("; ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::process::Command;

    async fn sh(dir: &Path, c: &str) {
        let ok = Command::new("sh")
            .arg("-c")
            .arg(c)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .await
            .unwrap()
            .success();
        assert!(ok, "{c}");
    }

    #[tokio::test]
    async fn what_a_reviewer_changed_is_put_back() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("w");
        std::fs::create_dir_all(&dir).unwrap();
        let store = BlobStore::open(tmp.path().join("blobs")).await.unwrap();
        let g = "git -c user.name=t -c user.email=t@t -c commit.gpgsign=false";
        sh(
            &dir,
            &format!(
                "git init -q -b main && echo a > a.txt && echo b > b.txt && \
                 echo target > .gitignore && {g} add -A && {g} commit -qm one && \
                 echo 'work in progress' >> a.txt && echo new > n.txt"
            ),
        )
        .await;
        let before = note(&dir, &store).await.unwrap();
        assert_eq!(put_back(&dir, &store, &before).await.unwrap(), None);

        // It edits, deletes, adds, commits, and builds (ignored).
        sh(
            &dir,
            &format!(
                "echo reviewer > a.txt && rm b.txt && echo x > x.txt && mkdir target && \
                 echo o > target/o && {g} commit -qam two"
            ),
        )
        .await;
        let what = put_back(&dir, &store, &before).await.unwrap().unwrap();
        assert!(what.contains("moved the branch"), "{what}");
        let read = |p: &str| std::fs::read_to_string(dir.join(p)).ok();
        assert_eq!(read("a.txt").as_deref(), Some("a\nwork in progress\n"));
        assert_eq!(read("b.txt").as_deref(), Some("b\n"));
        assert_eq!(read("n.txt").as_deref(), Some("new\n"));
        assert_eq!(read("x.txt"), None);
        assert_eq!(read("target/o").as_deref(), Some("o\n"));
        assert_eq!(git::head_commit(&dir).await.unwrap(), before.head);
    }
}
