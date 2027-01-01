//! `/projects/{id}/blocks` and `/blocks/**` handlers (scoped per user).

use super::{body, parse_id};
use crate::{
    auth::AuthUser,
    db,
    error::{ApiErr, ApiResult},
    scheduler::{NewBlock, Scheduler},
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, Query, State, rejection::JsonRejection},
};
use serde::Deserialize;
use std::sync::Arc;
use turnout_protocol::{
    api::{
        BlockAction, BlockActionRequest, BlockDetail, CreateBlockRequest, Page, PromptRequest,
        RewindPreview, RewindQuery, RewindRequest, UpdateBlockRequest,
    },
    ids::{BlockId, ProjectId, SessionEventId, UserId},
    model::{Block, SessionEvent},
};

const DEFAULT_PAGE: i64 = 50;
const MAX_PAGE: i64 = 200;

#[derive(Debug, Deserialize)]
pub struct ListQuery {
    pub cursor: Option<String>,
    pub limit: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct EventsQuery {
    pub after_seq: Option<i64>,
    pub limit: Option<i64>,
}

async fn block(state: &AppState, owner: UserId, id: &str) -> ApiResult<Block> {
    let id: BlockId = parse_id(id, "block")?;
    db::blocks::get_owned(&state.db, id, owner)
        .await?
        .ok_or_else(|| ApiErr::NotFound(format!("block {id}")))
}

pub async fn list(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
    Query(q): Query<ListQuery>,
) -> ApiResult<Json<Page<Block>>> {
    let pid: ProjectId = parse_id(&id, "project")?;
    db::projects::get_owned(&state.db, pid, auth.user_id)
        .await?
        .ok_or_else(|| ApiErr::NotFound(format!("project {pid}")))?;
    let cursor: Option<BlockId> = q
        .cursor
        .as_deref()
        .filter(|c| !c.is_empty())
        .map(|c| parse_id(c, "cursor"))
        .transpose()?;
    let limit = q.limit.unwrap_or(DEFAULT_PAGE).clamp(1, MAX_PAGE);
    // Fetch one extra row to know whether another page exists.
    let mut items = db::blocks::list_page(&state.db, pid, cursor, limit + 1).await?;
    let next_cursor = if items.len() as i64 > limit {
        items.truncate(limit as usize);
        items.last().map(|b| b.id.to_string())
    } else {
        None
    };
    Ok(Json(Page { items, next_cursor }))
}

pub async fn create(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<CreateBlockRequest>, JsonRejection>,
) -> ApiResult<Json<Block>> {
    let req = body(req)?;
    let project_id: ProjectId = parse_id(&id, "project")?;
    db::projects::get_owned(&state.db, project_id, auth.user_id)
        .await?
        .ok_or_else(|| ApiErr::NotFound(format!("project {project_id}")))?;
    if let Some(nid) = req.target_node_id
        && db::nodes::get_owned(&state.db, nid, auth.user_id)
            .await?
            .is_none()
    {
        return Err(ApiErr::NotFound(format!("node {nid}")));
    }
    if let Some(ref bid) = req.sandbox_backend_id {
        sched.ensure_backend_owned(auth.user_id, bid).await?;
    }
    let b = sched
        .create_block(NewBlock {
            project_id,
            title: req.title,
            branch: req.branch.trim().to_owned(),
            parent_branch: req
                .parent_branch
                .map(|b| b.trim().to_owned())
                .filter(|b| !b.is_empty()),
            harness: req.harness,
            permission_mode: req.permission_mode,
            model: req.model,
            effort: req.effort,
            use_browser: req.use_browser,
            desktop_mode: req.desktop_mode,
            target_node_id: req.target_node_id,
            sandbox_backend_id: req.sandbox_backend_id,
            prompt: req.prompt,
            attachments: req.attachments,
            step: req.step,
            // The user chose it: the Hub writes its brief.
            step_input: (req.step.is_some() || req.task.is_some())
                .then(|| req.step_input.unwrap_or_default()),
            task: req.task,
            reviews: None,
            depends_on: req.depends_on,
            title_source: turnout_protocol::model::TitleSource::Prompt,
            submit: true,
        })
        .await?;
    Ok(Json(b))
}

pub async fn detail(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<BlockDetail>> {
    let b = block(&state, auth.user_id, &id).await?;
    let db = &state.db;
    let dependencies = db::blocks::deps_touching(db, b.id).await?;
    let lease = db::leases::get(db, b.project_id, &b.branch).await?;
    let workspace = match b.target_node_id {
        Some(n) => db::workspaces::get(db, n, b.project_id, &b.branch).await?,
        None => db::workspaces::latest_for_branch(db, b.project_id, &b.branch).await?,
    };
    let pr = db::prs::for_branch(db, b.project_id, &b.branch).await?;
    Ok(Json(BlockDetail {
        live: state.live.of(b.id),
        browser: state.browsers.of(b.id),
        desktop: state.desktops.of(b.id),
        ports: state.ports.of(b.id),
        bg_commands: state.bg.of(b.id),
        pins: db::pins::list(db, b.id).await?,
        block: b,
        dependencies,
        lease,
        workspace,
        pr,
    }))
}

pub async fn update(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<UpdateBlockRequest>, JsonRejection>,
) -> ApiResult<Json<Block>> {
    let req = body(req)?;
    let b = block(&state, auth.user_id, &id).await?;
    if let Some(node_id) = req.target_node_id
        && db::nodes::get_owned(&state.db, node_id, auth.user_id)
            .await?
            .is_none()
    {
        return Err(ApiErr::NotFound(format!("node {node_id}")));
    }
    Ok(Json(sched.update(b.id, req).await?))
}

pub async fn action(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<BlockActionRequest>, JsonRejection>,
) -> ApiResult<Json<Block>> {
    let req = body(req)?;
    let b = block(&state, auth.user_id, &id).await?;
    let out = match req.action {
        BlockAction::Run => sched.run(b.id).await?,
        BlockAction::Cancel => sched.cancel(b.id).await?,
        BlockAction::Approve { request_id, choice } => {
            sched.approve(b.id, request_id, choice).await?
        }
        BlockAction::Reject { request_id } => sched.reject(b.id, request_id).await?,
        BlockAction::Answer(a) => sched.answer(b.id, a).await?,
        BlockAction::Snapshot => sched.snapshot(b.id).await?,
        BlockAction::Rebase => sched.rebase(b.id).await?,
        BlockAction::Move(to) => {
            if let Some(node_id) = to.node_id
                && db::nodes::get_owned(&state.db, node_id, auth.user_id)
                    .await?
                    .is_none()
            {
                return Err(ApiErr::NotFound(format!("node {node_id}")));
            }
            if let Some(ref backend) = to.sandbox_backend_id {
                sched.ensure_backend_owned(auth.user_id, backend).await?;
            }
            sched.move_chat(b.id, to).await?
        }
        BlockAction::StopSubagent { session_id } => sched.stop_subagent(b.id, session_id).await?,
    };
    Ok(Json(out))
}

pub async fn prompt(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<PromptRequest>, JsonRejection>,
) -> ApiResult<Json<SessionEvent>> {
    let req = body(req)?;
    let b = block(&state, auth.user_id, &id).await?;
    Ok(Json(
        sched
            .prompt_step(
                b.id,
                req.text,
                req.attachments,
                req.step,
                req.step.map(|_| req.step_input.unwrap_or_default()),
            )
            .await?,
    ))
}

pub async fn rewind(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<RewindRequest>, JsonRejection>,
) -> ApiResult<Json<Block>> {
    let req = body(req)?;
    let b = block(&state, auth.user_id, &id).await?;
    Ok(Json(sched.rewind(b.id, req).await?))
}

/// What putting the files back would also undo.
pub async fn rewind_preview(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    Query(q): Query<RewindQuery>,
) -> ApiResult<Json<RewindPreview>> {
    let b = block(&state, auth.user_id, &id).await?;
    Ok(Json(sched.rewind_preview(b.id, q.event_id).await?))
}

pub async fn pin(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path((id, event)): Path<(String, String)>,
) -> ApiResult<Json<Vec<SessionEventId>>> {
    let b = block(&state, auth.user_id, &id).await?;
    Ok(Json(
        sched.pin(b.id, parse_id(&event, "event")?, true).await?,
    ))
}

/// Send now: steer a waiting message into the running turn.
pub async fn steer(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path((id, event)): Path<(String, String)>,
) -> ApiResult<Json<turnout_protocol::api::SteerResponse>> {
    let b = block(&state, auth.user_id, &id).await?;
    Ok(Json(
        sched.steer_now(b.id, parse_id(&event, "event")?).await?,
    ))
}

/// `POST /blocks/{id}/family/continue`: the user lets a paused family of chats go on.
pub async fn continue_family(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Block>> {
    let b = block(&state, auth.user_id, &id).await?;
    Ok(Json(sched.continue_family(b.id).await?))
}

/// `POST /blocks/{id}/ports/{port}/stop`: stop what of this chat listens on a port. Only a port
/// the chat reports open can be stopped.
pub async fn stop_port(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path((id, port)): Path<(String, u16)>,
) -> ApiResult<Json<Block>> {
    let b = block(&state, auth.user_id, &id).await?;
    let node = state
        .ports
        .of(b.id)
        .filter(|p| p.open.iter().any(|o| o.port == port))
        .and_then(|_| state.ports.node_for(b.id, port))
        .ok_or_else(|| ApiErr::NotFound(format!("nothing of this chat listens on port {port}")))?;
    sched.stop_port(b.id, node, port).await?;
    Ok(Json(b))
}

#[derive(serde::Deserialize)]
pub struct BgOutputQuery {
    pub lines: Option<u32>,
}

/// `GET /blocks/{id}/bg/{bg_id}/output`: tail output of a chat's ad-hoc background command.
pub async fn bg_output(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path((id, bg_id)): Path<(String, String)>,
    Query(q): Query<BgOutputQuery>,
) -> ApiResult<Json<turnout_protocol::bg::BgOutputResponse>> {
    let b = block(&state, auth.user_id, &id).await?;
    let node = state.bg.node_for(b.id).ok_or_else(|| {
        ApiErr::NotFound(format!("no background command \"{bg_id}\" in this chat"))
    })?;
    let lines = q.lines.unwrap_or(200).clamp(1, 500);
    let output = sched.bg_output(b.id, node, bg_id.clone(), lines).await?;
    Ok(Json(turnout_protocol::bg::BgOutputResponse {
        id: bg_id,
        output,
    }))
}

/// `POST /blocks/{id}/bg/{bg_id}/stop`: stop a chat's ad-hoc background command (or `"all"`).
pub async fn bg_stop(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path((id, bg_id)): Path<(String, String)>,
) -> ApiResult<Json<Block>> {
    let b = block(&state, auth.user_id, &id).await?;
    let node = state.bg.node_for(b.id).ok_or_else(|| {
        ApiErr::NotFound(format!("no background command \"{bg_id}\" in this chat"))
    })?;
    sched.bg_stop(b.id, node, bg_id).await?;
    Ok(Json(b))
}

/// The user takes the chat's screen over or gives it back. Only the node that reports the screen.
pub async fn take_desktop(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    Json(req): Json<turnout_protocol::desktop::DesktopTakeRequest>,
) -> ApiResult<Json<turnout_protocol::desktop::DesktopState>> {
    let b = block(&state, auth.user_id, &id).await?;
    let node = state
        .desktops
        .node_of(b.id)
        .ok_or_else(|| ApiErr::NotFound("the chat has no screen".into()))?;
    Ok(Json(
        sched.take_desktop(b.id, node, req.taken, req.focus).await?,
    ))
}

pub async fn unpin(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path((id, event)): Path<(String, String)>,
) -> ApiResult<Json<Vec<SessionEventId>>> {
    let b = block(&state, auth.user_id, &id).await?;
    Ok(Json(
        sched.pin(b.id, parse_id(&event, "event")?, false).await?,
    ))
}

pub async fn events(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
    Query(q): Query<EventsQuery>,
) -> ApiResult<Json<Vec<SessionEvent>>> {
    let b = block(&state, auth.user_id, &id).await?;
    let limit = q.limit.unwrap_or(1000).clamp(1, 5000);
    Ok(Json(
        db::events::list(&state.db, b.id, q.after_seq.unwrap_or(0), limit).await?,
    ))
}
