//! Streamable HTTP MCP Server served by the Hub at `/mcp`.
//!
//! Supports the Model Context Protocol Streamable HTTP transport (`2025-03-26`, `2025-06-18`,
//! `2025-11-25`) with OAuth 2.1 Bearer authentication (and personal API tokens):
//! * `POST /mcp` — JSON-RPC 2.0 requests & notifications (`initialize`, `notifications/initialized`,
//!   `ping`, `tools/list`, `tools/call`, `resources/list`, `resources/templates/list`, `resources/read`)
//! * `GET /mcp` — optional SSE event stream delivering user-scoped Hub events
//! * `DELETE /mcp` — terminate an MCP session (`Mcp-Session-Id`)
//!
//! Every request is authenticated via [`crate::oauth::authenticate_mcp`]; unauthenticated calls
//! receive `401 Unauthorized` with `WWW-Authenticate: Bearer resource_metadata="..."` so external
//! MCP clients automatically launch the OAuth 2.1 flow.

pub mod tools;

use crate::{
    artifacts, branches, db, forge,
    oauth::{McpAuth, authenticate_mcp},
    scheduler::Scheduler,
    state::{AppState, ScopedEvent},
};
use axum::{
    Extension, Json,
    extract::State,
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    response::{
        IntoResponse, Response,
        sse::{Event as SseEvent, KeepAlive, Sse},
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    convert::Infallible,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use turnout_protocol::ids::{ProjectId, UserId};
use uuid::Uuid;

pub const MCP_SESSION_HEADER: &str = "mcp-session-id";
pub const MCP_PROTOCOL_VERSION_HEADER: &str = "mcp-protocol-version";
const SUPPORTED_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const DEFAULT_PROTOCOL_VERSION: &str = "2025-06-18";
const SESSION_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_SESSIONS: usize = 2048;

#[derive(Clone, Debug)]
struct McpSession {
    user_id: UserId,
    protocol_version: String,
    last_active: Instant,
}

/// In-memory MCP Streamable HTTP session registry (per Hub process).
#[derive(Clone, Default)]
pub struct McpSessions {
    inner: Arc<Mutex<HashMap<String, McpSession>>>,
}

impl McpSessions {
    pub fn new() -> Self {
        Self::default()
    }

    fn create(&self, user_id: UserId, protocol_version: String) -> String {
        let now = Instant::now();
        let id = Uuid::now_v7().to_string();
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, s| now.saturating_duration_since(s.last_active) < SESSION_TTL);
        if map.len() >= MAX_SESSIONS
            && let Some(oldest) = map
                .iter()
                .min_by_key(|(_, s)| s.last_active)
                .map(|(k, _)| k.clone())
        {
            map.remove(&oldest);
        }
        map.insert(
            id.clone(),
            McpSession {
                user_id,
                protocol_version,
                last_active: now,
            },
        );
        id
    }

    fn validate_and_touch(&self, session_id: &str, user_id: UserId) -> Option<String> {
        let now = Instant::now();
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, s| now.saturating_duration_since(s.last_active) < SESSION_TTL);
        let sess = map.get_mut(session_id)?;
        if sess.user_id != user_id {
            return None;
        }
        sess.last_active = now;
        Some(sess.protocol_version.clone())
    }

    fn remove(&self, session_id: &str, user_id: UserId) -> bool {
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if map.get(session_id).is_some_and(|s| s.user_id == user_id) {
            map.remove(session_id);
            true
        } else {
            false
        }
    }
}

#[derive(Debug, Deserialize)]
struct JsonRpcRequest {
    jsonrpc: String,
    #[serde(default)]
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Option<Value>,
}

#[derive(Debug, Serialize)]
struct JsonRpcResponse {
    jsonrpc: &'static str,
    id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<JsonRpcError>,
}

#[derive(Debug, Serialize)]
struct JsonRpcError {
    code: i32,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<Value>,
}

impl JsonRpcResponse {
    fn ok(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            result: Some(result),
            error: None,
        }
    }

    fn err(id: Value, code: i32, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            result: None,
            error: Some(JsonRpcError {
                code,
                message: message.into(),
                data: None,
            }),
        }
    }
}

fn header_str(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// `POST /mcp`: Streamable HTTP JSON-RPC 2.0 endpoint.
pub async fn handle_post(
    State(state): State<AppState>,
    Extension(sched): Extension<Arc<Scheduler>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let auth = match authenticate_mcp(&state, &headers).await {
        Ok(a) => a,
        Err(resp) => return resp,
    };

    let raw: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(JsonRpcResponse::err(
                    Value::Null,
                    -32700,
                    format!("Parse error: {e}"),
                )),
            )
                .into_response();
        }
    };

    let incoming_session = header_str(&headers, MCP_SESSION_HEADER);
    let is_batch = raw.is_array();
    let items: Vec<Value> = match raw {
        Value::Array(arr) => arr,
        single => vec![single],
    };

    if items.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(JsonRpcResponse::err(
                Value::Null,
                -32600,
                "Invalid Request: empty batch",
            )),
        )
            .into_response();
    }

    // Validate existing session header when present (unless this is an initialize call).
    let has_initialize = items
        .iter()
        .any(|v| v.get("method").and_then(Value::as_str) == Some("initialize"));
    if let Some(ref sid) = incoming_session
        && !has_initialize
        && state
            .mcp
            .validate_and_touch(sid, auth.user.user_id)
            .is_none()
    {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({
                "error": "session_not_found",
                "error_description": "MCP session is unknown or expired; call initialize again",
            })),
        )
            .into_response();
    }

    let mut responses: Vec<JsonRpcResponse> = Vec::new();
    let mut created_session: Option<(String, String)> = None;

    for item in items {
        let req: JsonRpcRequest = match serde_json::from_value(item) {
            Ok(r) => r,
            Err(e) => {
                responses.push(JsonRpcResponse::err(
                    Value::Null,
                    -32600,
                    format!("Invalid Request: {e}"),
                ));
                continue;
            }
        };

        if req.jsonrpc != "2.0" {
            if let Some(id) = req.id {
                responses.push(JsonRpcResponse::err(
                    id,
                    -32600,
                    "Invalid Request: jsonrpc must be \"2.0\"",
                ));
            }
            continue;
        }

        // Notifications have no `id` and receive no JSON-RPC response body.
        let Some(id) = req.id else {
            // `notifications/initialized`, `notifications/cancelled`, etc.
            continue;
        };

        let resp = match req.method.as_str() {
            "initialize" => {
                let requested = req
                    .params
                    .as_ref()
                    .and_then(|p| p.get("protocolVersion"))
                    .and_then(Value::as_str);
                let negotiated = requested
                    .filter(|v| SUPPORTED_VERSIONS.contains(v))
                    .unwrap_or(DEFAULT_PROTOCOL_VERSION)
                    .to_owned();
                let sid = state.mcp.create(auth.user.user_id, negotiated.clone());
                created_session = Some((sid, negotiated.clone()));
                JsonRpcResponse::ok(
                    id,
                    json!({
                        "protocolVersion": negotiated,
                        "capabilities": {
                            "tools": { "listChanged": false },
                            "resources": { "subscribe": false, "listChanged": false },
                        },
                        "serverInfo": {
                            "name": "turnout-hub",
                            "version": env!("CARGO_PKG_VERSION"),
                        },
                        "instructions": "Turnout Hub MCP Server. Manage projects, branches, Git commits/merges/pushes, agent chats and tasks, nodes, sandboxes, artifacts, apps, terminals, and Code Graph for the authenticated user.",
                    }),
                )
            }
            "ping" => JsonRpcResponse::ok(id, json!({})),
            "tools/list" => {
                let defs = tools::tool_definitions();
                JsonRpcResponse::ok(id, json!({ "tools": defs }))
            }
            "tools/call" => handle_tool_call(&state, &sched, &auth, id, req.params).await,
            "resources/list" => handle_resources_list(&state, &auth, id).await,
            "resources/templates/list" => JsonRpcResponse::ok(
                id,
                json!({
                    "resourceTemplates": [
                        {
                            "uriTemplate": "turnout://projects/{project_id}",
                            "name": "Project details",
                            "description": "Metadata for a single Turnout project",
                            "mimeType": "application/json",
                        },
                        {
                            "uriTemplate": "turnout://projects/{project_id}/branches",
                            "name": "Project branch graph",
                            "description": "Branches, lanes, leases, and active chats in a project",
                            "mimeType": "application/json",
                        },
                        {
                            "uriTemplate": "turnout://projects/{project_id}/artifacts",
                            "name": "Project artifacts",
                            "description": "Shared artifacts stored in a project",
                            "mimeType": "application/json",
                        },
                    ]
                }),
            ),
            "resources/read" => handle_resources_read(&state, &auth, id, req.params).await,
            other => JsonRpcResponse::err(id, -32601, format!("Method not found: {other}")),
        };
        responses.push(resp);
    }

    if responses.is_empty() {
        return StatusCode::ACCEPTED.into_response();
    }

    let mut resp = if is_batch {
        (StatusCode::OK, Json(responses)).into_response()
    } else {
        (StatusCode::OK, Json(responses.into_iter().next().unwrap())).into_response()
    };

    if let Some((sid, version)) = created_session {
        if let Ok(v) = HeaderValue::from_str(&sid) {
            resp.headers_mut()
                .insert(HeaderName::from_static(MCP_SESSION_HEADER), v);
        }
        if let Ok(v) = HeaderValue::from_str(&version) {
            resp.headers_mut()
                .insert(HeaderName::from_static(MCP_PROTOCOL_VERSION_HEADER), v);
        }
    } else if let Some(sid) = incoming_session
        && let Ok(v) = HeaderValue::from_str(&sid)
    {
        resp.headers_mut()
            .insert(HeaderName::from_static(MCP_SESSION_HEADER), v);
    }

    resp
}

async fn handle_tool_call(
    state: &AppState,
    sched: &Arc<Scheduler>,
    auth: &McpAuth,
    id: Value,
    params: Option<Value>,
) -> JsonRpcResponse {
    let Some(obj) = params.as_ref().and_then(Value::as_object) else {
        return JsonRpcResponse::err(id, -32602, "Invalid params: object expected");
    };
    let Some(name) = obj.get("name").and_then(Value::as_str) else {
        return JsonRpcResponse::err(id, -32602, "Invalid params: tool name is required");
    };
    let args = obj
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| Value::Object(serde_json::Map::new()));

    match tools::call_tool(state, sched, auth, name, args).await {
        Ok(value) => {
            let text = match value {
                Value::String(s) => s,
                other => serde_json::to_string_pretty(&other).unwrap_or_else(|_| other.to_string()),
            };
            JsonRpcResponse::ok(
                id,
                json!({
                    "content": [{ "type": "text", "text": text }],
                    "isError": false,
                }),
            )
        }
        Err(tools::ToolCallError::UnknownTool(name)) => {
            JsonRpcResponse::err(id, -32602, format!("Unknown tool: {name}"))
        }
        Err(tools::ToolCallError::Execution(msg)) => JsonRpcResponse::ok(
            id,
            json!({
                "content": [{ "type": "text", "text": msg }],
                "isError": true,
            }),
        ),
    }
}

async fn handle_resources_list(state: &AppState, auth: &McpAuth, id: Value) -> JsonRpcResponse {
    let projects = match db::projects::list_for_user(&state.db, auth.user.user_id).await {
        Ok(p) => p,
        Err(e) => return JsonRpcResponse::err(id, -32603, format!("Failed to list projects: {e}")),
    };

    let mut resources = vec![
        json!({
            "uri": "turnout://projects",
            "name": "Projects",
            "description": "All Turnout projects owned by the authenticated user",
            "mimeType": "application/json",
        }),
        json!({
            "uri": "turnout://nodes",
            "name": "Nodes",
            "description": "All Turnout nodes owned by the authenticated user",
            "mimeType": "application/json",
        }),
    ];
    for p in projects {
        resources.push(json!({
            "uri": format!("turnout://projects/{}", p.id),
            "name": p.name,
            "description": format!("Turnout project {} (default branch {})", p.name, p.default_branch),
            "mimeType": "application/json",
        }));
    }
    JsonRpcResponse::ok(id, json!({ "resources": resources }))
}

async fn handle_resources_read(
    state: &AppState,
    auth: &McpAuth,
    id: Value,
    params: Option<Value>,
) -> JsonRpcResponse {
    let Some(uri) = params
        .as_ref()
        .and_then(|p| p.get("uri"))
        .and_then(Value::as_str)
    else {
        return JsonRpcResponse::err(id, -32602, "Invalid params: uri is required");
    };

    let payload: Result<Value, String> = async {
        if uri == "turnout://projects" {
            let mut all = db::projects::list_for_user(&state.db, auth.user.user_id)
                .await
                .map_err(|e| e.to_string())?;
            forge::annotate(state, auth.user.user_id, &mut all)
                .await
                .map_err(|e| e.to_string())?;
            return serde_json::to_value(all).map_err(|e| e.to_string());
        }
        if uri == "turnout://nodes" {
            let nodes = db::nodes::list_for_user(&state.db, auth.user.user_id)
                .await
                .map_err(|e| e.to_string())?;
            return serde_json::to_value(nodes).map_err(|e| e.to_string());
        }
        if let Some(rest) = uri.strip_prefix("turnout://projects/") {
            let mut parts = rest.split('/');
            let pid_str = parts.next().unwrap_or("");
            let sub = parts.next();
            if parts.next().is_some() {
                return Err(format!("unknown resource URI: {uri}"));
            }
            let pid: ProjectId = pid_str
                .parse()
                .map_err(|_| format!("invalid project id in URI: {uri}"))?;
            let mut p = db::projects::get_owned(&state.db, pid, auth.user.user_id)
                .await
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("project {pid} not found"))?;
            forge::annotate(state, auth.user.user_id, std::slice::from_mut(&mut p))
                .await
                .map_err(|e| e.to_string())?;
            return match sub {
                None => serde_json::to_value(p).map_err(|e| e.to_string()),
                Some("branches") => {
                    let g = branches::graph(state, &p)
                        .await
                        .map_err(|e| e.to_string())?;
                    serde_json::to_value(g).map_err(|e| e.to_string())
                }
                Some("artifacts") => {
                    let list = artifacts::list(state, p.id)
                        .await
                        .map_err(|e| e.to_string())?;
                    serde_json::to_value(list).map_err(|e| e.to_string())
                }
                Some(_) => Err(format!("unknown resource URI: {uri}")),
            };
        }
        Err(format!("unknown resource URI: {uri}"))
    }
    .await;

    match payload {
        Ok(val) => JsonRpcResponse::ok(
            id,
            json!({
                "contents": [{
                    "uri": uri,
                    "mimeType": "application/json",
                    "text": serde_json::to_string_pretty(&val).unwrap_or_else(|_| val.to_string()),
                }]
            }),
        ),
        Err(msg) => JsonRpcResponse::err(id, -32002, msg),
    }
}

/// `GET /mcp`: Streamable HTTP SSE stream for user-scoped server notifications.
pub async fn handle_get(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let auth = match authenticate_mcp(&state, &headers).await {
        Ok(a) => a,
        Err(resp) => return resp,
    };

    let wants_sse = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("text/event-stream"));
    if !wants_sse {
        return (
            StatusCode::METHOD_NOT_ALLOWED,
            "Accept header must include text/event-stream",
        )
            .into_response();
    }

    let session_id = header_str(&headers, MCP_SESSION_HEADER);
    if let Some(ref sid) = session_id
        && state
            .mcp
            .validate_and_touch(sid, auth.user.user_id)
            .is_none()
    {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "session_not_found" })),
        )
            .into_response();
    }

    let rx = state.events.subscribe();
    let user_id = auth.user.user_id;

    let stream = futures::stream::unfold(rx, move |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok(ScopedEvent::DisconnectUser(uid)) if uid == user_id => return None,
                Ok(ScopedEvent::Event {
                    owner_user_id: Some(uid),
                    event,
                }) if uid == user_id => {
                    let msg = json!({
                        "jsonrpc": "2.0",
                        "method": "notifications/turnout/event",
                        "params": event,
                    });
                    if let Ok(data) = serde_json::to_string(&msg) {
                        return Some((
                            Ok::<SseEvent, Infallible>(SseEvent::default().data(data)),
                            rx,
                        ));
                    }
                }
                Ok(_) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
            }
        }
    });

    let mut resp = Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(20)))
        .into_response();
    if let Some(sid) = session_id
        && let Ok(v) = HeaderValue::from_str(&sid)
    {
        resp.headers_mut()
            .insert(HeaderName::from_static(MCP_SESSION_HEADER), v);
    }
    resp
}

/// `DELETE /mcp`: terminate an MCP Streamable HTTP session.
pub async fn handle_delete(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let auth = match authenticate_mcp(&state, &headers).await {
        Ok(a) => a,
        Err(resp) => return resp,
    };
    let Some(sid) = header_str(&headers, MCP_SESSION_HEADER) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "missing_session_id" })),
        )
            .into_response();
    };
    if state.mcp.remove(&sid, auth.user.user_id) {
        StatusCode::NO_CONTENT.into_response()
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}
