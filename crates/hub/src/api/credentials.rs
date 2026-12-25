//! `/credentials`: Settings → Credentials (scoped per user). Values go in, never out;
//! *Use my login* reads them on a node owned by the user, masked first.

use super::{body, parse_id};
use crate::{
    auth::AuthUser,
    credentials as store, db,
    error::{ApiErr, ApiResult},
    scheduler::Scheduler,
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, Query, State, rejection::JsonRejection},
};
use std::sync::Arc;
use turnout_protocol::{
    credentials::{
        AnswerCredentialRequest, CheckCredentialRequest, Credential, CredentialCheck,
        CredentialPreset, LoginPreview, LoginRead, PRESETS, SaveCredentialRequest, preset,
    },
    ids::{BlockId, CredentialId, GrantId, NodeId, UserId},
    model::{Block, IsolationTier, NodeStatus},
    rpc::{DaemonResponse, HubRequest},
};

pub async fn presets() -> Json<Vec<CredentialPreset>> {
    Json(PRESETS.iter().map(CredentialPreset::from).collect())
}

pub async fn list(
    State(state): State<AppState>,
    auth: AuthUser,
) -> ApiResult<Json<Vec<Credential>>> {
    Ok(Json(store::list(&state, auth.user_id).await?))
}

#[derive(serde::Deserialize)]
pub struct LoginQuery {
    node_id: String,
    path: Option<String>,
}

async fn read_login(
    state: &AppState,
    sched: &Scheduler,
    owner: UserId,
    node: NodeId,
    tool: &str,
    path: Option<String>,
    masked: bool,
) -> ApiResult<(LoginRead, String)> {
    if preset(tool).is_none() {
        return Err(ApiErr::NotFound(format!("preset {tool:?}")));
    }
    let n = db::nodes::get_owned(&state.db, node, owner)
        .await?
        .ok_or_else(|| ApiErr::NotFound(format!("node {node}")))?;
    let req = HubRequest::ReadLogin {
        tool: tool.to_owned(),
        path: path.filter(|p| !p.trim().is_empty()),
        masked,
    };
    match sched.ask_node(node, req).await? {
        DaemonResponse::Login(read) => Ok((read, n.name)),
        _ => Err(ApiErr::Conflict("unexpected answer from the node".into())),
    }
}

/// `GET /credentials/presets/{tool}/login?node_id=&path=`
pub async fn login(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(tool): Path<String>,
    Query(q): Query<LoginQuery>,
) -> ApiResult<Json<LoginPreview>> {
    let node: NodeId = parse_id(&q.node_id, "node")?;
    let (read, node_name) =
        read_login(&state, &sched, auth.user_id, node, &tool, q.path, true).await?;
    Ok(Json(LoginPreview {
        node_name,
        env: read.env,
        files: read.files,
        note: read.note,
    }))
}

async fn save(
    state: &AppState,
    sched: &Scheduler,
    owner: UserId,
    id: Option<CredentialId>,
    mut req: SaveCredentialRequest,
) -> ApiResult<Credential> {
    let read = match req.from_node.take() {
        Some(node) => {
            let (read, name) =
                read_login(state, sched, owner, node, &req.tool, req.path.take(), false).await?;
            if read.env.is_empty() && read.files.is_empty() {
                return Err(ApiErr::Conflict(
                    read.note
                        .unwrap_or_else(|| format!("{name} has no login for this")),
                ));
            }
            Some((read, name))
        }
        None => None,
    };
    let row = store::save(state, owner, id, req, read).await?;
    if id.is_some() {
        sched.credential_changed(&row).await?;
    }
    store::view(state, row).await
}

pub async fn create(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    req: Result<Json<SaveCredentialRequest>, JsonRejection>,
) -> ApiResult<Json<Credential>> {
    Ok(Json(
        save(&state, &sched, auth.user_id, None, body(req)?).await?,
    ))
}

pub async fn update(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<SaveCredentialRequest>, JsonRejection>,
) -> ApiResult<Json<Credential>> {
    let id: CredentialId = parse_id(&id, "credential")?;
    Ok(Json(
        save(&state, &sched, auth.user_id, Some(id), body(req)?).await?,
    ))
}

async fn row(
    state: &AppState,
    owner: UserId,
    id: &str,
) -> ApiResult<db::credentials::CredentialRow> {
    let id: CredentialId = parse_id(id, "credential")?;
    db::credentials::get_owned(&state.db, id, owner)
        .await?
        .ok_or_else(|| ApiErr::NotFound(format!("credential {id}")))
}

pub async fn delete(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Credential>> {
    let c = row(&state, auth.user_id, &id).await?;
    sched.remove_credential_everywhere(c.id).await?;
    let view = store::view(&state, c.clone()).await?;
    db::credentials::delete(&state.db, c.id).await?;
    Ok(Json(view))
}

/// `POST /credentials/{id}/remove-everywhere`
pub async fn remove_everywhere(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Credential>> {
    let c = row(&state, auth.user_id, &id).await?;
    sched.remove_credential_everywhere(c.id).await?;
    Ok(Json(store::view(&state, c).await?))
}

/// `POST /credentials/{id}/check`: on the node given, else on an online computer owned by the user.
pub async fn check(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<CheckCredentialRequest>, JsonRejection>,
) -> ApiResult<Json<CredentialCheck>> {
    let req = body(req)?;
    let c = row(&state, auth.user_id, &id).await?;
    let check = c
        .check_cmd
        .clone()
        .ok_or_else(|| ApiErr::BadRequest(format!("\"{}\" has no check command", c.name)))?;
    let fits = |n: &turnout_protocol::model::Node| match n.isolation_tier {
        IsolationTier::Host => c.on_computers,
        IsolationTier::Sandboxed => c.in_sandboxes,
    };
    let node = match req.node_id {
        Some(id) => db::nodes::get_owned(&state.db, id, auth.user_id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("node {id}")))?,
        None => db::nodes::list_for_user(&state.db, auth.user_id)
            .await?
            .into_iter()
            .filter(|n| n.status == NodeStatus::Online && n.capabilities.runner.is_some())
            .find(|n| fits(n) && n.isolation_tier == IsolationTier::Host)
            .ok_or_else(|| ApiErr::NodeOffline("no computer is online to check it on".into()))?,
    };
    if !fits(&node) {
        return Err(ApiErr::Conflict(format!(
            "\"{}\" is not allowed on {}",
            c.name, node.name
        )));
    }
    let credential = store::delivered(&state, &c).await?;
    let answer = sched
        .ask_node(node.id, HubRequest::CheckCredential { check, credential })
        .await?;
    match answer {
        DaemonResponse::Checked { ok, output } => Ok(Json(CredentialCheck {
            node_name: node.name,
            ok,
            output,
        })),
        _ => Err(ApiErr::Conflict("unexpected answer from the node".into())),
    }
}

/// `POST /blocks/{block_id}/credential-requests/{request_id}`
pub async fn answer(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path((block, request)): Path<(String, String)>,
    req: Result<Json<AnswerCredentialRequest>, JsonRejection>,
) -> ApiResult<Json<Block>> {
    let req = body(req)?;
    let block: BlockId = parse_id(&block, "chat")?;
    db::blocks::get_owned(&state.db, block, auth.user_id)
        .await?
        .ok_or_else(|| ApiErr::NotFound(format!("block {block}")))?;
    let request: GrantId = parse_id(&request, "request")?;
    Ok(Json(
        sched.answer_credential(block, request, req.allow).await?,
    ))
}
