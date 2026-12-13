//! GitHub "Always Pull" sync (blueprint §5). OWNER: W3.
//! ETag polling every `config.github_poll_secs` -> `github_prs`, `github_sync_state`;
//! `RepoStore::fetch_origin`; emits `ServerEvent::PrUpdated` / `OriginUpdated`. PR actions
//! (push & open, review comments, failing CI logs) are exposed as functions W2's API
//! handlers call.
//!
//! Per project and poll tick ([`GithubSync::sync_project`] + [`spawn_sync`]):
//! 1. `GET /pulls` with the cached ETag (304 = no PR list change, free of rate limit).
//! 2. For each open/draft PR: `GET /commits/<head>/check-runs` with a per-SHA ETag ->
//!    aggregated [`CiStatus`]; review threads (GraphQL) only when the PR's `updated_at`
//!    moved -> `unresolved_cnt`.
//! 3. Upsert changed rows in `github_prs` and emit `PrUpdated`.
//! 4. `GET /branches` with ETag; when modified (or for non-GitHub origins: every tick)
//!    `git fetch origin --prune`, emit `OriginUpdated` per moved branch and fast-forward
//!    unleased mirror heads.
//!
//! DB access uses runtime `sqlx::query` (no compile-time `DATABASE_URL` coupling).

pub mod client;

use crate::state::AppState;
pub use client::{
    Conditional, GhBranch, GhCheckRun, GhPull, GhReviewThread, GithubApi, HttpGithub, NewPull,
    RepoRef,
};
use sqlx::{Row, SqlitePool};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};
use tokio::sync::Mutex;
use turnout_protocol::{
    events::ServerEvent,
    ids::ProjectId,
    model::{CiStatus, GithubPr, PrState},
    now_ms,
};

/// Project columns the sync needs.
#[derive(Clone, Debug)]
pub struct SyncProject {
    pub id: ProjectId,
    pub origin_url: Option<String>,
    pub github: Option<RepoRef>,
    pub default_branch: String,
}

pub async fn load_projects(db: &SqlitePool) -> anyhow::Result<Vec<SyncProject>> {
    let rows = sqlx::query(
        "SELECT id, origin_url, github_owner, github_repo, default_branch FROM projects",
    )
    .fetch_all(db)
    .await?;
    rows.into_iter().map(project_from_row).collect()
}

pub async fn load_project(db: &SqlitePool, id: ProjectId) -> anyhow::Result<SyncProject> {
    let row = sqlx::query(
        "SELECT id, origin_url, github_owner, github_repo, default_branch FROM projects WHERE id = ?",
    )
    .bind(id.to_string())
    .fetch_one(db)
    .await?;
    project_from_row(row)
}

fn project_from_row(r: sqlx::sqlite::SqliteRow) -> anyhow::Result<SyncProject> {
    let id: String = r.try_get("id")?;
    let owner: Option<String> = r.try_get("github_owner")?;
    let repo: Option<String> = r.try_get("github_repo")?;
    let origin_url: Option<String> = r.try_get("origin_url")?;
    let github = match (owner, repo) {
        (Some(owner), Some(repo)) if !owner.is_empty() && !repo.is_empty() => {
            Some(RepoRef { owner, repo })
        }
        _ => origin_url.as_deref().and_then(parse_github_url),
    };
    Ok(SyncProject {
        id: id.parse()?,
        origin_url,
        github,
        default_branch: r.try_get("default_branch")?,
    })
}

/// `https://github.com/o/r(.git)`, `git@github.com:o/r(.git)`, `ssh://git@github.com/o/r`.
pub fn parse_github_url(url: &str) -> Option<RepoRef> {
    let rest = url
        .strip_prefix("https://github.com/")
        .or_else(|| url.strip_prefix("http://github.com/"))
        .or_else(|| url.strip_prefix("git@github.com:"))
        .or_else(|| url.strip_prefix("ssh://git@github.com/"))?;
    let rest = rest.trim_end_matches('/');
    let rest = rest.strip_suffix(".git").unwrap_or(rest);
    let (owner, repo) = rest.split_once('/')?;
    (!owner.is_empty() && !repo.is_empty() && !repo.contains('/')).then(|| RepoRef {
        owner: owner.into(),
        repo: repo.into(),
    })
}

/// PR state from GitHub fields.
pub fn pr_state(p: &GhPull) -> PrState {
    if p.merged {
        PrState::Merged
    } else if p.state == "closed" {
        PrState::Closed
    } else if p.draft {
        PrState::Draft
    } else {
        PrState::Open
    }
}

/// Aggregate check runs: any failure-like conclusion -> `Failure`; anything not completed
/// -> `Pending`; otherwise `Success`. No checks -> `None`.
pub fn aggregate_ci(runs: &[GhCheckRun]) -> Option<CiStatus> {
    if runs.is_empty() {
        return None;
    }
    if runs.iter().any(is_failed) {
        return Some(CiStatus::Failure);
    }
    if runs.iter().any(|r| r.status != "completed") {
        return Some(CiStatus::Pending);
    }
    Some(CiStatus::Success)
}

fn is_failed(r: &GhCheckRun) -> bool {
    matches!(
        r.conclusion.as_deref(),
        Some("failure" | "timed_out" | "cancelled" | "action_required" | "startup_failure")
    )
}

#[derive(Default)]
struct ProjectCache {
    pulls_etag: Option<String>,
    pulls: Vec<GhPull>,
    branches_etag: Option<String>,
    /// head sha -> (etag, aggregated status)
    checks: HashMap<String, (Option<String>, Option<CiStatus>)>,
    /// pr number -> (pr.updated_at seen, unresolved count)
    threads: HashMap<i64, (String, i64)>,
}

#[derive(Debug, Default, PartialEq)]
pub struct SyncReport {
    /// `GET /pulls` answered 304.
    pub pulls_not_modified: bool,
    /// Rows that changed (already written to `github_prs`).
    pub updated_prs: Vec<GithubPr>,
    /// `GET /branches` reported a change (caller should `git fetch origin`).
    pub branches_changed: bool,
}

/// Stateful (ETag-caching) GitHub poller. One per Hub.
pub struct GithubSync {
    client: Arc<dyn GithubApi>,
    cache: Mutex<HashMap<ProjectId, ProjectCache>>,
}

impl GithubSync {
    pub fn new(client: Arc<dyn GithubApi>) -> Self {
        Self {
            client,
            cache: Mutex::new(HashMap::new()),
        }
    }

    pub fn client(&self) -> &Arc<dyn GithubApi> {
        &self.client
    }

    /// Poll PRs, CI and branch refs for one GitHub project; persist changed PR rows.
    pub async fn sync_project(
        &self,
        db: &SqlitePool,
        project_id: ProjectId,
        repo: &RepoRef,
    ) -> anyhow::Result<SyncReport> {
        let mut caches = self.cache.lock().await;
        let cache = caches.entry(project_id).or_default();
        let mut report = SyncReport::default();

        // 1. PR list.
        match self
            .client
            .list_pulls(repo, cache.pulls_etag.as_deref())
            .await?
        {
            Conditional::NotModified => report.pulls_not_modified = true,
            Conditional::Modified { etag, value } => {
                cache.pulls_etag = etag;
                cache.pulls = value;
            }
        }

        // 2. CI + reviews per PR.
        let mut live_shas = HashSet::new();
        for pull in cache.pulls.clone() {
            let state = pr_state(&pull);
            let active = matches!(state, PrState::Open | PrState::Draft);
            let existing = get_pr(db, project_id, pull.number).await?;
            let mut ci_status = existing.as_ref().and_then(|p| p.ci_status);
            let mut unresolved = existing.as_ref().map(|p| p.unresolved_cnt).unwrap_or(0);
            if active {
                live_shas.insert(pull.head_sha.clone());
                let prev = cache.checks.get(&pull.head_sha).cloned();
                match self
                    .client
                    .list_check_runs(
                        repo,
                        &pull.head_sha,
                        prev.as_ref().and_then(|p| p.0.as_deref()),
                    )
                    .await
                {
                    Ok(Conditional::NotModified) => {
                        ci_status = prev.and_then(|p| p.1);
                    }
                    Ok(Conditional::Modified { etag, value }) => {
                        ci_status = aggregate_ci(&value);
                        cache
                            .checks
                            .insert(pull.head_sha.clone(), (etag, ci_status));
                    }
                    Err(e) => {
                        tracing::warn!(%repo, pr = pull.number, error = %e, "check-runs poll failed")
                    }
                }
                let seen = cache.threads.get(&pull.number);
                if let Some((_, cnt)) = seen.filter(|(at, _)| *at == pull.updated_at) {
                    unresolved = *cnt;
                } else {
                    match self.client.review_threads(repo, pull.number).await {
                        Ok(threads) => {
                            unresolved = threads.iter().filter(|t| !t.is_resolved).count() as i64;
                            cache
                                .threads
                                .insert(pull.number, (pull.updated_at.clone(), unresolved));
                        }
                        Err(e) => {
                            tracing::warn!(%repo, pr = pull.number, error = %e, "review threads poll failed")
                        }
                    }
                }
            }
            let row = GithubPr {
                project_id,
                pr_number: pull.number,
                branch: pull.head_ref.clone(),
                title: pull.title.clone(),
                state,
                ci_status,
                unresolved_cnt: unresolved,
                updated_at: existing.as_ref().map(|p| p.updated_at).unwrap_or(0),
            };
            let changed = existing.as_ref().is_none_or(|e| {
                (
                    e.branch.as_str(),
                    e.title.as_str(),
                    e.state,
                    e.ci_status,
                    e.unresolved_cnt,
                ) != (
                    row.branch.as_str(),
                    row.title.as_str(),
                    row.state,
                    row.ci_status,
                    row.unresolved_cnt,
                )
            });
            if changed {
                let row = GithubPr {
                    updated_at: now_ms(),
                    ..row
                };
                upsert_pr(db, &row).await?;
                report.updated_prs.push(row);
            }
        }
        cache.checks.retain(|sha, _| live_shas.contains(sha));

        // 3. Branch refs.
        match self
            .client
            .list_branches(repo, cache.branches_etag.as_deref())
            .await
        {
            Ok(Conditional::NotModified) => {}
            Ok(Conditional::Modified { etag, .. }) => {
                cache.branches_etag = etag;
                report.branches_changed = true;
            }
            Err(e) => {
                tracing::warn!(%repo, error = %e, "branches poll failed");
                report.branches_changed = true; // fall back to fetching
            }
        }

        sqlx::query(
            "INSERT INTO github_sync_state (project_id, pulls_etag, last_polled_at) VALUES (?, ?, ?)
             ON CONFLICT(project_id) DO UPDATE SET pulls_etag = excluded.pulls_etag,
                 last_polled_at = excluded.last_polled_at",
        )
        .bind(project_id.to_string())
        .bind(cache.pulls_etag.clone())
        .bind(now_ms())
        .execute(db)
        .await?;
        Ok(report)
    }
}

pub async fn get_pr(
    db: &SqlitePool,
    project_id: ProjectId,
    number: i64,
) -> anyhow::Result<Option<GithubPr>> {
    let row = sqlx::query(
        "SELECT branch, title, state, ci_status, unresolved_cnt, updated_at
         FROM github_prs WHERE project_id = ? AND pr_number = ?",
    )
    .bind(project_id.to_string())
    .bind(number)
    .fetch_optional(db)
    .await?;
    let Some(r) = row else { return Ok(None) };
    let state: String = r.try_get("state")?;
    let ci: Option<String> = r.try_get("ci_status")?;
    Ok(Some(GithubPr {
        project_id,
        pr_number: number,
        branch: r.try_get("branch")?,
        title: r.try_get("title")?,
        state: state.parse()?,
        ci_status: ci.map(|c| c.parse()).transpose()?,
        unresolved_cnt: r.try_get("unresolved_cnt")?,
        updated_at: r.try_get("updated_at")?,
    }))
}

pub async fn upsert_pr(db: &SqlitePool, pr: &GithubPr) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO github_prs (project_id, pr_number, branch, title, state, ci_status, unresolved_cnt, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(project_id, pr_number) DO UPDATE SET branch = excluded.branch,
             title = excluded.title, state = excluded.state, ci_status = excluded.ci_status,
             unresolved_cnt = excluded.unresolved_cnt, updated_at = excluded.updated_at",
    )
    .bind(pr.project_id.to_string())
    .bind(pr.pr_number)
    .bind(&pr.branch)
    .bind(&pr.title)
    .bind(pr.state.as_str())
    .bind(pr.ci_status.map(|c| c.as_str()))
    .bind(pr.unresolved_cnt)
    .bind(pr.updated_at)
    .execute(db)
    .await?;
    Ok(())
}

/// Branches with a lease holder: their mirror heads are never auto-fast-forwarded.
async fn leased_branches(
    db: &SqlitePool,
    project_id: ProjectId,
) -> anyhow::Result<HashSet<String>> {
    let rows = sqlx::query(
        "SELECT branch FROM branch_leases WHERE project_id = ? AND holder_node_id IS NOT NULL",
    )
    .bind(project_id.to_string())
    .fetch_all(db)
    .await?;
    rows.into_iter()
        .map(|r| r.try_get::<String, _>("branch").map_err(Into::into))
        .collect()
}

/// `git fetch origin`, emit `OriginUpdated`, fast-forward unleased heads.
pub async fn refresh_origin(
    state: &AppState,
    project: &SyncProject,
) -> anyhow::Result<Vec<(String, String)>> {
    if !state.repos.exists(project.id).await {
        state
            .repos
            .init_bare(project.id, project.origin_url.as_deref())
            .await?;
        state
            .repos
            .ensure_initial_commit(project.id, &project.default_branch)
            .await?;
    }
    let updated = state.repos.fetch_origin(project.id).await?;
    for (branch, head) in &updated {
        state.emit(ServerEvent::OriginUpdated {
            project_id: project.id,
            branch: branch.clone(),
            head: head.clone(),
        });
    }
    if !updated.is_empty() {
        let skip = leased_branches(&state.db, project.id).await?;
        state
            .repos
            .sync_heads_from_origin(project.id, &skip)
            .await?;
    }
    sqlx::query(
        "INSERT INTO github_sync_state (project_id, last_fetch_at) VALUES (?, ?)
         ON CONFLICT(project_id) DO UPDATE SET last_fetch_at = excluded.last_fetch_at",
    )
    .bind(project.id.to_string())
    .bind(now_ms())
    .execute(&state.db)
    .await?;
    Ok(updated)
}

/// Real client from config (`None` without `GITHUB_TOKEN`).
pub fn client_from_state(state: &AppState) -> Option<Arc<dyn GithubApi>> {
    let token = state
        .config
        .github_token
        .clone()
        .filter(|t| !t.is_empty())?;
    match HttpGithub::new(token) {
        Ok(c) => Some(Arc::new(c)),
        Err(e) => {
            tracing::error!(error = %e, "failed to build GitHub client");
            None
        }
    }
}

/// Background loop (spawned by `lib::run`). Without a token, origins are still fetched.
pub async fn spawn_sync(state: AppState) {
    state
        .repos
        .set_github_token(state.config.github_token.clone());
    let client = client_from_state(&state);
    if client.is_none() {
        tracing::info!("GITHUB_TOKEN not set; GitHub API sync disabled (origin fetch still runs)");
    }
    let sync = client.map(GithubSync::new);
    // The period is re-read every tick so `PATCH /settings` applies without a restart.
    loop {
        if let Err(e) = poll_once(&state, sync.as_ref()).await {
            tracing::warn!(error = %e, "GitHub sync tick failed");
        }
        let period = Duration::from_secs(crate::settings::github_poll_secs(&state).await);
        tokio::time::sleep(period).await;
    }
}

/// One sync pass over all projects.
pub async fn poll_once(state: &AppState, sync: Option<&GithubSync>) -> anyhow::Result<()> {
    for project in load_projects(&state.db).await? {
        if project.origin_url.is_none() && project.github.is_none() {
            continue;
        }
        let mut fetch = project.origin_url.is_some();
        if let (Some(sync), Some(repo)) = (sync, project.github.as_ref()) {
            match sync.sync_project(&state.db, project.id, repo).await {
                Ok(report) => {
                    for pr in report.updated_prs {
                        state.emit(ServerEvent::PrUpdated { pr });
                    }
                    fetch &= report.branches_changed;
                }
                Err(e) => {
                    tracing::warn!(project = %project.id, %repo, error = %e, "PR sync failed")
                }
            }
        }
        if fetch && let Err(e) = refresh_origin(state, &project).await {
            tracing::warn!(project = %project.id, error = %e, "origin fetch failed");
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------
// PR actions (called by W2's `POST /projects/{id}/prs/action`)
// ---------------------------------------------------------------------------------------

/// Draft a PR title/body from a block (blueprint §5 "auto-drafted from Block summary/diff").
pub fn draft_pr(
    block_title: &str,
    summary: Option<&str>,
    commits: &[String],
    diff_stat: &str,
) -> (String, String) {
    let title = commits
        .last()
        .filter(|_| block_title.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| block_title.trim().to_owned());
    let mut body = String::new();
    if let Some(s) = summary.filter(|s| !s.trim().is_empty()) {
        body.push_str(s.trim());
        body.push_str("\n\n");
    }
    if !commits.is_empty() {
        body.push_str("## Commits\n");
        for c in commits.iter().rev() {
            body.push_str(&format!("- {c}\n"));
        }
        body.push('\n');
    }
    if !diff_stat.trim().is_empty() {
        body.push_str("## Diff stat\n```\n");
        body.push_str(diff_stat.trim_end());
        body.push_str("\n```\n\n");
    }
    body.push_str("_Opened by Turnout Code._\n");
    (title, body)
}

/// **Push & Open PR**: push `branch` from the Hub mirror to `origin`, open a PR against
/// `base` (default branch if `None`), persist + emit it.
#[allow(clippy::too_many_arguments)]
pub async fn push_and_open_pr(
    state: &AppState,
    client: &dyn GithubApi,
    project_id: ProjectId,
    branch: &str,
    base: Option<&str>,
    title: &str,
    body: &str,
    draft: bool,
) -> anyhow::Result<(GithubPr, GhPull)> {
    let project = load_project(&state.db, project_id).await?;
    let repo = project
        .github
        .clone()
        .ok_or_else(|| anyhow::anyhow!("project has no GitHub repository"))?;
    state.repos.push_origin(project_id, branch).await?;
    let pull = client
        .create_pull(
            &repo,
            &NewPull {
                title: title.into(),
                body: body.into(),
                head: branch.into(),
                base: base.unwrap_or(&project.default_branch).into(),
                draft,
            },
        )
        .await?;
    let pr = GithubPr {
        project_id,
        pr_number: pull.number,
        branch: pull.head_ref.clone(),
        title: pull.title.clone(),
        state: pr_state(&pull),
        ci_status: None,
        unresolved_cnt: 0,
        updated_at: now_ms(),
    };
    upsert_pr(&state.db, &pr).await?;
    state.emit(ServerEvent::PrUpdated { pr: pr.clone() });
    Ok((pr, pull))
}

/// **Address Reviews**: prompt context listing unresolved (non-outdated first) inline
/// review threads. Returns `(pull, context_markdown)`.
pub async fn address_reviews_context(
    client: &dyn GithubApi,
    repo: &RepoRef,
    pr_number: i64,
) -> anyhow::Result<(GhPull, String)> {
    let pull = client.get_pull(repo, pr_number).await?;
    let mut threads: Vec<_> = client
        .review_threads(repo, pr_number)
        .await?
        .into_iter()
        .filter(|t| !t.is_resolved)
        .collect();
    threads.sort_by_key(|t| t.is_outdated);
    let mut out = format!(
        "Address the unresolved review comments on PR #{pr_number} \"{}\" ({}), branch `{}`.\n\
         Make the requested changes, then summarize what you changed per thread.\n\n",
        pull.title, pull.html_url, pull.head_ref
    );
    if threads.is_empty() {
        out.push_str("There are no unresolved review threads.\n");
    }
    for (i, t) in threads.iter().enumerate() {
        let loc = match (&t.path, t.line) {
            (Some(p), Some(l)) => format!("`{p}:{l}`"),
            (Some(p), None) => format!("`{p}`"),
            _ => "general".into(),
        };
        out.push_str(&format!(
            "### Thread {} — {loc}{}\n",
            i + 1,
            if t.is_outdated { " (outdated)" } else { "" }
        ));
        for c in &t.comments {
            out.push_str(&format!("**@{}**: {}\n\n", c.author, c.body.trim()));
        }
    }
    Ok((pull, out))
}

/// Max log lines kept per failing job in the Fix CI context.
pub const CI_LOG_TAIL_LINES: usize = 150;

/// **Fix CI**: prompt context with failing check runs and the tail of their Actions logs.
pub async fn fix_ci_context(
    client: &dyn GithubApi,
    repo: &RepoRef,
    pr_number: i64,
) -> anyhow::Result<(GhPull, String)> {
    let pull = client.get_pull(repo, pr_number).await?;
    let runs = match client.list_check_runs(repo, &pull.head_sha, None).await? {
        Conditional::Modified { value, .. } => value,
        Conditional::NotModified => vec![],
    };
    let failed: Vec<_> = runs.iter().filter(|r| is_failed(r)).collect();
    let mut out = format!(
        "CI is failing on PR #{pr_number} \"{}\" (branch `{}`, commit {}). \
         Find the root cause and fix it; run the failing checks locally if possible.\n\n",
        pull.title,
        pull.head_ref,
        &pull.head_sha[..pull.head_sha.len().min(12)]
    );
    if failed.is_empty() {
        out.push_str("No failing check runs were found.\n");
    }
    for r in failed {
        out.push_str(&format!(
            "## {} — {}\n",
            r.name,
            r.conclusion.as_deref().unwrap_or("unknown")
        ));
        if let Some(u) = &r.html_url {
            out.push_str(&format!("{u}\n"));
        }
        if let Some(t) = &r.output_title {
            out.push_str(&format!("{t}\n"));
        }
        if let Some(s) = r.output_summary.as_ref().filter(|s| !s.trim().is_empty()) {
            out.push_str(&format!("{}\n", s.trim()));
        }
        match client.job_logs(repo, r.id).await {
            Ok(log) => {
                out.push_str("```\n");
                out.push_str(&tail_lines(&log, CI_LOG_TAIL_LINES));
                out.push_str("\n```\n\n");
            }
            Err(e) => out.push_str(&format!("_(logs unavailable: {e})_\n\n")),
        }
    }
    Ok((pull, out))
}

fn tail_lines(s: &str, n: usize) -> String {
    let lines: Vec<&str> = s.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    /// Scripted mock: returns 304 whenever the caller's ETag equals the current one.
    #[derive(Default)]
    struct Mock {
        pulls: StdMutex<(String, Vec<GhPull>)>,
        checks: StdMutex<HashMap<String, (String, Vec<GhCheckRun>)>>,
        branches: StdMutex<(String, Vec<GhBranch>)>,
        threads: StdMutex<Vec<GhReviewThread>>,
        calls: StdMutex<Vec<String>>,
        created: StdMutex<Vec<NewPull>>,
    }

    impl Mock {
        fn log(&self, s: impl Into<String>) {
            self.calls.lock().unwrap().push(s.into());
        }
        fn take_calls(&self) -> Vec<String> {
            std::mem::take(&mut *self.calls.lock().unwrap())
        }
    }

    fn cond<T: Clone>(cur: &str, value: &T, etag: Option<&str>) -> Conditional<T> {
        if etag == Some(cur) {
            Conditional::NotModified
        } else {
            Conditional::Modified {
                etag: Some(cur.to_owned()),
                value: value.clone(),
            }
        }
    }

    #[async_trait::async_trait]
    impl GithubApi for Mock {
        async fn list_pulls(
            &self,
            _: &RepoRef,
            etag: Option<&str>,
        ) -> anyhow::Result<Conditional<Vec<GhPull>>> {
            let p = self.pulls.lock().unwrap();
            let r = cond(&p.0, &p.1, etag);
            self.log(format!(
                "pulls:{}",
                matches!(r, Conditional::NotModified) as u8
            ));
            Ok(r)
        }
        async fn get_pull(&self, _: &RepoRef, n: i64) -> anyhow::Result<GhPull> {
            self.pulls
                .lock()
                .unwrap()
                .1
                .iter()
                .find(|p| p.number == n)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("404"))
        }
        async fn list_check_runs(
            &self,
            _: &RepoRef,
            sha: &str,
            etag: Option<&str>,
        ) -> anyhow::Result<Conditional<Vec<GhCheckRun>>> {
            let c = self.checks.lock().unwrap();
            let (cur, v) = c.get(sha).cloned().unwrap_or_default();
            let r = cond(&cur, &v, etag);
            self.log(format!(
                "checks:{sha}:{}",
                matches!(r, Conditional::NotModified) as u8
            ));
            Ok(r)
        }
        async fn list_branches(
            &self,
            _: &RepoRef,
            etag: Option<&str>,
        ) -> anyhow::Result<Conditional<Vec<GhBranch>>> {
            let b = self.branches.lock().unwrap();
            let r = cond(&b.0, &b.1, etag);
            self.log(format!(
                "branches:{}",
                matches!(r, Conditional::NotModified) as u8
            ));
            Ok(r)
        }
        async fn review_threads(&self, _: &RepoRef, n: i64) -> anyhow::Result<Vec<GhReviewThread>> {
            self.log(format!("threads:{n}"));
            Ok(self.threads.lock().unwrap().clone())
        }
        async fn create_pull(&self, _: &RepoRef, pull: &NewPull) -> anyhow::Result<GhPull> {
            self.created.lock().unwrap().push(pull.clone());
            Ok(GhPull {
                number: 99,
                title: pull.title.clone(),
                state: "open".into(),
                draft: pull.draft,
                merged: false,
                head_ref: pull.head.clone(),
                head_sha: "c".repeat(40),
                base_ref: pull.base.clone(),
                html_url: "https://github.com/o/r/pull/99".into(),
                body: Some(pull.body.clone()),
                updated_at: "t0".into(),
            })
        }
        async fn job_logs(&self, _: &RepoRef, id: i64) -> anyhow::Result<String> {
            Ok((0..200)
                .map(|i| format!("job{id} line {i}"))
                .collect::<Vec<_>>()
                .join("\n"))
        }
    }

    fn pull(n: i64, sha: &str, updated: &str) -> GhPull {
        GhPull {
            number: n,
            title: format!("PR {n}"),
            state: "open".into(),
            draft: false,
            merged: false,
            head_ref: format!("feat/{n}"),
            head_sha: sha.into(),
            base_ref: "main".into(),
            html_url: format!("https://github.com/o/r/pull/{n}"),
            body: None,
            updated_at: updated.into(),
        }
    }

    fn run(id: i64, status: &str, conclusion: Option<&str>) -> GhCheckRun {
        GhCheckRun {
            id,
            name: format!("job-{id}"),
            status: status.into(),
            conclusion: conclusion.map(str::to_owned),
            html_url: None,
            output_title: Some("Tests failed".into()),
            output_summary: None,
        }
    }

    async fn db_with_project() -> (SqlitePool, ProjectId) {
        let db = crate::db::test_pool().await;
        let pid = ProjectId::new();
        sqlx::query(
            "INSERT INTO projects (id, name, bare_repo_path, origin_url, github_owner, github_repo, default_branch, created_at)
             VALUES (?, 'p', '/x', 'https://github.com/o/r.git', 'o', 'r', 'main', 0)",
        )
        .bind(pid.to_string())
        .execute(&db)
        .await
        .unwrap();
        (db, pid)
    }

    fn repo() -> RepoRef {
        RepoRef {
            owner: "o".into(),
            repo: "r".into(),
        }
    }

    #[test]
    fn url_and_state_helpers() {
        for u in [
            "https://github.com/o/r",
            "https://github.com/o/r.git",
            "git@github.com:o/r.git",
            "ssh://git@github.com/o/r",
        ] {
            assert_eq!(parse_github_url(u), Some(repo()), "{u}");
        }
        assert_eq!(parse_github_url("https://gitlab.com/o/r"), None);
        let mut p = pull(1, "a", "t");
        assert_eq!(pr_state(&p), PrState::Open);
        p.draft = true;
        assert_eq!(pr_state(&p), PrState::Draft);
        p.state = "closed".into();
        assert_eq!(pr_state(&p), PrState::Closed);
        p.merged = true;
        assert_eq!(pr_state(&p), PrState::Merged);
        assert_eq!(aggregate_ci(&[]), None);
        assert_eq!(
            aggregate_ci(&[
                run(1, "completed", Some("success")),
                run(2, "completed", Some("skipped"))
            ]),
            Some(CiStatus::Success)
        );
        assert_eq!(
            aggregate_ci(&[
                run(1, "completed", Some("success")),
                run(2, "in_progress", None)
            ]),
            Some(CiStatus::Pending)
        );
        assert_eq!(
            aggregate_ci(&[
                run(1, "completed", Some("timed_out")),
                run(2, "queued", None)
            ]),
            Some(CiStatus::Failure)
        );
        let (t, b) = draft_pr(
            "Add auth",
            Some("Adds login."),
            &["c1".into(), "c2".into()],
            " a.rs | 2 +-",
        );
        assert_eq!(t, "Add auth");
        assert!(b.starts_with("Adds login.") && b.contains("- c2\n- c1") && b.contains("a.rs"));
    }

    #[tokio::test]
    async fn etag_304_and_pr_ci_sync() {
        let (db, pid) = db_with_project().await;
        let mock = Arc::new(Mock::default());
        *mock.pulls.lock().unwrap() = ("p1".into(), vec![pull(1, "sha1", "t1")]);
        mock.checks.lock().unwrap().insert(
            "sha1".into(),
            ("c1".into(), vec![run(10, "in_progress", None)]),
        );
        *mock.branches.lock().unwrap() = ("b1".into(), vec![]);
        *mock.threads.lock().unwrap() = vec![
            GhReviewThread {
                is_resolved: false,
                is_outdated: false,
                path: Some("a.rs".into()),
                line: Some(3),
                comments: vec![],
            },
            GhReviewThread {
                is_resolved: true,
                is_outdated: false,
                path: None,
                line: None,
                comments: vec![],
            },
        ];
        let sync = GithubSync::new(mock.clone());

        // First poll: everything modified, row inserted.
        let r = sync.sync_project(&db, pid, &repo()).await.unwrap();
        assert!(!r.pulls_not_modified && r.branches_changed);
        assert_eq!(r.updated_prs.len(), 1);
        let pr = &r.updated_prs[0];
        assert_eq!(
            (pr.state, pr.ci_status, pr.unresolved_cnt),
            (PrState::Open, Some(CiStatus::Pending), 1)
        );
        assert_eq!(pr.branch, "feat/1");
        assert_eq!(get_pr(&db, pid, 1).await.unwrap().as_ref(), Some(pr));
        assert_eq!(
            mock.take_calls(),
            vec!["pulls:0", "checks:sha1:0", "threads:1", "branches:0"]
        );
        let etag: Option<String> =
            sqlx::query_scalar("SELECT pulls_etag FROM github_sync_state WHERE project_id = ?")
                .bind(pid.to_string())
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(etag.as_deref(), Some("p1"));

        // Second poll: all 304, no thread refetch, no updates.
        let r = sync.sync_project(&db, pid, &repo()).await.unwrap();
        assert_eq!(
            r,
            SyncReport {
                pulls_not_modified: true,
                updated_prs: vec![],
                branches_changed: false
            }
        );
        assert_eq!(
            mock.take_calls(),
            vec!["pulls:1", "checks:sha1:1", "branches:1"]
        );

        // CI finishes with a failure while the PR list is unchanged (304) -> CI still updates.
        mock.checks.lock().unwrap().insert(
            "sha1".into(),
            ("c2".into(), vec![run(10, "completed", Some("failure"))]),
        );
        let r = sync.sync_project(&db, pid, &repo()).await.unwrap();
        assert!(r.pulls_not_modified);
        assert_eq!(r.updated_prs.len(), 1);
        assert_eq!(r.updated_prs[0].ci_status, Some(CiStatus::Failure));

        // PR merged + updated_at bumps -> state changes; merged PRs are not polled for CI.
        let mut merged = pull(1, "sha1", "t2");
        merged.state = "closed".into();
        merged.merged = true;
        *mock.pulls.lock().unwrap() = ("p2".into(), vec![merged]);
        mock.take_calls();
        let r = sync.sync_project(&db, pid, &repo()).await.unwrap();
        assert_eq!(r.updated_prs.len(), 1);
        assert_eq!(r.updated_prs[0].state, PrState::Merged);
        assert_eq!(
            r.updated_prs[0].ci_status,
            Some(CiStatus::Failure),
            "last CI status kept"
        );
        assert_eq!(mock.take_calls(), vec!["pulls:0", "branches:1"]);
    }

    #[tokio::test]
    async fn review_and_ci_contexts() {
        let mock = Mock::default();
        *mock.pulls.lock().unwrap() = ("p".into(), vec![pull(7, "abcdef0123456789", "t")]);
        mock.checks.lock().unwrap().insert(
            "abcdef0123456789".into(),
            (
                "c".into(),
                vec![
                    run(1, "completed", Some("success")),
                    run(2, "completed", Some("failure")),
                ],
            ),
        );
        *mock.threads.lock().unwrap() = vec![
            GhReviewThread {
                is_resolved: false,
                is_outdated: true,
                path: Some("old.rs".into()),
                line: None,
                comments: vec![client::GhReviewComment {
                    author: "bob".into(),
                    body: "stale".into(),
                    url: None,
                }],
            },
            GhReviewThread {
                is_resolved: false,
                is_outdated: false,
                path: Some("src/a.rs".into()),
                line: Some(12),
                comments: vec![client::GhReviewComment {
                    author: "alice".into(),
                    body: "rename this".into(),
                    url: None,
                }],
            },
            GhReviewThread {
                is_resolved: true,
                is_outdated: false,
                path: None,
                line: None,
                comments: vec![],
            },
        ];
        let (_, ctx) = address_reviews_context(&mock, &repo(), 7).await.unwrap();
        assert!(ctx.contains("PR #7"));
        assert!(ctx.contains("### Thread 1 — `src/a.rs:12`"));
        assert!(ctx.contains("**@alice**: rename this"));
        assert!(ctx.contains("### Thread 2 — `old.rs` (outdated)"));
        assert!(!ctx.contains("Thread 3"));

        let (_, ctx) = fix_ci_context(&mock, &repo(), 7).await.unwrap();
        assert!(ctx.contains("## job-2 — failure"));
        assert!(!ctx.contains("## job-1"));
        assert!(ctx.contains("job2 line 199"));
        assert!(!ctx.contains("job2 line 49\n"), "only the tail is kept");
        assert!(ctx.contains("abcdef012345"));
    }
}
