//! `/projects/**` handlers.

use super::{body, parse_id};
use crate::{
    db,
    error::{ApiErr, ApiResult},
    git,
    github::{self, GithubApi, RepoRef},
    scheduler::{NewBlock, Scheduler, ops::validate_branch},
    settings,
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, Query, State, rejection::JsonRejection},
};
use std::{collections::BTreeMap, sync::Arc};
use turnout_protocol::{
    api::{
        BranchCompare, BranchGraph, BranchLane, CreateProjectRequest, ForceUnlockRequest,
        MergeBranchesRequest, MergeBranchesResponse, PrAction, PrActionRequest,
        ProjectSyncResponse, PushBranchRequest, PushBranchResponse, UpdateProjectRequest,
    },
    events::{NoticeLevel, ServerEvent},
    ids::ProjectId,
    model::{Block, BlockKind, BlockStatus, BranchLease, GithubPr, HarnessKind, Project},
    now_ms,
};

/// `(owner, repo)` from a GitHub https/ssh URL.
pub fn parse_github(url: &str) -> Option<(String, String)> {
    let rest = url
        .strip_prefix("https://github.com/")
        .or_else(|| url.strip_prefix("http://github.com/"))
        .or_else(|| url.strip_prefix("git@github.com:"))
        .or_else(|| url.strip_prefix("ssh://git@github.com/"))?;
    let rest = rest.trim_end_matches('/');
    let rest = rest.strip_suffix(".git").unwrap_or(rest);
    let mut it = rest.split('/');
    let (owner, repo) = (it.next()?, it.next()?);
    if owner.is_empty() || repo.is_empty() || it.next().is_some() {
        return None;
    }
    Some((owner.to_owned(), repo.to_owned()))
}

pub(super) async fn project(state: &AppState, id: &str) -> ApiResult<Project> {
    let id: ProjectId = parse_id(id, "project")?;
    db::projects::get(&state.db, id)
        .await?
        .ok_or_else(|| ApiErr::NotFound(format!("project {id}")))
}

pub async fn list(State(state): State<AppState>) -> ApiResult<Json<Vec<Project>>> {
    Ok(Json(db::projects::list(&state.db).await?))
}

pub async fn get_one(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<Project>> {
    Ok(Json(project(&state, &id).await?))
}

pub async fn create(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    req: Result<Json<CreateProjectRequest>, JsonRejection>,
) -> ApiResult<Json<Project>> {
    let req = body(req)?;
    let name = req.name.trim();
    if name.is_empty() {
        return Err(ApiErr::BadRequest("name must not be empty".into()));
    }
    let requested_branch = req
        .default_branch
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty())
        .map(str::to_owned);
    if let Some(b) = &requested_branch {
        validate_branch(b)?;
    }
    let origin_url = req
        .origin_url
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .map(str::to_owned);
    let fallback_branch = settings::default_branch(&state).await;
    // Existing local repository (`/abs/path` or `file:///abs/path`): must be a git repo; its
    // `HEAD` branch wins when no (existing) default branch was requested.
    let local = match origin_url.as_deref().and_then(git::local_repo_path) {
        Some(path) => Some(
            git::inspect_local_repo(&path)
                .await
                .map_err(|e| ApiErr::BadRequest(format!("origin_url: {e}")))?,
        ),
        None => None,
    };
    let default_branch = match &local {
        Some(repo) => repo.pick_default_branch(requested_branch.as_deref(), &fallback_branch),
        None => requested_branch.clone().unwrap_or(fallback_branch),
    };
    validate_branch(&default_branch)?;
    let gh = origin_url.as_deref().and_then(parse_github);
    let id = ProjectId::new();
    let mut p = Project {
        id,
        name: name.to_owned(),
        bare_repo_path: state.repos.bare_path(id).display().to_string(),
        origin_url: origin_url.clone(),
        github_owner: gh.as_ref().map(|g| g.0.clone()),
        github_repo: gh.map(|g| g.1),
        default_branch,
        created_at: now_ms(),
    };
    db::projects::insert(&state.db, &p).await?;
    let init = async {
        state.repos.init_bare(id, origin_url.as_deref()).await?;
        // Remote origin without an explicit branch: adopt origin's default (e.g. `master`)
        // instead of the Hub fallback, so the project matches the mirror's `HEAD`.
        if requested_branch.is_none()
            && local.is_none()
            && origin_url.is_some()
            && let Some(origin_default) = state.repos.origin_default_branch(id).await?
            && origin_default != p.default_branch
            && validate_branch(&origin_default).is_ok()
        {
            db::projects::set_default_branch(&state.db, id, &origin_default).await?;
            p.default_branch = origin_default;
        }
        // Never leave the mirror unborn: new/empty repos get an initial commit on the
        // default branch so worktrees, `rev-parse HEAD` and CAS snapshots have a base.
        state
            .repos
            .ensure_initial_commit(id, &p.default_branch)
            .await?;
        // Mirror `HEAD` follows the project's default branch (e.g. an explicitly requested
        // `dev` while origin's `HEAD` is `main`).
        if state
            .repos
            .list_branches(id)
            .await?
            .contains_key(&p.default_branch)
        {
            state.repos.set_head(id, &p.default_branch).await?;
        }
        anyhow::Ok(())
    };
    if let Err(e) = init.await {
        tracing::warn!(project_id = %id, error = %e, "bare repo init failed");
        sched.notice(
            NoticeLevel::Warn,
            format!("project {name}: bare repo init failed: {e}"),
        );
    }
    Ok(Json(p))
}

/// `PATCH /projects/{id}`: rename.
pub async fn update(
    State(state): State<AppState>,
    Path(id): Path<String>,
    req: Result<Json<UpdateProjectRequest>, JsonRejection>,
) -> ApiResult<Json<Project>> {
    let req = body(req)?;
    let mut p = project(&state, &id).await?;
    if let Some(name) = req.name {
        let name = name.trim();
        if name.is_empty() {
            return Err(ApiErr::BadRequest("name must not be empty".into()));
        }
        db::projects::set_name(&state.db, p.id, name).await?;
        p.name = name.to_owned();
    }
    Ok(Json(p))
}

#[derive(serde::Deserialize)]
pub struct CompareQuery {
    head: String,
    base: String,
}

pub async fn compare(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    Path(id): Path<String>,
    Query(q): Query<CompareQuery>,
) -> ApiResult<Json<BranchCompare>> {
    let p = project(&state, &id).await?;
    Ok(Json(sched.compare_branches(p.id, &q.head, &q.base).await?))
}

pub async fn merge(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    Path(id): Path<String>,
    req: Result<Json<MergeBranchesRequest>, JsonRejection>,
) -> ApiResult<Json<MergeBranchesResponse>> {
    let req = body(req)?;
    let p = project(&state, &id).await?;
    Ok(Json(sched.merge_branches(p.id, req).await?))
}

/// Push one branch to `origin`.
pub async fn push(
    State(state): State<AppState>,
    Path(id): Path<String>,
    req: Result<Json<PushBranchRequest>, JsonRejection>,
) -> ApiResult<Json<PushBranchResponse>> {
    let req = body(req)?;
    let p = project(&state, &id).await?;
    validate_branch(&req.branch)?;
    state
        .repos
        .push_origin(p.id, &req.branch)
        .await
        .map_err(|e| ApiErr::Conflict(format!("{e:#}")))?;
    let commit = state
        .repos
        .rev_parse(p.id, &format!("refs/heads/{}", req.branch))
        .await?
        .unwrap_or_default();
    state.emit(ServerEvent::OriginUpdated {
        project_id: p.id,
        branch: req.branch.clone(),
        head: commit.clone(),
    });
    Ok(Json(PushBranchResponse {
        branch: req.branch,
        commit,
    }))
}

/// Delete a project (cascades blocks, leases, PRs, snapshots) and its bare mirror. Refused
/// while a block is running / awaiting approval. An idle lease (a node keeps it after its
/// chats finish) doesn't count. Worktrees on nodes and `origin` are left alone.
pub async fn delete(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<Project>> {
    let p = project(&state, &id).await?;
    let db = &state.db;
    for b in db::blocks::list_for_project(db, p.id).await? {
        if db::leases::get_hold(db, b.id).await?.is_some() || b.status == BlockStatus::Running {
            return Err(ApiErr::Conflict(format!(
                "\"{}\" is still running on {}. Stop it first.",
                b.title, b.branch
            )));
        }
    }
    db::projects::delete(db, p.id).await?;
    let bare = state.repos.bare_path(p.id);
    if let Err(e) = tokio::fs::remove_dir_all(&bare).await
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(project_id = %p.id, error = %e, "failed to remove bare mirror");
    }
    Ok(Json(p))
}

/// Run one GitHub PR sync (when configured) + `git fetch origin` for this project now.
pub async fn sync(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<ProjectSyncResponse>> {
    let p = project(&state, &id).await?;
    let sp = github::load_project(&state.db, p.id).await?;
    let mut out = ProjectSyncResponse::default();
    if let Some((client, repo)) = github_for(&state, &p) {
        let report = github::GithubSync::new(client)
            .sync_project(&state.db, p.id, &repo)
            .await
            .map_err(|e| ApiErr::Conflict(format!("GitHub sync failed: {e}")))?;
        for pr in &report.updated_prs {
            state.emit(ServerEvent::PrUpdated { pr: pr.clone() });
        }
        out.github_synced = true;
        out.updated_prs = report.updated_prs;
    }
    if sp.origin_url.is_some() {
        out.updated_branches = github::refresh_origin(&state, &sp)
            .await
            .map_err(|e| ApiErr::Conflict(format!("git fetch origin failed: {e}")))?
            .into_iter()
            .map(|(branch, _)| branch)
            .collect();
    }
    Ok(Json(out))
}

pub async fn graph(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<BranchGraph>> {
    let p = project(&state, &id).await?;
    let db = &state.db;
    let blocks = db::blocks::list_for_project(db, p.id).await?;
    let dependencies = db::blocks::deps_for_project(db, p.id).await?;
    let leases = db::leases::list_for_project(db, p.id).await?;
    let prs = db::prs::list_for_project(db, p.id).await?;
    let heads = state.repos.list_branches(p.id).await.unwrap_or_default();
    let origin = state
        .repos
        .list_refs(p.id, "refs/remotes/origin/")
        .await
        .unwrap_or_default();
    let merges = db::merges::list_for_project(db, p.id).await?;

    // Lane order: default branch, then by first appearance.
    let mut order: Vec<String> = vec![p.default_branch.clone()];
    let mut by_branch: BTreeMap<String, Vec<Block>> = BTreeMap::new();
    for b in blocks {
        if !order.contains(&b.branch) {
            order.push(b.branch.clone());
        }
        by_branch.entry(b.branch.clone()).or_default().push(b);
    }
    for l in &leases {
        if !order.contains(&l.branch) {
            order.push(l.branch.clone());
        }
    }
    let mut lanes = Vec::with_capacity(order.len());
    for branch in order {
        let blocks = by_branch.remove(&branch).unwrap_or_default();
        let parent_branch = blocks.iter().find_map(|b| b.parent_branch.clone());
        let lease: Option<BranchLease> = leases.iter().find(|l| l.branch == branch).cloned();
        let pr: Option<GithubPr> = {
            let mut c: Vec<&GithubPr> = prs.iter().filter(|pr| pr.branch == branch).collect();
            c.sort_by_key(|pr| {
                (
                    !matches!(
                        pr.state,
                        turnout_protocol::model::PrState::Open
                            | turnout_protocol::model::PrState::Draft
                    ),
                    -pr.updated_at,
                )
            });
            c.first().map(|pr| (*pr).clone())
        };
        let (behind_origin, ahead_origin) = state
            .repos
            .behind_ahead(p.id, &branch)
            .await
            .unwrap_or((0, 0));
        // Merged only as long as nothing was added to the branch afterwards.
        let merged_into = merges
            .iter()
            .rev()
            .find(|m| m.merge.head == branch)
            .filter(|m| branch != p.default_branch && heads.get(&branch) == Some(&m.head_commit))
            .map(|m| m.merge.clone());
        lanes.push(BranchLane {
            merged_into,
            on_origin: origin.contains_key(&branch),
            branch,
            parent_branch,
            blocks,
            lease,
            pr,
            behind_origin,
            ahead_origin,
            on_hub: false,
            tip: None,
            dirty: None,
            created_at: None,
            last_activity_at: 0,
        });
    }
    Ok(Json(BranchGraph {
        project_id: p.id,
        lanes,
        dependencies,
        branches: heads.into_keys().collect(),
    }))
}

pub async fn prs(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<GithubPr>>> {
    let p = project(&state, &id).await?;
    Ok(Json(db::prs::list_for_project(&state.db, p.id).await?))
}

pub async fn force_unlock(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    Path(id): Path<String>,
    req: Result<Json<ForceUnlockRequest>, JsonRejection>,
) -> ApiResult<Json<BranchLease>> {
    let req = body(req)?;
    let p = project(&state, &id).await?;
    validate_branch(&req.branch)?;
    Ok(Json(
        sched.force_unlock(p.id, &req.branch, req.grant_to).await?,
    ))
}

async fn default_harness(state: &AppState, p: ProjectId, branch: &str) -> ApiResult<HarnessKind> {
    Ok(db::blocks::list_for_branch(&state.db, p, branch)
        .await?
        .last()
        .map_or(HarnessKind::ClaudeCode, |b| b.harness))
}

/// GitHub client + repo for a project (`None` without `GITHUB_TOKEN` or a GitHub origin).
fn github_for(state: &AppState, p: &Project) -> Option<(Arc<dyn GithubApi>, RepoRef)> {
    let repo = RepoRef {
        owner: p.github_owner.clone()?,
        repo: p.github_repo.clone()?,
    };
    Some((github::client_from_state(state)?, repo))
}

/// Task block on the PR branch with `prompt` (Address Reviews / Fix CI).
async fn pr_task(
    state: &AppState,
    sched: &Scheduler,
    p: &Project,
    pr: &GithubPr,
    title: String,
    prompt: String,
) -> ApiResult<Block> {
    sched
        .create_block(NewBlock {
            project_id: p.id,
            title,
            kind: BlockKind::Task,
            branch: pr.branch.clone(),
            parent_branch: None,
            harness: default_harness(state, p.id, &pr.branch).await?,
            permission_mode: None,
            target_node_id: None,
            plan_mode: false,
            prompt: Some(prompt),
            depends_on: vec![],
            submit: true,
        })
        .await
}

pub async fn pr_action(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    Path(id): Path<String>,
    req: Result<Json<PrActionRequest>, JsonRejection>,
) -> ApiResult<Json<Block>> {
    let req = body(req)?;
    let p = project(&state, &id).await?;
    let get_pr = |n: i64| {
        let state = state.clone();
        async move {
            db::prs::get(&state.db, p.id, n)
                .await?
                .ok_or_else(|| ApiErr::NotFound(format!("PR #{n}")))
        }
    };
    let gh = github_for(&state, &p);
    let block = match req.action {
        PrAction::PushAndOpen { block_id, draft } => {
            let b = db::blocks::get(&state.db, block_id)
                .await?
                .filter(|b| b.project_id == p.id)
                .ok_or_else(|| ApiErr::NotFound(format!("block {block_id}")))?;
            let base = b
                .parent_branch
                .clone()
                .unwrap_or_else(|| p.default_branch.clone());
            if let Some((client, _)) = &gh {
                let commits = state
                    .repos
                    .log_oneline(p.id, &base, &b.branch)
                    .await
                    .unwrap_or_default();
                let stat = state
                    .repos
                    .diff_stat(p.id, &base, &b.branch)
                    .await
                    .unwrap_or_default();
                let (title, pr_body) = github::draft_pr(&b.title, None, &commits, &stat);
                let (pr, pull) = github::push_and_open_pr(
                    &state,
                    client.as_ref(),
                    p.id,
                    &b.branch,
                    Some(&base),
                    &title,
                    &pr_body,
                    draft,
                )
                .await
                .map_err(|e| ApiErr::Conflict(format!("push & open PR failed: {e}")))?;
                sched.notice(
                    NoticeLevel::Info,
                    format!(
                        "opened PR #{} for {}: {}",
                        pr.pr_number, b.branch, pull.html_url
                    ),
                );
            } else {
                state
                    .repos
                    .push_origin(p.id, &b.branch)
                    .await
                    .map_err(|e| ApiErr::Conflict(format!("push to origin failed: {e}")))?;
                sched.notice(
                    NoticeLevel::Warn,
                    format!(
                        "pushed {} to origin; no GitHub client/repo configured, open the PR manually",
                        b.branch
                    ),
                );
            }
            b
        }
        PrAction::AddressReviews { pr_number } => {
            let pr = get_pr(pr_number).await?;
            let ctx = match &gh {
                Some((client, repo)) => {
                    match github::address_reviews_context(client.as_ref(), repo, pr_number).await {
                        Ok((_, ctx)) => Some(ctx),
                        Err(e) => {
                            tracing::warn!(pr_number, error = %e, "review context fetch failed");
                            None
                        }
                    }
                }
                None => None,
            };
            let prompt = ctx.unwrap_or_else(|| {
                format!(
                    "Address the {} unresolved inline review comments on PR #{pr_number} \"{}\". \
                     Make the requested changes and summarize each resolution.",
                    pr.unresolved_cnt, pr.title
                )
            });
            pr_task(
                &state,
                &sched,
                &p,
                &pr,
                format!("Address reviews on PR #{pr_number}"),
                prompt,
            )
            .await?
        }
        PrAction::FixCi { pr_number } => {
            let pr = get_pr(pr_number).await?;
            let ctx = match &gh {
                Some((client, repo)) => {
                    match github::fix_ci_context(client.as_ref(), repo, pr_number).await {
                        Ok((_, ctx)) => Some(ctx),
                        Err(e) => {
                            tracing::warn!(pr_number, error = %e, "CI context fetch failed");
                            None
                        }
                    }
                }
                None => None,
            };
            let prompt = ctx.unwrap_or_else(|| {
                format!(
                    "GitHub Actions checks are failing on PR #{pr_number} \"{}\". Reproduce the \
                     failures locally, fix them, and run the repo check_cmd.",
                    pr.title
                )
            });
            pr_task(
                &state,
                &sched,
                &p,
                &pr,
                format!("Fix CI on PR #{pr_number}"),
                prompt,
            )
            .await?
        }
        PrAction::Checkout {
            pr_number,
            target_node_id,
        } => {
            let pr = get_pr(pr_number).await?;
            sched
                .create_block(NewBlock {
                    project_id: p.id,
                    title: format!("PR #{pr_number}: {}", pr.title),
                    kind: BlockKind::Chat,
                    branch: pr.branch.clone(),
                    parent_branch: None,
                    harness: default_harness(&state, p.id, &pr.branch).await?,
                    permission_mode: None,
                    target_node_id,
                    plan_mode: false,
                    prompt: None,
                    depends_on: vec![],
                    submit: true,
                })
                .await?
        }
    };
    Ok(Json(block))
}

#[cfg(test)]
mod tests {
    use super::parse_github;

    #[test]
    fn github_urls() {
        let want = Some(("o".to_string(), "r".to_string()));
        assert_eq!(parse_github("https://github.com/o/r.git"), want);
        assert_eq!(parse_github("https://github.com/o/r"), want);
        assert_eq!(parse_github("git@github.com:o/r.git"), want);
        assert_eq!(parse_github("https://gitlab.com/o/r"), None);
        assert_eq!(parse_github("https://github.com/o"), None);
    }
}
