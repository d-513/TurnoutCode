//! History that is not only added to: undo points, what the Hub last saw on origin, and putting
//! commits on top of other ones without a checkout.

use super::{RepoStore, check_branch};
use std::collections::BTreeMap;
use turnout_protocol::{api::CommitInfo, ids::ProjectId};

/// `refs/turnout/undo/<branch>/<ms>`: where a branch was before it moved other than forward.
pub const UNDO_REFS: &str = "refs/turnout/undo/";
/// `refs/turnout/seen/<branch>`: origin's branch as the Hub last agreed with it. If origin no
/// longer contains it, its history was rewritten there.
pub const SEEN_REFS: &str = "refs/turnout/seen/";

pub fn undo_ref(branch: &str, at: i64) -> String {
    format!("{UNDO_REFS}{branch}/{at}")
}

impl RepoStore {
    /// `git rev-list --count <args>`.
    pub async fn count(&self, project_id: ProjectId, args: &[&str]) -> anyhow::Result<u32> {
        let mut all = vec!["rev-list", "--count"];
        all.extend(args);
        Ok(self.git(project_id, &all).await?.parse()?)
    }

    /// One commit, with its first line and author.
    pub async fn commit_info(
        &self,
        project_id: ProjectId,
        sha: &str,
    ) -> anyhow::Result<Option<CommitInfo>> {
        if self.rev_parse(project_id, sha).await?.is_none() {
            return Ok(None);
        }
        Ok(self.log(project_id, sha, 0, 1).await?.pop())
    }

    pub async fn seen(
        &self,
        project_id: ProjectId,
        branch: &str,
    ) -> anyhow::Result<Option<String>> {
        check_branch(branch)?;
        self.rev_parse(project_id, &format!("{SEEN_REFS}{branch}"))
            .await
    }

    pub async fn all_seen(
        &self,
        project_id: ProjectId,
    ) -> anyhow::Result<BTreeMap<String, String>> {
        self.list_refs(project_id, SEEN_REFS).await
    }

    pub async fn set_seen(
        &self,
        project_id: ProjectId,
        branch: &str,
        sha: &str,
    ) -> anyhow::Result<()> {
        check_branch(branch)?;
        self.set_ref(project_id, &format!("{SEEN_REFS}{branch}"), sha)
            .await
    }

    /// The common ancestor of two commits, if they have one.
    pub async fn merge_base(
        &self,
        project_id: ProjectId,
        a: &str,
        b: &str,
    ) -> anyhow::Result<Option<String>> {
        self.git_opt(project_id, &["merge-base", a, b]).await
    }

    /// The commits of `tip` that were never on origin, oldest first: in neither `origin` nor
    /// `seen`, and no commit of origin's makes the same change. Merges are left out, as
    /// `git rebase` does.
    pub async fn never_on_origin(
        &self,
        project_id: ProjectId,
        tip: &str,
        origin: &str,
        seen: Option<&str>,
    ) -> anyhow::Result<Vec<String>> {
        let range = format!("{origin}...{tip}");
        let not_seen = seen.map(|s| format!("^{s}"));
        let mut args = vec![
            "rev-list",
            "--reverse",
            "--topo-order",
            "--no-merges",
            "--cherry-pick",
            "--right-only",
            &range,
        ];
        args.extend(not_seen.as_deref());
        let out = self.git(project_id, &args).await?;
        Ok(out.lines().map(str::to_owned).collect())
    }
}
