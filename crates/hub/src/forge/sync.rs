//! Keeping up with origin: pull requests, their CI and reviews, commit CI, and branches.

use super::{Check, CheckState, Conditional, Forge, Pull, RepoRef, hosts};
use crate::{branches, db, state::AppState};
use futures::StreamExt;
use sqlx::SqlitePool;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex as StdMutex},
    time::{Duration, Instant},
};
use tokio::sync::Mutex;
use turnout_protocol::{
    api::{CommitCi, CommitCiCheck, CommitCiState, CommitCiUpdate},
    events::ServerEvent,
    ids::ProjectId,
    model::{CiStatus, PrState, Project, PullRequest},
    now_ms,
};

/// Any failure/cancellation → `Failure`; anything still running/pending → `Pending`; otherwise
/// `Success`. Nothing → `None`.
pub fn aggregate_ci(checks: &[Check]) -> Option<CiStatus> {
    if checks.is_empty() {
        return None;
    }
    let counted: Vec<_> = checks
        .iter()
        .filter(|c| c.state != CheckState::Neutral)
        .collect();
    if counted
        .iter()
        .any(|c| matches!(c.state, CheckState::Failed | CheckState::Cancelled))
    {
        return Some(CiStatus::Failure);
    }
    if counted
        .iter()
        .any(|c| matches!(c.state, CheckState::Running | CheckState::Pending))
    {
        return Some(CiStatus::Pending);
    }
    Some(CiStatus::Success)
}

fn state_rank(s: CommitCiState) -> u8 {
    match s {
        CommitCiState::Failed => 0,
        CommitCiState::Running => 1,
        CommitCiState::Pending => 2,
        CommitCiState::Cancelled => 3,
        CommitCiState::Passed => 4,
        CommitCiState::Neutral => 5,
    }
}

/// Aggregate raw forge checks into a commit-level CI summary (`CommitCi`).
pub fn aggregate_commit_ci(checks: &[Check], updated_at: i64) -> Option<CommitCi> {
    if checks.is_empty() {
        return None;
    }
    let mut items: Vec<CommitCiCheck> = checks
        .iter()
        .map(|c| CommitCiCheck {
            name: c.name.clone(),
            state: c.state.into(),
            result: c.result.clone(),
            url: c.url.clone(),
            title: c.title.clone(),
            started_at: c.started_at.clone(),
            finished_at: c.finished_at.clone(),
        })
        .collect();
    items.sort_by(|a, b| {
        state_rank(a.state).cmp(&state_rank(b.state)).then_with(|| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        })
    });
    let state = if items.iter().any(|c| c.state == CommitCiState::Failed) {
        CommitCiState::Failed
    } else if items.iter().any(|c| c.state == CommitCiState::Running) {
        CommitCiState::Running
    } else if items.iter().any(|c| c.state == CommitCiState::Pending) {
        CommitCiState::Pending
    } else if items.iter().any(|c| c.state == CommitCiState::Cancelled) {
        CommitCiState::Cancelled
    } else if items.iter().any(|c| c.state == CommitCiState::Passed) {
        CommitCiState::Passed
    } else {
        CommitCiState::Neutral
    };
    Some(CommitCi {
        state,
        checks: items,
        updated_at,
    })
}

fn ci_content_changed(old: Option<&CommitCi>, new: Option<&CommitCi>) -> bool {
    match (old, new) {
        (None, None) => false,
        (Some(a), Some(b)) => a.state != b.state || a.checks != b.checks,
        _ => true,
    }
}

/// Deduplicates in-flight commit CI requests and backs off per project after forge errors.
#[derive(Clone, Default)]
pub struct CommitCiTracker(Arc<StdMutex<CommitCiTrackerInner>>);

#[derive(Default)]
struct CommitCiTrackerInner {
    in_flight: HashSet<(ProjectId, String)>,
    backoff_until: HashMap<ProjectId, Instant>,
}

struct InFlightGuard {
    tracker: CommitCiTracker,
    project_id: ProjectId,
    shas: Vec<String>,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let mut inner = self.tracker.0.lock().unwrap_or_else(|e| e.into_inner());
        for sha in &self.shas {
            inner.in_flight.remove(&(self.project_id, sha.clone()));
        }
    }
}

impl CommitCiTracker {
    pub fn in_backoff(&self, project_id: ProjectId) -> bool {
        let inner = self.0.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .backoff_until
            .get(&project_id)
            .is_some_and(|until| Instant::now() < *until)
    }

    pub fn set_backoff(&self, project_id: ProjectId, duration: Duration) {
        let mut inner = self.0.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .backoff_until
            .insert(project_id, Instant::now() + duration);
    }

    fn claim(&self, project_id: ProjectId, shas: Vec<String>) -> InFlightGuard {
        let mut inner = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut claimed = Vec::new();
        for sha in shas {
            if inner.in_flight.insert((project_id, sha.clone())) {
                claimed.push(sha);
            }
        }
        InFlightGuard {
            tracker: self.clone(),
            project_id,
            shas: claimed,
        }
    }
}

/// Max commits fetched per background trigger to respect forge rate limits.
const MAX_COMMIT_CI_BATCH: usize = 20;
const COMMIT_CI_CONCURRENCY: usize = 4;
const COMMIT_CI_BACKOFF: Duration = Duration::from_secs(60);

const ACTIVE_TTL_MS: i64 = 30_000;
const RECENT_NONE_TTL_MS: i64 = 60_000;
const DAY_NONE_TTL_MS: i64 = 15 * 60_000;
const RECENT_TERMINAL_TTL_MS: i64 = 5 * 60_000;
const ONE_HOUR_MS: i64 = 60 * 60_000;
const ONE_DAY_MS: i64 = 24 * 60 * 60_000;

fn needs_refresh(
    row: Option<&db::commit_ci::CommitCiRow>,
    committed_at: i64,
    now: i64,
    force: bool,
) -> bool {
    if force {
        return true;
    }
    let Some(row) = row else {
        return true;
    };
    let age = now.saturating_sub(row.updated_at);
    let commit_age = now.saturating_sub(committed_at);
    match row.ci.as_ref().map(|c| c.state) {
        Some(CommitCiState::Running | CommitCiState::Pending) => age >= ACTIVE_TTL_MS,
        None => {
            if commit_age < ONE_HOUR_MS {
                age >= RECENT_NONE_TTL_MS
            } else if commit_age < ONE_DAY_MS {
                age >= DAY_NONE_TTL_MS
            } else {
                false
            }
        }
        Some(
            CommitCiState::Passed
            | CommitCiState::Failed
            | CommitCiState::Cancelled
            | CommitCiState::Neutral,
        ) => commit_age < ONE_DAY_MS && age >= RECENT_TERMINAL_TTL_MS,
    }
}

/// Poll commit-level CI for a batch of `(sha, committed_at_ms)` pairs, persisting into
/// `commit_ci` and returning updates whose visible CI changed.
pub async fn sync_commits_ci(
    db: &SqlitePool,
    tracker: &CommitCiTracker,
    project_id: ProjectId,
    forge: &dyn Forge,
    repo: &RepoRef,
    commits: &[(String, i64)],
    force: bool,
) -> Vec<CommitCiUpdate> {
    if commits.is_empty() || (!force && tracker.in_backoff(project_id)) {
        return Vec::new();
    }
    let mut by_sha: HashMap<&str, i64> = HashMap::new();
    for (sha, at) in commits {
        if sha.is_empty() {
            continue;
        }
        by_sha
            .entry(sha.as_str())
            .and_modify(|prev| *prev = (*prev).max(*at))
            .or_insert(*at);
    }
    let mut ordered: Vec<(String, i64)> = by_sha
        .into_iter()
        .map(|(s, at)| (s.to_owned(), at))
        .collect();
    ordered.sort_by_key(|b| std::cmp::Reverse(b.1));
    ordered.truncate(MAX_COMMIT_CI_BATCH);

    let shas: Vec<String> = ordered.iter().map(|(s, _)| s.clone()).collect();
    let existing = match db::commit_ci::get_for_shas(db, project_id, &shas).await {
        Ok(m) => m,
        Err(e) => {
            tracing::warn!(%project_id, error = %e, "reading cached commit_ci failed");
            return Vec::new();
        }
    };
    let now = now_ms();
    let wanted: Vec<String> = ordered
        .into_iter()
        .filter(|(sha, at)| needs_refresh(existing.get(sha), *at, now, force))
        .map(|(sha, _)| sha)
        .collect();
    if wanted.is_empty() {
        return Vec::new();
    }

    let guard = tracker.claim(project_id, wanted);
    if guard.shas.is_empty() {
        return Vec::new();
    }

    let mut updates = Vec::new();
    for chunk in guard.shas.chunks(COMMIT_CI_CONCURRENCY) {
        let results: Vec<_> = futures::stream::iter(chunk.iter().cloned())
            .map(|sha| {
                let prev_etag = existing.get(&sha).and_then(|r| r.etag.clone());
                async move {
                    let res = forge.checks(repo, &sha, prev_etag.as_deref()).await;
                    (sha, res)
                }
            })
            .buffer_unordered(COMMIT_CI_CONCURRENCY)
            .collect()
            .await;

        let mut had_error = false;
        let fetched_at = now_ms();
        for (sha, res) in results {
            match res {
                Ok(Conditional::NotModified) => {
                    if existing.contains_key(&sha) {
                        let _ = db::commit_ci::touch(db, project_id, &sha, fetched_at).await;
                    }
                }
                Ok(Conditional::Modified { etag, value }) => {
                    let new_ci = aggregate_commit_ci(&value, fetched_at);
                    let old_ci = existing.get(&sha).and_then(|r| r.ci.as_ref());
                    let changed = ci_content_changed(old_ci, new_ci.as_ref());
                    if let Err(e) = db::commit_ci::upsert(
                        db,
                        project_id,
                        &sha,
                        new_ci.as_ref(),
                        etag.as_deref(),
                        fetched_at,
                    )
                    .await
                    {
                        tracing::warn!(%project_id, %sha, error = %e, "saving commit_ci failed");
                        continue;
                    }
                    if changed && let Some(ci) = new_ci {
                        updates.push(CommitCiUpdate { sha, ci });
                    }
                }
                Err(e) => {
                    tracing::debug!(%repo, %sha, error = %e, "commit CI poll failed");
                    had_error = true;
                }
            }
        }
        if had_error {
            tracker.set_backoff(project_id, COMMIT_CI_BACKOFF);
            break;
        }
    }
    updates
}

/// Non-blocking background refresh of commit-level CI for commits visible in the timeline.
pub fn schedule_commit_ci(state: AppState, project: Project, commits: Vec<(String, i64)>) {
    if project.origin_url.is_none() || commits.is_empty() || state.commit_ci.in_backoff(project.id)
    {
        return;
    }
    tokio::spawn(async move {
        let Some(owner) = state.project_owner(project.id).await else {
            return;
        };
        let forge = match super::for_project(&state, owner, &project).await {
            Ok(Some(f)) => f,
            _ => return,
        };
        let Some(client) = forge.client else {
            return;
        };
        let updates = sync_commits_ci(
            &state.db,
            &state.commit_ci,
            project.id,
            client.as_ref(),
            &forge.repo,
            &commits,
            false,
        )
        .await;
        if !updates.is_empty() {
            state.emit_to(
                owner,
                ServerEvent::CommitCiUpdated {
                    project_id: project.id,
                    updates,
                },
            );
        }
    });
}

#[derive(Default)]
struct ProjectCache {
    pulls_etag: Option<String>,
    pulls: Vec<Pull>,
    branches_etag: Option<String>,
    /// head sha -> (etag, aggregated status)
    checks: HashMap<String, (Option<String>, Option<CiStatus>)>,
    /// number -> (`updated_at` seen, unresolved count)
    threads: HashMap<i64, (String, i64)>,
}

#[derive(Debug, Default, PartialEq)]
pub struct SyncReport {
    /// The list of pull requests didn't change.
    pub pulls_not_modified: bool,
    /// Rows that changed (already written to `pull_requests`).
    pub updated_prs: Vec<PullRequest>,
    /// Commits whose CI snapshot changed (already written to `commit_ci`).
    pub updated_commit_ci: Vec<CommitCiUpdate>,
    /// The host's branches changed: time to fetch.
    pub branches_changed: bool,
}

/// Remembers ETags and what they stood for. One per Hub.
#[derive(Default)]
pub struct ForgeSync {
    cache: Mutex<HashMap<ProjectId, ProjectCache>>,
}

impl ForgeSync {
    /// Poll pull requests, CI and branches of one project; persist changed rows.
    pub async fn sync_project(
        &self,
        db: &SqlitePool,
        project_id: ProjectId,
        forge: &dyn Forge,
        repo: &RepoRef,
    ) -> anyhow::Result<SyncReport> {
        let mut caches = self.cache.lock().await;
        let cache = caches.entry(project_id).or_default();
        let mut report = SyncReport::default();

        match forge.list_pulls(repo, cache.pulls_etag.as_deref()).await? {
            Conditional::NotModified => report.pulls_not_modified = true,
            Conditional::Modified { etag, value } => {
                cache.pulls_etag = etag;
                cache.pulls = value;
            }
        }

        let mut live_shas = HashSet::new();
        for pull in cache.pulls.clone() {
            let active = matches!(pull.state, PrState::Open | PrState::Draft);
            let existing = db::prs::get(db, project_id, pull.number).await?;
            let mut ci_status = existing.as_ref().and_then(|p| p.ci_status);
            let mut unresolved = existing.as_ref().map(|p| p.unresolved_cnt).unwrap_or(0);
            if active && !pull.head_sha.is_empty() {
                live_shas.insert(pull.head_sha.clone());
                let prev = cache.checks.get(&pull.head_sha).cloned();
                match forge
                    .checks(
                        repo,
                        &pull.head_sha,
                        prev.as_ref().and_then(|p| p.0.as_deref()),
                    )
                    .await
                {
                    Ok(Conditional::NotModified) => ci_status = prev.and_then(|p| p.1),
                    Ok(Conditional::Modified { etag, value }) => {
                        ci_status = aggregate_ci(&value);
                        cache
                            .checks
                            .insert(pull.head_sha.clone(), (etag.clone(), ci_status));
                        let fetched_at = now_ms();
                        let new_ci = aggregate_commit_ci(&value, fetched_at);
                        let old_row = db::commit_ci::get_for_shas(
                            db,
                            project_id,
                            std::slice::from_ref(&pull.head_sha),
                        )
                        .await
                        .ok()
                        .and_then(|mut m| m.remove(&pull.head_sha));
                        let changed = ci_content_changed(
                            old_row.as_ref().and_then(|r| r.ci.as_ref()),
                            new_ci.as_ref(),
                        );
                        if let Err(e) = db::commit_ci::upsert(
                            db,
                            project_id,
                            &pull.head_sha,
                            new_ci.as_ref(),
                            etag.as_deref(),
                            fetched_at,
                        )
                        .await
                        {
                            tracing::warn!(%repo, sha = %pull.head_sha, error = %e, "saving PR commit_ci failed");
                        } else if changed && let Some(ci) = new_ci {
                            report.updated_commit_ci.push(CommitCiUpdate {
                                sha: pull.head_sha.clone(),
                                ci,
                            });
                        }
                    }
                    Err(e) => {
                        tracing::warn!(%repo, pr = pull.number, error = %e, "checks poll failed")
                    }
                }
            }
            if active {
                let seen = cache.threads.get(&pull.number);
                if let Some((_, cnt)) = seen.filter(|(at, _)| *at == pull.updated_at) {
                    unresolved = *cnt;
                } else {
                    match forge.review_threads(repo, pull.number).await {
                        Ok(threads) => {
                            unresolved = threads.iter().filter(|t| !t.resolved).count() as i64;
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
            let row = PullRequest {
                project_id,
                forge: forge.kind(),
                number: pull.number,
                branch: pull.head_ref.clone(),
                title: pull.title.clone(),
                url: pull.url.clone(),
                state: pull.state,
                ci_status,
                unresolved_cnt: unresolved,
                updated_at: existing.as_ref().map(|p| p.updated_at).unwrap_or(0),
            };
            let changed = existing.as_ref().is_none_or(|e| {
                PullRequest {
                    updated_at: 0,
                    ..e.clone()
                } != PullRequest {
                    updated_at: 0,
                    ..row.clone()
                }
            });
            if changed {
                let row = PullRequest {
                    updated_at: now_ms(),
                    ..row
                };
                db::prs::upsert(db, &row).await?;
                report.updated_prs.push(row);
            }
        }
        cache.checks.retain(|sha, _| live_shas.contains(sha));

        match forge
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
                report.branches_changed = true; // fetch to find out
            }
        }

        sqlx::query(
            "INSERT INTO origin_sync_state (project_id, pulls_etag, last_polled_at) VALUES (?, ?, ?)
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

/// Sync commit CI for the tip commits of a project's branches (e.g. `main` and non-PR branches).
pub async fn sync_branch_tips_ci(
    state: &AppState,
    project_id: ProjectId,
    forge: &dyn Forge,
    repo: &RepoRef,
    force: bool,
) -> Vec<CommitCiUpdate> {
    let tips = match state.repos.branch_tips(project_id).await {
        Ok(t) => t,
        Err(_) => return Vec::new(),
    };
    let commits: Vec<(String, i64)> = tips
        .heads
        .values()
        .chain(tips.origin.values())
        .map(|c| (c.sha.clone(), c.committed_at))
        .collect();
    sync_commits_ci(
        &state.db,
        &state.commit_ci,
        project_id,
        forge,
        repo,
        &commits,
        force,
    )
    .await
}

/// Background loop (spawned by `lib::run`). Origins without a forge are fetched too.
pub async fn spawn_sync(state: AppState) {
    hosts::apply_all_credentials(&state).await;
    let sync = ForgeSync::default();
    // The period is re-read every tick so `PATCH /settings` applies without a restart.
    loop {
        if let Err(e) = poll_once(&state, &sync).await {
            tracing::warn!(error = %e, "origin sync tick failed");
        }
        let period = Duration::from_secs(crate::settings::origin_poll_secs(&state).await);
        tokio::time::sleep(period).await;
    }
}

/// Fetch this often even if the host reports no change.
const FETCH_ANYWAY: Duration = Duration::from_secs(5 * 60);

/// One pass over all projects, using each project's owner's Git host credentials.
pub async fn poll_once(state: &AppState, sync: &ForgeSync) -> anyhow::Result<()> {
    let mut accounts_by_user = HashMap::new();
    for (project, owner) in db::projects::list_with_owner(&state.db).await? {
        if project.origin_url.is_none() {
            continue;
        }
        let accounts: &[hosts::Account] = match owner {
            Some(uid) => {
                if let std::collections::hash_map::Entry::Vacant(e) = accounts_by_user.entry(uid) {
                    e.insert(hosts::accounts(state, uid).await?);
                }
                accounts_by_user.get(&uid).map(Vec::as_slice).unwrap_or(&[])
            }
            None => &[],
        };
        let mut fetch = true;
        let forge = super::resolve(project.origin_url.as_deref(), accounts);
        if let Some(f) = forge.as_ref()
            && let Some(client) = &f.client
        {
            match sync
                .sync_project(&state.db, project.id, client.as_ref(), &f.repo)
                .await
            {
                Ok(report) => {
                    for pr in report.updated_prs {
                        state.emit_opt(owner, ServerEvent::PrUpdated { pr });
                    }
                    let mut ci_updates = report.updated_commit_ci;
                    ci_updates.extend(
                        sync_branch_tips_ci(state, project.id, client.as_ref(), &f.repo, false)
                            .await,
                    );
                    if !ci_updates.is_empty() {
                        state.emit_opt(
                            owner,
                            ServerEvent::CommitCiUpdated {
                                project_id: project.id,
                                updates: ci_updates,
                            },
                        );
                    }
                    // The API call is the cheap check, but only sees the first page of branches.
                    fetch = report.branches_changed
                        || state.branches.fetched_ago(project.id) > FETCH_ANYWAY;
                }
                Err(e) => {
                    tracing::warn!(project = %project.id, repo = %f.repo, error = %e, "pull request sync failed")
                }
            }
        }
        if fetch && let Err(e) = branches::refresh(state, &project).await {
            tracing::warn!(project = %project.id, error = %e, "origin fetch failed");
        }
    }
    Ok(())
}
