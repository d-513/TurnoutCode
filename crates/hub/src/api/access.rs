//! `/agent-access`: what each agent gets injected (variables, config files, MCP servers,
//! instructions), edited entry by entry. Its login is a credential (`crate::credentials`). A friendlier view of the encrypted harness
//! profiles in [`super::harness`]: responses carry names, never values. [`sync`] compares that
//! with what each runner has (by hash), [`entry`] shows one entry with its secrets masked.

use super::{body, harness::upsert_profile, parse_id};
use crate::{
    auth::AuthUser,
    crypto, db,
    error::{ApiErr, ApiResult},
    scheduler::Scheduler,
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, Query, State, rejection::JsonRejection},
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Component, sync::Arc, time::Duration};
use turnout_protocol::{
    agent_setup::{self, INSTRUCTIONS, MCP_PREFIX, content_hash, mcp_hash},
    api::{
        AgentAccess, AgentConfigItem, AgentEntryContent, AgentEntryKind, AgentNodeSync,
        AgentSyncEntry, AgentSyncReport, AgentSyncState, ImportAgentConfigRequest,
        SharedAgentAccess, UpdateAgentAccessRequest, UpsertHarnessProfileRequest,
    },
    credentials,
    ids::{HarnessProfileId, NodeId, UserId},
    model::{HarnessKind, HarnessProfileMeta, HarnessProfileSecret, IsolationTier, Node},
    rpc::{AgentSetupEntry, AgentSetupScan, DaemonResponse, HubRequest},
};

type Bound = Option<(HarnessProfileMeta, HarnessProfileSecret)>;

/// Reserved profile name holding the user's shared all-agents setup layer.
pub const SHARED_PROFILE_NAME: &str = "__shared__";

/// Load the user's shared all-agents setup, if any.
pub async fn load_shared(state: &AppState, owner: UserId) -> ApiResult<Bound> {
    let Some(meta) = db::harness::get_meta_by_name(&state.db, owner, SHARED_PROFILE_NAME).await?
    else {
        return Ok(None);
    };
    load(state, owner, meta.id).await
}

/// Merge the shared all-agents setup (`base`) with an agent-specific override (`over`).
/// Agent-specific entries win on key collisions; instructions concatenate shared then override.
pub fn merge_profiles(
    base: Option<HarnessProfileSecret>,
    over: Option<HarnessProfileSecret>,
) -> Option<HarnessProfileSecret> {
    match (base, over) {
        (None, None) => None,
        (Some(b), None) => Some(b),
        (None, Some(o)) => Some(o),
        (Some(mut b), Some(o)) => {
            b.env.extend(o.env);
            b.files.extend(o.files);
            let mut servers = mcp_map(&b.mcp_servers);
            for (k, v) in mcp_map(&o.mcp_servers) {
                servers.insert(k, v);
            }
            if !servers.is_empty() {
                b.mcp_servers = json!({ "mcpServers": servers });
            }
            b.global_instructions = match (
                b.global_instructions.filter(|s| !s.trim().is_empty()),
                o.global_instructions.filter(|s| !s.trim().is_empty()),
            ) {
                (Some(a), Some(c)) => Some(format!("{a}\n\n{c}")),
                (a, c) => a.or(c),
            };
            Some(b)
        }
    }
}

async fn load(state: &AppState, owner: UserId, id: HarnessProfileId) -> ApiResult<Bound> {
    let Some(meta) = db::harness::get_meta(&state.db, owner, id).await? else {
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

async fn bindings(
    state: &AppState,
    owner: UserId,
) -> ApiResult<BTreeMap<&'static str, HarnessProfileId>> {
    let mut out = BTreeMap::new();
    for h in HarnessKind::ALL {
        if let Some(id) = db::harness::binding_for(&state.db, owner, *h).await? {
            out.insert(h.as_str(), id);
        }
    }
    Ok(out)
}

fn mcp_map(v: &Value) -> serde_json::Map<String, Value> {
    v["mcpServers"].as_object().cloned().unwrap_or_default()
}

async fn view(state: &AppState, owner: UserId, harness: HarnessKind) -> ApiResult<AgentAccess> {
    let bound = bindings(state, owner).await?;
    let id = bound.get(harness.as_str()).copied();
    let shared_with = HarnessKind::ALL
        .iter()
        .copied()
        .filter(|h| *h != harness && id.is_some() && bound.get(h.as_str()) == id.as_ref())
        .collect();
    let profile = match id {
        Some(id) => load(state, owner, id).await?,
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

pub async fn list(
    State(state): State<AppState>,
    auth: AuthUser,
) -> ApiResult<Json<Vec<AgentAccess>>> {
    let mut out = Vec::new();
    for h in HarnessKind::ALL {
        out.push(view(&state, auth.user_id, *h).await?);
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

/// Merge `req` into the profile bound to `harness` for `owner`, creating and binding one if needed.
async fn apply(
    state: &AppState,
    owner: UserId,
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

    let id = match db::harness::binding_for(&state.db, owner, harness).await? {
        Some(id) => Some(id),
        None => db::harness::get_meta_by_name(&state.db, owner, harness.as_str())
            .await?
            .map(|m| m.id),
    };
    let current = match id {
        Some(id) => load(state, owner, id).await?,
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
        owner,
        UpsertHarnessProfileRequest {
            name,
            secret,
            bind_harnesses: vec![harness],
        },
    )
    .await?;
    view(state, owner, harness).await
}

/// `GET /api/v1/agent-access/shared`: shared setup applied to every agent before per-agent overrides.
pub async fn get_shared(
    State(state): State<AppState>,
    auth: AuthUser,
) -> ApiResult<Json<SharedAgentAccess>> {
    Ok(Json(view_shared(&state, auth.user_id).await?))
}

async fn view_shared(state: &AppState, owner: UserId) -> ApiResult<SharedAgentAccess> {
    let (meta, secret) = load_shared(state, owner)
        .await?
        .map_or((None, HarnessProfileSecret::default()), |(m, s)| {
            (Some(m), s)
        });
    Ok(SharedAgentAccess {
        env: secret.env.into_keys().collect(),
        files: secret.files.into_keys().collect(),
        mcp_servers: mcp_map(&secret.mcp_servers).keys().cloned().collect(),
        instructions: secret.global_instructions.filter(|s| !s.trim().is_empty()),
        updated_at: meta.map(|m| m.updated_at),
    })
}

/// `PATCH /api/v1/agent-access/shared`: edit the shared all-agents setup layer.
pub async fn update_shared(
    State(state): State<AppState>,
    auth: AuthUser,
    req: Result<Json<UpdateAgentAccessRequest>, JsonRejection>,
) -> ApiResult<Json<SharedAgentAccess>> {
    let req = body(req)?;
    for (k, v) in &req.env {
        check_env_name(k)?;
        if v.is_some()
            && let Some(p) = turnout_protocol::credentials::login_variable(k)
        {
            return Err(ApiErr::BadRequest(format!(
                "{k} is a login: add it as a credential (Settings → Credentials, {}).",
                p.label
            )));
        }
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
    static SHARED_EDITING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _g = SHARED_EDITING.lock().await;

    let mut secret = load_shared(&state, auth.user_id)
        .await?
        .map_or_else(HarnessProfileSecret::default, |(_, s)| s);
    for (k, v) in req.env {
        match v {
            Some(v) => secret.env.insert(k, v),
            None => secret.env.remove(&k),
        };
    }
    for (k, v) in req.files {
        match v {
            Some(v) => secret.files.insert(k, v),
            None => secret.files.remove(&k),
        };
    }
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
        &state,
        auth.user_id,
        UpsertHarnessProfileRequest {
            name: SHARED_PROFILE_NAME.to_owned(),
            secret,
            bind_harnesses: Vec::new(),
        },
    )
    .await?;
    Ok(Json(view_shared(&state, auth.user_id).await?))
}

pub async fn update(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(harness): Path<String>,
    req: Result<Json<UpdateAgentAccessRequest>, JsonRejection>,
) -> ApiResult<Json<AgentAccess>> {
    let req = body(req)?;
    let harness: HarnessKind = parse_id(&harness, "agent")?;
    for (k, v) in &req.env {
        if v.is_some()
            && let Some(p) = turnout_protocol::credentials::login_variable(k)
        {
            return Err(ApiErr::BadRequest(format!(
                "{k} is a login: add it as a credential (Settings → Credentials, {}). Agents' \
                 logins live there, so every chat that may have it gets it, and nowhere else.",
                p.label
            )));
        }
    }
    Ok(Json(apply(&state, auth.user_id, harness, req).await?))
}

/// Known agent config files on a node owned by the user (no contents).
pub async fn scan(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<AgentConfigItem>>> {
    let id: NodeId = parse_id(&id, "node")?;
    db::nodes::get_owned(&state.db, id, auth.user_id)
        .await?
        .ok_or_else(|| ApiErr::NotFound(format!("node {id}")))?;
    match sched.ask_node(id, HubRequest::ScanAgentConfig).await? {
        DaemonResponse::AgentConfig(items) => Ok(Json(items)),
        _ => Err(ApiErr::Conflict("unexpected answer from the node".into())),
    }
}

/// Copy config files and single MCP servers (`mcp:<name>`) from a node into the agent's encrypted profile.
pub async fn import(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<ImportAgentConfigRequest>, JsonRejection>,
) -> ApiResult<Json<AgentAccess>> {
    let req = body(req)?;
    let id: NodeId = parse_id(&id, "node")?;
    db::nodes::get_owned(&state.db, id, auth.user_id)
        .await?
        .ok_or_else(|| ApiErr::NotFound(format!("node {id}")))?;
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
    let mut patch = UpdateAgentAccessRequest::default();
    for (path, content) in files.0 {
        if let Some(name) = path.strip_prefix(MCP_PREFIX) {
            let def = serde_json::from_str(&content)
                .map_err(|_| ApiErr::Conflict("unexpected answer from the node".into()))?;
            patch.mcp_servers.insert(name.to_owned(), def);
        } else {
            patch.files.insert(path, Some(content));
        }
    }
    Ok(Json(apply(&state, auth.user_id, req.harness, patch).await?))
}

// ---------------------------------------------------------------------------
// Sync report
// ---------------------------------------------------------------------------

/// How long a node may take to look at its files. Nobody wants to wait for a sleeping laptop.
const INSPECT_TIMEOUT: Duration = Duration::from_secs(4);

/// The profile bound to `harness` for `owner`, if any.
async fn bound_secret(
    state: &AppState,
    owner: UserId,
    harness: HarnessKind,
) -> ApiResult<Option<HarnessProfileSecret>> {
    Ok(
        match db::harness::binding_for(&state.db, owner, harness).await? {
            Some(id) => load(state, owner, id).await?.map(|(_, s)| s),
            None => None,
        },
    )
}

/// What Turnout has, in the form nodes report theirs.
fn turnout_entries(secret: &HarnessProfileSecret, nonce: &[u8; 32]) -> Vec<AgentSetupEntry> {
    let entry = |kind, name: &str, hash| AgentSetupEntry {
        kind,
        name: name.to_owned(),
        hash,
    };
    let mut out = Vec::new();
    for (k, v) in &secret.env {
        out.push(entry(AgentEntryKind::Variable, k, content_hash(nonce, v)));
    }
    for (path, text) in &secret.files {
        out.push(entry(AgentEntryKind::File, path, content_hash(nonce, text)));
    }
    for (name, def) in mcp_map(&secret.mcp_servers) {
        out.push(entry(
            AgentEntryKind::McpServer,
            &name,
            mcp_hash(nonce, &def),
        ));
    }
    if let Some(text) = &secret.global_instructions
        && !text.trim().is_empty()
    {
        out.push(entry(
            AgentEntryKind::Instructions,
            INSTRUCTIONS,
            content_hash(nonce, text),
        ));
    }
    out
}

/// In a sandbox everything of Turnout's is put in place when a chat starts and removed after
/// it. On a computer that goes for variables, MCP servers and instructions, while files are
/// never written, so there the user's own copy is what counts.
fn compare(
    ours: &[AgentSetupEntry],
    theirs: &[AgentSetupEntry],
    sandbox: bool,
) -> Vec<AgentSyncEntry> {
    let find = |list: &[AgentSetupEntry], e: &AgentSetupEntry| {
        list.iter()
            .find(|o| o.kind == e.kind && o.name == e.name)
            .map(|o| o.hash.clone())
    };
    let ours_there = ours.iter().map(|e| {
        let per_chat = sandbox || e.kind != AgentEntryKind::File;
        let state = match find(theirs, e) {
            _ if sandbox => AgentSyncState::PerChat,
            Some(hash) if hash == e.hash => AgentSyncState::InSync,
            Some(_) => AgentSyncState::Differs,
            None if per_chat => AgentSyncState::PerChat,
            None => AgentSyncState::OnlyTurnout,
        };
        (e, state)
    });
    let only_there = theirs
        .iter()
        .filter(|e| find(ours, e).is_none())
        .map(|e| (e, AgentSyncState::OnlyNode));
    let mut out: Vec<AgentSyncEntry> = ours_there
        .chain(only_there)
        .map(|(e, state)| AgentSyncEntry {
            kind: e.kind,
            name: e.name.clone(),
            state,
        })
        .collect();
    out.sort_by(|a, b| (a.kind as u8, &a.name).cmp(&(b.kind as u8, &b.name)));
    out
}

/// Where an agent gets a login from the credentials: on computers (variables; files there are the
/// computer's own), in sandboxes.
#[derive(Clone, Copy, Default)]
struct Logins {
    computers: bool,
    sandboxes: bool,
}

async fn logins(state: &AppState, owner: UserId, harness: HarnessKind) -> ApiResult<Logins> {
    let mut out = Logins::default();
    for c in db::credentials::list_for_user(&state.db, owner).await? {
        if !credentials::agents_of(&c.tool).contains(&harness) {
            continue;
        }
        let vars = agent_setup::login_vars(harness)
            .iter()
            .any(|v| c.env_names.iter().any(|n| n == v));
        out.computers |= c.on_computers && vars;
        out.sandboxes |= c.in_sandboxes && (vars || !c.file_paths.is_empty());
    }
    Ok(out)
}

async fn sync_node(
    sched: &Scheduler,
    harness: HarnessKind,
    secret: Option<&HarnessProfileSecret>,
    logins: Logins,
    node: Node,
) -> AgentNodeSync {
    let sandbox = node.isolation_tier == IsolationTier::Sandboxed;
    let mut nonce = [0; 32];
    rand::fill(&mut nonce);
    let ask = sched.ask_node(node.id, HubRequest::InspectAgentSetup { harness, nonce });
    let scan: Option<AgentSetupScan> = match tokio::time::timeout(INSPECT_TIMEOUT, ask).await {
        Ok(Ok(DaemonResponse::AgentSetup(scan))) => Some(scan),
        _ => None,
    };
    let reachable = scan.is_some();
    let ours = secret
        .map(|s| turnout_entries(s, &nonce))
        .unwrap_or_default();
    let theirs = scan
        .as_ref()
        .map(|s| s.entries.as_slice())
        .unwrap_or_default();

    let from_turnout = if sandbox {
        logins.sandboxes
    } else {
        logins.computers
    };
    // With a profile, a sandboxed agent doesn't look at the sandbox's own home directory.
    let own_login = scan.as_ref().is_some_and(|s| s.signed_in)
        && (!sandbox || (secret.is_none() && !logins.sandboxes));
    let listed = node
        .capabilities
        .runner
        .as_ref()
        .is_some_and(|r| r.harnesses.contains(&harness));
    AgentNodeSync {
        node_id: node.id,
        node_name: node.name,
        sandbox,
        reachable,
        installed: scan.as_ref().map_or(listed, |s| s.installed),
        signed_in: reachable && (!agent_setup::needs_login(harness) || from_turnout || own_login),
        entries: if reachable {
            compare(&ours, theirs, sandbox)
        } else {
            Vec::new()
        },
    }
}

/// `GET /agent-access/{harness}/sync`
pub async fn sync(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(harness): Path<String>,
) -> ApiResult<Json<AgentSyncReport>> {
    let harness: HarnessKind = parse_id(&harness, "agent")?;
    let secret = bound_secret(&state, auth.user_id, harness).await?;
    let runners = db::nodes::list_for_user(&state.db, auth.user_id)
        .await?
        .into_iter()
        .filter(|n| n.capabilities.runner.is_some());
    let logins = logins(&state, auth.user_id, harness).await?;
    let nodes = futures::future::join_all(
        runners.map(|n| sync_node(&sched, harness, secret.as_ref(), logins, n)),
    )
    .await;
    Ok(Json(AgentSyncReport { harness, nodes }))
}

#[derive(serde::Deserialize)]
pub struct EntryQuery {
    kind: AgentEntryKind,
    name: String,
    node_id: Option<String>,
}

/// `GET /agent-access/{harness}/entry`
pub async fn entry(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    auth: AuthUser,
    Path(harness): Path<String>,
    Query(q): Query<EntryQuery>,
) -> ApiResult<Json<AgentEntryContent>> {
    let harness: HarnessKind = parse_id(&harness, "agent")?;
    if let Some(id) = q.node_id.as_deref().filter(|s| !s.is_empty()) {
        let id: NodeId = parse_id(id, "node")?;
        db::nodes::get_owned(&state.db, id, auth.user_id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("node {id}")))?;
        let req = HubRequest::ReadAgentEntry {
            harness,
            kind: q.kind,
            name: q.name,
        };
        let answer = tokio::time::timeout(INSPECT_TIMEOUT, sched.ask_node(id, req))
            .await
            .map_err(|_| ApiErr::NodeOffline("this node doesn't answer".into()))??;
        return match answer {
            DaemonResponse::AgentEntry(e) => Ok(Json(e)),
            _ => Err(ApiErr::Conflict("unexpected answer from the node".into())),
        };
    }
    let secret = bound_secret(&state, auth.user_id, harness)
        .await?
        .unwrap_or_default();
    let missing = || ApiErr::NotFound(format!("{:?}", q.name));
    let hidden = (None, true);
    let shown = |(text, masked): (String, bool)| (Some(text), masked);
    let (content, masked) = match q.kind {
        AgentEntryKind::Variable => {
            secret.env.get(&q.name).ok_or_else(missing)?;
            hidden
        }
        AgentEntryKind::File => {
            let text = secret.files.get(&q.name).ok_or_else(missing)?;
            shown(agent_setup::mask_file(&q.name, text))
        }
        AgentEntryKind::McpServer => {
            let servers = mcp_map(&secret.mcp_servers);
            shown(agent_setup::mask_json(
                servers.get(&q.name).ok_or_else(missing)?,
            ))
        }
        AgentEntryKind::Instructions => shown(agent_setup::mask_text(
            secret.global_instructions.as_deref().ok_or_else(missing)?,
        )),
    };
    Ok(Json(AgentEntryContent {
        kind: q.kind,
        name: q.name,
        content,
        masked,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comparison_tells_where_things_are() {
        let nonce = [1; 32];
        let secret = HarnessProfileSecret {
            env: [("KEY".to_owned(), "k".to_owned())].into(),
            files: [
                (".claude/settings.json", "{}"),
                (".claude/CLAUDE.md", "a"),
                (".claude/agents/x.md", "x"),
            ]
            .map(|(p, c)| (p.to_owned(), c.to_owned()))
            .into(),
            mcp_servers: json!({"mcpServers": {
                "same": {"type": "stdio", "command": "x"},
                "other": {"command": "x"},
                "ours": {"command": "x"},
            }}),
            global_instructions: Some("be nice".into()),
        };
        let ours = turnout_entries(&secret, &nonce);
        let e = |kind, name: &str, hash: String| AgentSetupEntry {
            kind,
            name: name.into(),
            hash,
        };
        use AgentEntryKind::*;
        let theirs = vec![
            e(File, ".claude/settings.json", content_hash(&nonce, "{}")),
            e(File, ".claude/CLAUDE.md", content_hash(&nonce, "b")),
            e(
                McpServer,
                "same",
                mcp_hash(&nonce, &json!({"command": "x"})),
            ),
            e(
                McpServer,
                "other",
                mcp_hash(&nonce, &json!({"command": "y"})),
            ),
            e(
                McpServer,
                "theirs",
                mcp_hash(&nonce, &json!({"command": "y"})),
            ),
        ];
        let states = |sandbox| -> BTreeMap<String, AgentSyncState> {
            compare(&ours, &theirs, sandbox)
                .into_iter()
                .map(|e| (e.name, e.state))
                .collect()
        };
        use AgentSyncState::*;
        let host = states(false);
        for (name, want) in [
            ("KEY", PerChat),
            (".claude/settings.json", InSync),
            (".claude/CLAUDE.md", Differs),
            (".claude/agents/x.md", OnlyTurnout),
            ("same", InSync),
            ("other", Differs),
            ("ours", PerChat),
            ("theirs", OnlyNode),
            (INSTRUCTIONS, PerChat),
        ] {
            assert_eq!(host[name], want, "{name}");
        }
        let sandbox = states(true);
        assert_eq!(sandbox.len(), host.len());
        for (name, state) in sandbox {
            let want = if name == "theirs" { OnlyNode } else { PerChat };
            assert_eq!(state, want, "{name}");
        }
    }
}
