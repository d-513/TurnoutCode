//! `/projects/{id}/blocks` and `/blocks/**` handlers.

use super::{body, parse_id};
use crate::{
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
        UpdateBlockRequest,
    },
    ids::{BlockId, ProjectId},
    model::{Block, BlockStatus, IsolationTier, SessionEvent},
    now_ms,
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

async fn block(state: &AppState, id: &str) -> ApiResult<Block> {
    let id: BlockId = parse_id(id, "block")?;
    db::blocks::get(&state.db, id)
        .await?
        .ok_or_else(|| ApiErr::NotFound(format!("block {id}")))
}

pub async fn list(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<ListQuery>,
) -> ApiResult<Json<Page<Block>>> {
    let pid: ProjectId = parse_id(&id, "project")?;
    db::projects::get(&state.db, pid)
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
    State(_state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    Path(id): Path<String>,
    req: Result<Json<CreateBlockRequest>, JsonRejection>,
) -> ApiResult<Json<Block>> {
    let req = body(req)?;
    let project_id: ProjectId = parse_id(&id, "project")?;
    let b = sched
        .create_block(NewBlock {
            project_id,
            title: req.title,
            kind: req.kind,
            branch: req.branch.trim().to_owned(),
            parent_branch: req
                .parent_branch
                .map(|b| b.trim().to_owned())
                .filter(|b| !b.is_empty()),
            harness: req.harness,
            permission_mode: req.permission_mode,
            target_node_id: req.target_node_id,
            plan_mode: req.plan_mode,
            prompt: req.prompt,
            depends_on: req.depends_on,
            submit: true,
        })
        .await?;
    Ok(Json(b))
}

pub async fn detail(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<BlockDetail>> {
    let b = block(&state, &id).await?;
    let db = &state.db;
    let dependencies = db::blocks::deps_touching(db, b.id).await?;
    let lease = db::leases::get(db, b.project_id, &b.branch).await?;
    let workspace = match b.target_node_id {
        Some(n) => db::workspaces::get(db, n, b.project_id, &b.branch).await?,
        None => db::workspaces::latest_for_branch(db, b.project_id, &b.branch).await?,
    };
    let pr = db::prs::for_branch(db, b.project_id, &b.branch).await?;
    Ok(Json(BlockDetail {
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
    Path(id): Path<String>,
    req: Result<Json<UpdateBlockRequest>, JsonRejection>,
) -> ApiResult<Json<Block>> {
    let req = body(req)?;
    let mut b = block(&state, &id).await?;
    let active = matches!(b.status, BlockStatus::Running | BlockStatus::NeedsApproval);
    if let Some(t) = req.title {
        let t = t.trim();
        if t.is_empty() {
            return Err(ApiErr::BadRequest("title must not be empty".into()));
        }
        b.title = t.to_owned();
    }
    if let Some(h) = req.harness
        && h != b.harness
    {
        if active {
            return Err(ApiErr::Conflict(
                "block is running; use the `handoff` action to switch harness".into(),
            ));
        }
        b.harness = h;
    }
    if let Some(m) = req.permission_mode
        && m != b.permission_mode
    {
        if active {
            return Err(ApiErr::Conflict(
                "cannot change permissions of a running block".into(),
            ));
        }
        b.permission_mode = m;
    }
    let mut retarget = None;
    if let Some(n) = req.target_node_id
        && Some(n) != b.target_node_id
    {
        if active {
            return Err(ApiErr::Conflict(
                "cannot move a running block; cancel it first".into(),
            ));
        }
        let node = db::nodes::get(&state.db, n)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("node {n}")))?;
        b.target_node_id = Some(n);
        retarget = Some(node.isolation_tier == IsolationTier::Sandboxed);
    }
    b.updated_at = now_ms();
    db::blocks::save(&state.db, &b).await?;
    if let Some(sandboxed) = retarget {
        db::blocks::set_sandbox_only(&state.db, b.id, sandboxed).await?;
        db::leases::dequeue_block(&state.db, b.id).await?;
    }
    sched.emit_block(b.id).await;
    if retarget.is_some() && b.status == BlockStatus::QueuedForLease {
        sched.schedule().await?;
    }
    Ok(Json(block(&state, &id).await?))
}

pub async fn action(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    Path(id): Path<String>,
    req: Result<Json<BlockActionRequest>, JsonRejection>,
) -> ApiResult<Json<Block>> {
    let req = body(req)?;
    let b = block(&state, &id).await?;
    let out = match req.action {
        BlockAction::Run => sched.run(b.id).await?,
        BlockAction::Cancel => sched.cancel(b.id).await?,
        BlockAction::Approve { request_id, choice } => {
            sched.approve(b.id, request_id, choice).await?
        }
        BlockAction::Reject { request_id } => sched.reject(b.id, request_id).await?,
        BlockAction::RunHere => sched.run_here(b.id).await?,
        BlockAction::ExplodeToGraph => sched.explode(b.id).await?,
        BlockAction::Handoff { to } => sched.handoff(b.id, to).await?,
        BlockAction::Snapshot => sched.snapshot(b.id).await?,
        BlockAction::Rebase => sched.rebase(b.id).await?,
    };
    Ok(Json(out))
}

pub async fn prompt(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    Path(id): Path<String>,
    req: Result<Json<PromptRequest>, JsonRejection>,
) -> ApiResult<Json<SessionEvent>> {
    let req = body(req)?;
    let b = block(&state, &id).await?;
    Ok(Json(sched.prompt(b.id, req.text).await?))
}

pub async fn events(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<EventsQuery>,
) -> ApiResult<Json<Vec<SessionEvent>>> {
    let b = block(&state, &id).await?;
    let limit = q.limit.unwrap_or(1000).clamp(1, 5000);
    Ok(Json(
        db::events::list(&state.db, b.id, q.after_seq.unwrap_or(0), limit).await?,
    ))
}
