//! `/agent-access`: what each agent gets injected (API keys, config files, MCP servers,
//! instructions), edited entry by entry. A friendlier view of the encrypted harness
//! profiles in [`super::harness`]: responses carry names, never values.

use super::{body, harness::upsert_profile, parse_id};
use crate::{
    crypto, db,
    error::{ApiErr, ApiResult},
    scheduler::Scheduler,
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, State, rejection::JsonRejection},
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Component, sync::Arc};
use turnout_protocol::{
    api::{
        AgentAccess, AgentConfigItem, ImportAgentConfigRequest, UpdateAgentAccessRequest,
        UpsertHarnessProfileRequest,
    },
    ids::{HarnessProfileId, NodeId},
    model::{HarnessKind, HarnessProfileMeta, HarnessProfileSecret},
    rpc::{DaemonResponse, HubRequest},
};

type Bound = Option<(HarnessProfileMeta, HarnessProfileSecret)>;

async fn load(state: &AppState, id: HarnessProfileId) -> ApiResult<Bound> {
    let Some(meta) = db::harness::get_meta(&state.db, id).await? else {
        return Ok(None);
    };
    let Some(blob) = db::harness::get_blob(&state.db, id).await? else {
        return Ok(None);
    };
    let secret = crypto::SecretKey::from_hex(&state.config.secret_key)
        .and_then(|key| crypto::decrypt_profile(&key, id, &blob))
        .map_err(|e| {
            ApiErr::Conflict(format!(
                "the profile \"{}\" can't be decrypted ({e}). Was TURNOUT_SECRET_KEY changed? \
                 Delete the profile to start over.",
                meta.name
            ))
        })?;
    Ok(Some((meta, secret)))
}

async fn bindings(state: &AppState) -> ApiResult<BTreeMap<&'static str, HarnessProfileId>> {
    let mut out = BTreeMap::new();
    for h in HarnessKind::ALL {
        if let Some(id) = db::harness::binding_for(&state.db, *h).await? {
            out.insert(h.as_str(), id);
        }
    }
    Ok(out)
}

fn mcp_map(v: &Value) -> serde_json::Map<String, Value> {
    v["mcpServers"].as_object().cloned().unwrap_or_default()
}

async fn view(state: &AppState, harness: HarnessKind) -> ApiResult<AgentAccess> {
    let bound = bindings(state).await?;
    let id = bound.get(harness.as_str()).copied();
    let shared_with = HarnessKind::ALL
        .iter()
        .copied()
        .filter(|h| *h != harness && id.is_some() && bound.get(h.as_str()) == id.as_ref())
        .collect();
    let profile = match id {
        Some(id) => load(state, id).await?,
        None => None,
    };
    let (meta, secret) = profile.map_or((None, HarnessProfileSecret::default()), |(m, s)| {
        (Some(m), s)
    });
    Ok(AgentAccess {
        harness,
        updated_at: meta.as_ref().map(|m| m.updated_at),
        profile_name: meta.map(|m| m.name),
        shared_with,
        env: secret.env.into_keys().collect(),
        files: secret.files.into_keys().collect(),
        mcp_servers: mcp_map(&secret.mcp_servers).keys().cloned().collect(),
        instructions: secret.global_instructions.filter(|s| !s.trim().is_empty()),
    })
}

pub async fn list(State(state): State<AppState>) -> ApiResult<Json<Vec<AgentAccess>>> {
    let mut out = Vec::new();
    for h in HarnessKind::ALL {
        out.push(view(&state, *h).await?);
    }
    Ok(Json(out))
}

fn check_env_name(k: &str) -> ApiResult<()> {
    let ok = k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && k.bytes().next().is_some_and(|b| !b.is_ascii_digit());
    ok.then_some(())
        .ok_or_else(|| ApiErr::BadRequest(format!("{k:?} is not a valid variable name")))
}

fn check_path(p: &str) -> ApiResult<()> {
    let ok = !p.is_empty()
        && std::path::Path::new(p)
            .components()
            .all(|c| matches!(c, Component::Normal(_)));
    ok.then_some(()).ok_or_else(|| {
        ApiErr::BadRequest(format!(
            "{p:?} must be a path relative to the home directory, like .claude/settings.json"
        ))
    })
}

/// Merge `req` into the profile bound to `harness`, creating and binding one if needed.
async fn apply(
    state: &AppState,
    harness: HarnessKind,
    req: UpdateAgentAccessRequest,
) -> ApiResult<AgentAccess> {
    for k in req.env.keys() {
        check_env_name(k)?;
    }
    for p in req.files.keys() {
        check_path(p)?;
    }
    for (name, v) in &req.mcp_servers {
        if name.trim().is_empty() || !(v.is_null() || v.is_object()) {
            return Err(ApiErr::BadRequest(format!(
                "MCP server {name:?} must be a JSON object"
            )));
        }
    }
    // Read-modify-write of an encrypted blob: one at a time.
    static EDITING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _g = EDITING.lock().await;

    let id = match db::harness::binding_for(&state.db, harness).await? {
        Some(id) => Some(id),
        None => db::harness::get_meta_by_name(&state.db, harness.as_str())
            .await?
            .map(|m| m.id),
    };
    let current = match id {
        Some(id) => load(state, id).await?,
        None => None,
    };
    let (name, mut secret) = current.map_or_else(
        || (harness.as_str().to_owned(), HarnessProfileSecret::default()),
        |(m, s)| (m.name, s),
    );
    let merge = |into: &mut BTreeMap<String, String>, patch: BTreeMap<String, Option<String>>| {
        for (k, v) in patch {
            match v {
                Some(v) => into.insert(k, v),
                None => into.remove(&k),
            };
        }
    };
    merge(&mut secret.env, req.env);
    merge(&mut secret.files, req.files);
    if !req.mcp_servers.is_empty() {
        let mut servers = mcp_map(&secret.mcp_servers);
        for (k, v) in req.mcp_servers {
            if v.is_null() {
                servers.remove(&k);
            } else {
                servers.insert(k, v);
            }
        }
        secret.mcp_servers = json!({ "mcpServers": servers });
    }
    if let Some(text) = req.instructions {
        secret.global_instructions = Some(text).filter(|t| !t.trim().is_empty());
    }
    upsert_profile(
        state,
        UpsertHarnessProfileRequest {
            name,
            secret,
            bind_harnesses: vec![harness],
        },
    )
    .await?;
    view(state, harness).await
}

pub async fn update(
    State(state): State<AppState>,
    Path(harness): Path<String>,
    req: Result<Json<UpdateAgentAccessRequest>, JsonRejection>,
) -> ApiResult<Json<AgentAccess>> {
    let req = body(req)?;
    let harness: HarnessKind = parse_id(&harness, "agent")?;
    Ok(Json(apply(&state, harness, req).await?))
}

/// Known agent config files on a node (no contents).
pub async fn scan(
    Extension(sched): Extension<Arc<Scheduler>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<AgentConfigItem>>> {
    let id: NodeId = parse_id(&id, "node")?;
    match sched.ask_node(id, HubRequest::ScanAgentConfig).await? {
        DaemonResponse::AgentConfig(items) => Ok(Json(items)),
        _ => Err(ApiErr::Conflict("unexpected answer from the node".into())),
    }
}

/// Copy config files from a node into the agent's encrypted profile. Contents go from the
/// node to the Hub; the browser only names them.
pub async fn import(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    Path(id): Path<String>,
    req: Result<Json<ImportAgentConfigRequest>, JsonRejection>,
) -> ApiResult<Json<AgentAccess>> {
    let req = body(req)?;
    let id: NodeId = parse_id(&id, "node")?;
    if req.paths.is_empty() {
        return Err(ApiErr::BadRequest("pick at least one file".into()));
    }
    let res = sched
        .ask_node(
            id,
            HubRequest::ReadAgentConfig {
                harness: req.harness,
                paths: req.paths,
            },
        )
        .await?;
    let DaemonResponse::AgentConfigFiles(files) = res else {
        return Err(ApiErr::Conflict("unexpected answer from the node".into()));
    };
    let patch = UpdateAgentAccessRequest {
        files: files.0.into_iter().map(|(p, c)| (p, Some(c))).collect(),
        ..Default::default()
    };
    Ok(Json(apply(&state, req.harness, patch).await?))
}
