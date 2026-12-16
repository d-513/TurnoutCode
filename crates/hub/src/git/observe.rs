//! Reading what moved a branch, for `crate::observe`.

use super::RepoStore;
use std::collections::HashSet;
use turnout_protocol::ids::ProjectId;

/// A commit on a branch's first-parent line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mainline {
    pub sha: String,
    pub parents: Vec<String>,
    /// Committer time, Unix ms.
    pub at: i64,
}

impl RepoStore {
    /// The commits along the first parents of `tip` that none of `not` has, oldest first, at
    /// most `max` (the newest ones).
    pub async fn mainline_since(
        &self,
        project_id: ProjectId,
        tip: &str,
        not: &[String],
        max: usize,
    ) -> anyhow::Result<Vec<Mainline>> {
        let max = format!("--max-count={max}");
        let mut args = vec![
            "log",
            "--first-parent",
            "--no-patch",
            "--no-show-signature",
            "--format=%H %ct %P",
            &max,
            tip,
        ];
        let not: Vec<String> = not.iter().map(|n| format!("^{n}")).collect();
        args.extend(not.iter().map(String::as_str));
        let out = self.git(project_id, &args).await?;
        let mut found: Vec<Mainline> = out
            .lines()
            .filter_map(|l| {
                let mut it = l.split_whitespace();
                let sha = it.next()?.to_owned();
                let at = it.next()?.parse::<i64>().ok()? * 1000;
                Some(Mainline {
                    sha,
                    at,
                    parents: it.map(str::to_owned).collect(),
                })
            })
            .collect();
        found.reverse();
        Ok(found)
    }

    /// Tips of branches (here and on origin) that `new` has and `was` hasn't.
    pub async fn tips_merged(
        &self,
        project_id: ProjectId,
        new: &str,
        was: Option<&str>,
    ) -> anyhow::Result<HashSet<String>> {
        let merged = format!("--merged={new}");
        let not = was.map(|w| format!("--no-merged={w}"));
        let mut args = vec!["for-each-ref", "--format=%(objectname)", &merged];
        args.extend(not.as_deref());
        args.extend(["refs/heads/", "refs/remotes/origin/"]);
        let out = self.git(project_id, &args).await?;
        Ok(out.lines().map(str::to_owned).collect())
    }
}
