//! Keeping up with origin: pull requests, their CI and reviews, and branches.

use super::{Check, CheckState, Conditional, Forge, Pull, RepoRef, hosts};
use crate::{branches, db, state::AppState};
use sqlx::SqlitePool;
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};
use tokio::sync::Mutex;
use turnout_protocol::{
    events::ServerEvent,
    ids::ProjectId,
    model::{CiStatus, PrState, PullRequest},
    now_ms,
};

/// Any failure → `Failure`; anything still running → `Pending`; otherwise `Success`. Nothing
/// that counts → `None`.
pub fn aggregate_ci(checks: &[Check]) -> Option<CiStatus> {
    let counted: Vec<_> = checks
        .iter()
        .filter(|c| c.state != CheckState::Neutral)
        .collect();
    if checks.is_empty() {
        return None;
    }
    if counted.iter().any(|c| c.state == CheckState::Failed) {
        return Some(CiStatus::Failure);
    }
    if counted.iter().any(|c| c.state == CheckState::Pending) {
        return Some(CiStatus::Pending);
    }
    Some(CiStatus::Success)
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
                            .insert(pull.head_sha.clone(), (etag, ci_status));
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
