//! Git hosts ("forges"): GitHub, GitLab, Gitea/Forgejo behind one trait, [`Forge`].
//!
//! * [`origin`]: which host and repository an origin URL is ([`origin::locate`]).
//! * [`hosts`]: accounts per host (`git_hosts`, Settings → Hub → Git hosts), and the Hub's
//!   own `git` logging in with them.
//! * [`sync`]: the poll loop. Per project and tick: pull requests (ETag or body hash; unchanged
//!   = nothing else to do for the list), checks per open PR head, review threads when a PR moved,
//!   branches as the cheap "fetch?" signal; then [`crate::branches::refresh`]. Emits `PrUpdated`.
//! * [`actions`]: push and open a PR, "address reviews", "fix CI".
//!
//! An origin on a host nobody configured and nobody knows is plain Git: fetched and pushed,
//! no pull requests.

pub mod actions;
pub mod gitea;
pub mod github;
pub mod gitlab;
pub mod hosts;
mod http;
pub mod origin;
pub mod sync;

use crate::state::AppState;
use std::sync::Arc;
use turnout_protocol::{
    ids::UserId,
    model::{ForgeKind, PrState, Project},
};

pub use actions::{address_reviews_context, draft_pr, fix_ci_context, push_and_open_pr};
pub use sync::{ForgeSync, spawn_sync};

/// A repository on its host: `owner/repo` (GitHub, Gitea) or `group/sub/repo` (GitLab).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RepoRef {
    pub path: String,
}

impl std::fmt::Display for RepoRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.path)
    }
}

/// Result of a conditional GET.
#[derive(Clone, Debug, PartialEq)]
pub enum Conditional<T> {
    /// Same as last time (HTTP 304, or the same body).
    NotModified,
    Modified {
        etag: Option<String>,
        value: T,
    },
}

impl<T> Conditional<T> {
    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> Conditional<U> {
        match self {
            Conditional::NotModified => Conditional::NotModified,
            Conditional::Modified { etag, value } => Conditional::Modified {
                etag,
                value: f(value),
            },
        }
    }
}

/// A pull request (GitLab: merge request), the same on every forge.
#[derive(Clone, Debug, PartialEq)]
pub struct Pull {
    /// GitLab: the `iid`, the number people see.
    pub number: i64,
    pub title: String,
    pub state: PrState,
    pub head_ref: String,
    pub head_sha: String,
    pub base_ref: String,
    pub url: String,
    /// Moves with new reviews, comments and pushes; compared, never parsed.
    pub updated_at: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckState {
    Pending,
    Running,
    Passed,
    Failed,
    Cancelled,
    /// Skipped, allowed to fail, neutral: doesn't count.
    Neutral,
}

impl From<CheckState> for turnout_protocol::api::CommitCiState {
    fn from(s: CheckState) -> Self {
        match s {
            CheckState::Pending => Self::Pending,
            CheckState::Running => Self::Running,
            CheckState::Passed => Self::Passed,
            CheckState::Failed => Self::Failed,
            CheckState::Cancelled => Self::Cancelled,
            CheckState::Neutral => Self::Neutral,
        }
    }
}

/// One CI job, check run, pipeline or status of a commit.
#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    /// GitHub: check run (= Actions job) or status id; GitLab: job or pipeline id; Gitea: status.
    pub id: i64,
    pub name: String,
    pub state: CheckState,
    /// The forge's own word for it (`failure`, `failed`, `in_progress`, `canceled`, …).
    pub result: String,
    pub url: Option<String>,
    pub title: Option<String>,
    pub summary: Option<String>,
    /// RFC 3339 timestamp when the check started, if reported by the forge.
    pub started_at: Option<String>,
    /// RFC 3339 timestamp when the check finished, if reported by the forge.
    pub finished_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ReviewComment {
    pub author: String,
    pub body: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ReviewThread {
    pub resolved: bool,
    pub outdated: bool,
    pub path: Option<String>,
    pub line: Option<i64>,
    pub comments: Vec<ReviewComment>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NewPull {
    pub title: String,
    pub body: String,
    pub head: String,
    pub base: String,
    pub draft: bool,
}

#[async_trait::async_trait]
pub trait Forge: Send + Sync + 'static {
    fn kind(&self) -> ForgeKind;
    /// The token's user name.
    async fn whoami(&self) -> anyhow::Result<String>;
    /// Most recently updated pull requests, any state.
    async fn list_pulls(
        &self,
        repo: &RepoRef,
        etag: Option<&str>,
    ) -> anyhow::Result<Conditional<Vec<Pull>>>;
    async fn get_pull(&self, repo: &RepoRef, number: i64) -> anyhow::Result<Pull>;
    /// CI of a commit.
    async fn checks(
        &self,
        repo: &RepoRef,
        sha: &str,
        etag: Option<&str>,
    ) -> anyhow::Result<Conditional<Vec<Check>>>;
    /// Branch names; only used to notice a change.
    async fn list_branches(
        &self,
        repo: &RepoRef,
        etag: Option<&str>,
    ) -> anyhow::Result<Conditional<Vec<String>>>;
    async fn review_threads(
        &self,
        repo: &RepoRef,
        number: i64,
    ) -> anyhow::Result<Vec<ReviewThread>>;
    async fn create_pull(&self, repo: &RepoRef, pull: &NewPull) -> anyhow::Result<Pull>;
    /// Plain-text log of a failed job.
    async fn job_log(&self, repo: &RepoRef, check: &Check) -> anyhow::Result<String>;
}

/// API client for a host.
pub fn client(kind: ForgeKind, web: &str, token: &str) -> anyhow::Result<Arc<dyn Forge>> {
    Ok(match kind {
        ForgeKind::Github => Arc::new(github::Github::new(web, token)?),
        ForgeKind::Gitlab => Arc::new(gitlab::Gitlab::new(web, token)?),
        ForgeKind::Gitea => Arc::new(gitea::Gitea::new(web, token)?),
    })
}

/// Turn "pull request" into what the forge calls it.
pub fn pr_word(kind: ForgeKind) -> (&'static str, &'static str) {
    match kind {
        ForgeKind::Gitlab => ("merge request", "MR"),
        ForgeKind::Github | ForgeKind::Gitea => ("pull request", "PR"),
    }
}

/// How a PR is referred to: `PR #12`, `MR !12`.
pub fn pr_ref(kind: ForgeKind, number: i64) -> String {
    match kind {
        ForgeKind::Gitlab => format!("MR !{number}"),
        ForgeKind::Github | ForgeKind::Gitea => format!("PR #{number}"),
    }
}

/// Where a project's origin lives. `client` is `None` without a token for that host.
pub struct ProjectForge {
    pub kind: ForgeKind,
    pub repo: RepoRef,
    pub client: Option<Arc<dyn Forge>>,
}

/// Fill in [`Project::forge`], which depends on `owner`'s configured Git hosts.
pub async fn annotate(
    state: &AppState,
    owner: UserId,
    projects: &mut [Project],
) -> anyhow::Result<()> {
    let accounts = hosts::accounts(state, owner).await?;
    for p in projects {
        let url = p.origin_url.as_deref().unwrap_or_default();
        p.forge = origin::locate(url, &accounts).map(|(l, _)| l.kind);
    }
    Ok(())
}

/// The forge of a project's origin, with a client when `owner` has a token for that host.
pub async fn for_project(
    state: &AppState,
    owner: UserId,
    p: &Project,
) -> anyhow::Result<Option<ProjectForge>> {
    let accounts = hosts::accounts(state, owner).await?;
    Ok(resolve(p.origin_url.as_deref(), &accounts))
}

pub fn resolve(origin_url: Option<&str>, accounts: &[hosts::Account]) -> Option<ProjectForge> {
    let (located, account) = origin::locate(origin_url?, accounts)?;
    let client = account.and_then(|a| a.token.as_deref()).and_then(|t| {
        match client(located.kind, &located.web, t) {
            Ok(c) => Some(c),
            Err(e) => {
                tracing::error!(error = %e, "can't make a client for a Git host");
                None
            }
        }
    });
    Some(ProjectForge {
        kind: located.kind,
        repo: located.repo,
        client,
    })
}

#[cfg(test)]
mod tests;
