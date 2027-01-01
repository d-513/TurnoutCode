//! `/projects/**` handlers.

use super::{body, parse_id};
use crate::{
    auth::AuthUser,
    branches, db,
    error::{ApiErr, ApiResult},
    forge, gc, git,
    scheduler::{NewBlock, Scheduler, ops::validate_branch},
    settings,
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, State, rejection::JsonRejection},
    http::StatusCode,
};
use std::sync::Arc;
use turnout_protocol::{
    api::{
        ArchiveBranchesRequest, BranchCompare, BranchGraph, BranchLane, BranchUsage,
        CreateBranchRequest, CreateProjectRequest, DeleteBranchesRequest, DeleteBranchesResponse,
        FollowBaseRequest, ForceUnlockRequest, GraphCommitsRequest, LaneCommits,
        MergeBranchesRequest, MergeBranchesResponse, MergePreviewRequest, PrAction,
        PrActionRequest, ProjectSyncResponse, PullBranchRequest, PushBranchRequest,
        PushBranchResponse, UpdateProjectRequest,
    },
    collab::RestackRequest,
    events::{NoticeLevel, ServerEvent},
    ids::{ProjectId, UserId},
    model::{Block, BlockStatus, BranchLease, HarnessKind, Project, PullRequest},
    now_ms,
};

pub(super) async fn project(state: &AppState, owner: UserId, id: &str) -> ApiResult<Project> {
    let id: ProjectId = parse_id(id, "project")?;
    let mut p = db::projects::get_owned(&state.db, id, owner)
        .await?
        .ok_or_else(|| ApiErr::NotFound(format!("project {id}")))?;
    forge::annotate(state, owner, std::slice::from_mut(&mut p)).await?;
    Ok(p)
}

pub async fn list(State(state): State<AppState>, auth: AuthUser) -> ApiResult<Json<Vec<Project>>> {
    let mut all = db::projects::list_for_user(&state.db, auth.user_id).await?;
    forge::annotate(&state, auth.user_id, &mut all).await?;
    Ok(Json(all))
}

pub async fn get_one(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Project>> {
    Ok(Json(project(&state, auth.user_id, &id).await?))
}

/// Validate `origin_url`: reject git option injection, restrict Hub-local paths (`file://`,
/// `/abs/path`, or relative filesystem paths) to administrators, and never allow pointing at
/// paths inside `hub_data_dir` (which holds other users' bare mirrors and Hub state).
fn validate_origin_url(state: &AppState, is_admin: bool, url: &str) -> ApiResult<()> {
    if url.starts_with('-') || url.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(ApiErr::BadRequest(
            "origin_url is not a valid Git address".into(),
        ));
    }
    let has_remote_scheme = url.starts_with("https://")
        || url.starts_with("http://")
        || url.starts_with("ssh://")
        || (url.contains(':') && !url.starts_with("file:") && !url.starts_with('/'));
    let local_path = git::local_repo_path(url);
    let is_local_like = local_path.is_some() || url.starts_with("file:") || !has_remote_scheme;
    if is_local_like {
        if !is_admin {
            return Err(ApiErr::Forbidden(
                "local filesystem Git origins are restricted to administrators".into(),
            ));
        }
        let Some(path) = local_path else {
            return Err(ApiErr::BadRequest(
                "origin_url must be an https://, http://, ssh://, git@…, or absolute local path"
                    .into(),
            ));
        };
        let data_root = std::fs::canonicalize(&state.config.hub_data_dir)
            .unwrap_or_else(|_| state.config.hub_data_dir.clone());
        let resolved = std::fs::canonicalize(&path).unwrap_or(path);
        for internal in ["repos", "vault", "ssh", "dashboards", "codegraph"] {
            if resolved.starts_with(data_root.join(internal)) {
                return Err(ApiErr::Forbidden(
                    "origin_url must not point inside Hub-managed internal storage".into(),
                ));
            }
        }
    }
    Ok(())
}

pub async fn create(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    req: Result<Json<CreateProjectRequest>, JsonRejection>,
) -> ApiResult<Json<Project>> {
    let req = body(req)?;
    Ok(Json(
        create_inner(&state, &sched, auth.user_id, auth.is_admin(), req).await?,
    ))
}

pub(crate) async fn create_inner(
    state: &AppState,
    sched: &Scheduler,
    owner: UserId,
    is_admin: bool,
    req: CreateProjectRequest,
) -> ApiResult<Project> {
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
    if let Some(ref url) = origin_url {
        validate_origin_url(state, is_admin, url)?;
    }
    let fallback_branch = settings::default_branch(state).await;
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
    let id = ProjectId::new();
    let mut p = Project {
        id,
        name: name.to_owned(),
        bare_repo_path: state.repos.bare_path(id).display().to_string(),
        origin_url: origin_url.clone(),
        forge: None,
        repo: origin_url.as_deref().and_then(forge::origin::repo_path),
        default_branch,
        default_use_browser: req.default_use_browser.unwrap_or(true),
        default_desktop_mode: req.default_desktop_mode.unwrap_or_default(),
        created_at: now_ms(),
    };
    db::projects::insert(&state.db, owner, &p).await?;
    state.remember_project_owner(id, owner);
    forge::annotate(state, owner, std::slice::from_mut(&mut p)).await?;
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
        sched.notice_for(
            owner,
            NoticeLevel::Warn,
            format!("project {name}: bare repo init failed: {e}"),
        );
    }
    Ok(p)
}

/// `PATCH /projects/{id}`: rename, change or remove the origin.
pub async fn update(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<UpdateProjectRequest>, JsonRejection>,
) -> ApiResult<Json<Project>> {
    let req = body(req)?;
    Ok(Json(
        update_inner(&state, auth.user_id, auth.is_admin(), &id, req).await?,
    ))
}

pub(crate) async fn update_inner(
    state: &AppState,
    owner: UserId,
    is_admin: bool,
    id: &str,
    req: UpdateProjectRequest,
) -> ApiResult<Project> {
    let mut p = project(state, owner, id).await?;
    if let Some(name) = req.name {
        let name = name.trim();
        if name.is_empty() {
            return Err(ApiErr::BadRequest("name must not be empty".into()));
        }
        db::projects::set_name(&state.db, p.id, name).await?;
        p.name = name.to_owned();
    }
    if let Some(url) = req.origin_url {
        let url = url
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty())
            .map(str::to_owned);
        if let Some(ref u) = url {
            validate_origin_url(state, is_admin, u)?;
        }
        if url != p.origin_url {
            branches::set_origin(state, &p, url.as_deref()).await?;
            p = project(state, owner, id).await?;
        }
    }
    if req.default_use_browser.is_some() || req.default_desktop_mode.is_some() {
        let browser = req.default_use_browser.unwrap_or(p.default_use_browser);
        let desktop = req.default_desktop_mode.unwrap_or(p.default_desktop_mode);
        if browser != p.default_use_browser || desktop != p.default_desktop_mode {
            db::projects::set_capabilities(&state.db, p.id, browser, desktop).await?;
            p.default_use_browser = browser;
            p.default_desktop_mode = desktop;
        }
    }
    if let Some(enabled) = req.codegraph_enabled {
        let patch = turnout_protocol::codegraph::UpdateCodeGraphConfigRequest {
            enabled: Some(enabled),
            ..Default::default()
        };
        state.codegraph.update_config(state, p.id, patch).await?;
    }
    Ok(p)
}

pub async fn merge_preview(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<MergePreviewRequest>, JsonRejection>,
) -> ApiResult<Json<Vec<BranchCompare>>> {
    let req = body(req)?;
    let p = project(&state, auth.user_id, &id).await?;
    Ok(Json(sched.merge_preview(p.id, req).await?))
}

pub async fn follow(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<FollowBaseRequest>, JsonRejection>,
) -> ApiResult<StatusCode> {
    let req = body(req)?;
    let p = project(&state, auth.user_id, &id).await?;
    sched
        .follow_base(p.id, req.branch.trim(), req.base.as_deref().map(str::trim))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn archive(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<ArchiveBranchesRequest>, JsonRejection>,
) -> ApiResult<StatusCode> {
    let req = body(req)?;
    let p = project(&state, auth.user_id, &id).await?;
    sched
        .archive_branches(p.id, &req.branches, req.archived)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn merge(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<MergeBranchesRequest>, JsonRejection>,
) -> ApiResult<Json<MergeBranchesResponse>> {
    let req = body(req)?;
    let p = project(&state, auth.user_id, &id).await?;
    Ok(Json(sched.merge_branches(p.id, req).await?))
}

/// Push one branch to `origin`.
pub async fn push(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<PushBranchRequest>, JsonRejection>,
) -> ApiResult<Json<PushBranchResponse>> {
    let req = body(req)?;
    let p = project(&state, auth.user_id, &id).await?;
    Ok(Json(push_branch(&state, p.id, &req.branch).await?))
}

pub(crate) async fn push_branch(
    state: &AppState,
    project_id: ProjectId,
    branch: &str,
) -> ApiResult<PushBranchResponse> {
    validate_branch(branch)?;
    let replaced = match crate::history::push(state, project_id, branch).await {
        Ok(n) => n,
        Err(e) => {
            // If origin is ahead or was rewritten, show it.
            branches::refresh_now(state, project_id);
            return Err(ApiErr::Conflict(format!("{e:#}")));
        }
    };
    branches::changed(state, project_id);
    let commit = state
        .repos
        .rev_parse(project_id, &format!("refs/heads/{branch}"))
        .await?
        .unwrap_or_default();
    state
        .emit_for_project(
            project_id,
            ServerEvent::OriginUpdated {
                project_id,
                branch: branch.to_owned(),
                head: commit.clone(),
            },
        )
        .await;
    Ok(PushBranchResponse {
        branch: branch.to_owned(),
        commit,
        replaced,
    })
}

/// Delete a project (cascades blocks, leases, PRs, snapshots) and its bare mirror. Refused
/// while a block is running / awaiting approval. An idle lease (a node keeps it after its
/// chats finish) doesn't count. Worktrees on nodes and `origin` are left alone.
pub async fn delete(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Project>> {
    let p = project(&state, auth.user_id, &id).await?;
    let db = &state.db;
    for b in db::blocks::list_for_project(db, p.id).await? {
        if db::leases::get_hold(db, b.id).await?.is_some() || b.status == BlockStatus::Running {
            return Err(ApiErr::Conflict(format!(
                "\"{}\" is still running on {}. Stop it first.",
                b.title, b.branch
            )));
        }
    }
    if state.apps.live_in(p.id) > 0 {
        return Err(ApiErr::Conflict(
            "A command of this project still runs. Stop it first.".into(),
        ));
    }
    db::projects::delete(db, p.id).await?;
    state.forget_project_owner(p.id);
    for r in state.apps.drop_of(p.id, None) {
        state.emit_to(
            auth.user_id,
            ServerEvent::AppRemoved {
                project_id: r.project_id,
                run_id: r.id,
            },
        );
    }
    // Their shells end with the folders on the nodes.
    for t in state.terminals.drop_of(p.id, None) {
        state.emit_to(
            auth.user_id,
            ServerEvent::TerminalRemoved {
                project_id: t.project_id,
                terminal_id: t.id,
            },
        );
    }
    gc::soon(&state);
    // Their data goes with the project, at once.
    state.dashboards.drop_project(p.id).await;
    state.codegraph.drop_project(p.id).await;
    let bare = state.repos.bare_path(p.id);
    if let Err(e) = tokio::fs::remove_dir_all(&bare).await
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(project_id = %p.id, error = %e, "failed to remove bare mirror");
    }
    Ok(Json(p))
}

/// Sync pull requests (when the origin's host has a token) + `git fetch origin` for this project
/// now.
pub async fn sync(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<ProjectSyncResponse>> {
    let p = project(&state, auth.user_id, &id).await?;
    let mut out = ProjectSyncResponse::default();
    if let Some(f) = forge::for_project(&state, auth.user_id, &p).await?
        && let Some(client) = &f.client
    {
        let report = forge::ForgeSync::default()
            .sync_project(&state.db, p.id, client.as_ref(), &f.repo)
            .await
            .map_err(|e| {
                ApiErr::Conflict(format!("syncing {}s failed: {e}", forge::pr_word(f.kind).0))
            })?;
        for pr in &report.updated_prs {
            state.emit_to(auth.user_id, ServerEvent::PrUpdated { pr: pr.clone() });
        }
        let mut ci_updates = report.updated_commit_ci;
        ci_updates.extend(
            forge::sync::sync_branch_tips_ci(&state, p.id, client.as_ref(), &f.repo, true).await,
        );
        if !ci_updates.is_empty() {
            state.emit_to(
                auth.user_id,
                ServerEvent::CommitCiUpdated {
                    project_id: p.id,
                    updates: ci_updates,
                },
            );
        }
        out.prs_synced = true;
        out.updated_prs = report.updated_prs;
    }
    if p.origin_url.is_some() {
        out.updated_branches = branches::refresh(&state, &p)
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
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<BranchGraph>> {
    let p = project(&state, auth.user_id, &id).await?;
    // Answers with what is known; `BranchesChanged` follows if origin has news.
    branches::refresh_soon(&state, &p);
    Ok(Json(branches::graph(&state, &p).await?))
}

/// The commits of some lanes, for the timeline.
pub async fn graph_commits(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<GraphCommitsRequest>, JsonRejection>,
) -> ApiResult<Json<Vec<LaneCommits>>> {
    let req = body(req)?;
    let p = project(&state, auth.user_id, &id).await?;
    Ok(Json(
        branches::lane_commits(&state, &p, &req.branches, req.limit).await?,
    ))
}

/// Create a branch without starting a chat.
pub async fn create_branch(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<CreateBranchRequest>, JsonRejection>,
) -> ApiResult<Json<BranchLane>> {
    let req = body(req)?;
    let p = project(&state, auth.user_id, &id).await?;
    sched.create_branch(&p, &req.name, &req.from).await?;
    let lanes = branches::graph(&state, &p).await?.lanes;
    let lane = lanes.into_iter().find(|l| l.branch == req.name.trim());
    lane.map(Json)
        .ok_or_else(|| ApiErr::NotFound(format!("branch {}", req.name)))
}

/// What the branches take up, and what deleting them would lose.
pub async fn branch_usage(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<BranchUsage>>> {
    let p = project(&state, auth.user_id, &id).await?;
    Ok(Json(sched.branch_usage(&p).await?))
}

pub async fn delete_branches(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<DeleteBranchesRequest>, JsonRejection>,
) -> ApiResult<Json<DeleteBranchesResponse>> {
    let req = body(req)?;
    let p = project(&state, auth.user_id, &id).await?;
    // Goes on if the client doesn't wait for it.
    let job = tokio::spawn(async move { sched.delete_branches(&p, req).await });
    job.await.map_err(|e| ApiErr::Internal(e.into()))?.map(Json)
}

/// Bring `origin/<branch>` into the branch.
pub async fn pull(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<PullBranchRequest>, JsonRejection>,
) -> ApiResult<Json<MergeBranchesResponse>> {
    let req = body(req)?;
    let p = project(&state, auth.user_id, &id).await?;
    Ok(Json(sched.pull_branch(p.id, req).await?))
}

pub async fn restack(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<RestackRequest>, JsonRejection>,
) -> ApiResult<Json<MergeBranchesResponse>> {
    let req = body(req)?;
    let p = project(&state, auth.user_id, &id).await?;
    Ok(Json(sched.restack_branch(p.id, req).await?))
}

pub async fn prs(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<PullRequest>>> {
    let p = project(&state, auth.user_id, &id).await?;
    Ok(Json(db::prs::list_for_project(&state.db, p.id).await?))
}

pub async fn force_unlock(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<ForceUnlockRequest>, JsonRejection>,
) -> ApiResult<Json<BranchLease>> {
    let req = body(req)?;
    let p = project(&state, auth.user_id, &id).await?;
    if let Some(grant_to) = req.grant_to
        && db::nodes::get_owned(&state.db, grant_to, auth.user_id)
            .await?
            .is_none()
    {
        return Err(ApiErr::NotFound(format!("node {grant_to}")));
    }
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

/// Task block on the PR branch with `prompt` (Address Reviews / Fix CI).
async fn pr_task(
    state: &AppState,
    sched: &Scheduler,
    p: &Project,
    pr: &PullRequest,
    title: String,
    prompt: String,
) -> ApiResult<Block> {
    sched
        .create_block(NewBlock {
            project_id: p.id,
            title,
            step: None,
            step_input: None,
            branch: pr.branch.clone(),
            parent_branch: None,
            harness: default_harness(state, p.id, &pr.branch).await?,
            permission_mode: None,
            model: None,
            effort: None,
            use_browser: None,
            desktop_mode: None,
            target_node_id: None,
            sandbox_backend_id: None,
            prompt: Some(prompt),
            attachments: vec![],
            task: None,
            reviews: None,
            depends_on: vec![],
            title_source: turnout_protocol::model::TitleSource::Turnout,
            submit: true,
        })
        .await
}

pub async fn pr_action(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<PrActionRequest>, JsonRejection>,
) -> ApiResult<Json<Block>> {
    let req = body(req)?;
    let p = project(&state, auth.user_id, &id).await?;
    let get_pr = |n: i64| {
        let state = state.clone();
        async move {
            db::prs::get(&state.db, p.id, n)
                .await?
                .ok_or_else(|| ApiErr::NotFound(format!("pull request {n}")))
        }
    };
    let f = forge::for_project(&state, auth.user_id, &p).await?;
    let api = f.as_ref().and_then(|f| Some((f.client.as_ref()?, &f.repo)));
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
            if let Some((client, repo)) = api {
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
                let (title, pr_body) = forge::draft_pr(&b.title, None, &commits, &stat);
                let (pr, _) = forge::push_and_open_pr(
                    &state,
                    client.as_ref(),
                    repo,
                    p.id,
                    &b.branch,
                    &base,
                    &title,
                    &pr_body,
                    draft,
                )
                .await
                .map_err(|e| {
                    ApiErr::Conflict(format!(
                        "opening the {} failed: {e}",
                        forge::pr_word(client.kind()).0
                    ))
                })?;
                sched.notice_for(
                    auth.user_id,
                    NoticeLevel::Info,
                    forge::actions::opened_notice(&pr),
                );
            } else {
                crate::history::push(&state, p.id, &b.branch)
                    .await
                    .map_err(|e| ApiErr::Conflict(format!("push to origin failed: {e}")))?;
                let why = match &f {
                    Some(f) => format!(
                        "Turnout has no token for this Git host; open the {} there",
                        forge::pr_word(f.kind).0
                    ),
                    None => {
                        "Turnout doesn't know this Git host; open the pull request there".into()
                    }
                };
                sched.notice_for(
                    auth.user_id,
                    NoticeLevel::Warn,
                    format!("Pushed {} to origin. {why}.", b.branch),
                );
            }
            b
        }
        PrAction::AddressReviews { number } => {
            let pr = get_pr(number).await?;
            let name = forge::pr_ref(pr.forge, number);
            let ctx = match api {
                Some((client, repo)) => {
                    match forge::address_reviews_context(client.as_ref(), repo, number).await {
                        Ok((_, ctx)) => Some(ctx),
                        Err(e) => {
                            tracing::warn!(number, error = %e, "review context fetch failed");
                            None
                        }
                    }
                }
                None => None,
            };
            let prompt = ctx.unwrap_or_else(|| {
                format!(
                    "Address the {} unresolved review comments on {name} \"{}\". \
                     Make the requested changes and summarize each resolution.",
                    pr.unresolved_cnt, pr.title
                )
            });
            let title = format!("Address reviews on {name}");
            pr_task(&state, &sched, &p, &pr, title, prompt).await?
        }
        PrAction::FixCi { number } => {
            let pr = get_pr(number).await?;
            let name = forge::pr_ref(pr.forge, number);
            let ctx = match api {
                Some((client, repo)) => {
                    match forge::fix_ci_context(client.as_ref(), repo, number).await {
                        Ok((_, ctx)) => Some(ctx),
                        Err(e) => {
                            tracing::warn!(number, error = %e, "CI context fetch failed");
                            None
                        }
                    }
                }
                None => None,
            };
            let prompt = ctx.unwrap_or_else(|| {
                format!(
                    "Checks are failing on {name} \"{}\". Reproduce the failures locally, \
                     fix them, and run the repo check_cmd.",
                    pr.title
                )
            });
            let title = format!("Fix CI on {name}");
            pr_task(&state, &sched, &p, &pr, title, prompt).await?
        }
        PrAction::Checkout {
            number,
            target_node_id,
        } => {
            if let Some(nid) = target_node_id
                && db::nodes::get_owned(&state.db, nid, auth.user_id)
                    .await?
                    .is_none()
            {
                return Err(ApiErr::NotFound(format!("node {nid}")));
            }
            let pr = get_pr(number).await?;
            sched
                .create_block(NewBlock {
                    project_id: p.id,
                    title: format!("{}: {}", forge::pr_ref(pr.forge, number), pr.title),
                    step: None,
                    step_input: None,
                    branch: pr.branch.clone(),
                    parent_branch: None,
                    harness: default_harness(&state, p.id, &pr.branch).await?,
                    permission_mode: None,
                    model: None,
                    effort: None,
                    use_browser: None,
                    desktop_mode: None,
                    target_node_id,
                    sandbox_backend_id: None,
                    prompt: None,
                    attachments: vec![],
                    task: None,
                    reviews: None,
                    depends_on: vec![],
                    title_source: turnout_protocol::model::TitleSource::Turnout,
                    submit: true,
                })
                .await?
        }
    };
    Ok(Json(block))
}

/// What of the branches' folders the Hub does not have yet.
pub async fn branch_sync(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<turnout_protocol::sync::BranchSyncView>>> {
    let p = project(&state, auth.user_id, &id).await?;
    Ok(Json(sched.branch_sync(p.id).await?))
}
