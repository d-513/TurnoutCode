//! Turnout's own tools for agents: an MCP server on 127.0.0.1, handed to each agent with its
//! ACP session. A random token per chat says who is calling, so no tool takes a chat as argument.
//!
//! Stateless: every request is answered with one JSON body.

use super::Runner;
use crate::hub_client::HubRpcError;
use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use turnout_protocol::ids::BlockId;

/// Newest first. Clients that want something newer fall back to the first.
const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26"];

const INSTRUCTIONS: &str = "You are working in Turnout. Every branch has a folder of its own, and you \
are in the folder of this chat's branch. To work on another branch use `switch_branch` instead of \
`git switch` or `git checkout`: git refuses a branch that is open in another folder. Everything else \
is ordinary git, for example: `switch_branch` to main, `git merge feat/x` there, `switch_branch` back.";

/// How an agent reaches the server.
#[derive(Clone, Debug)]
pub struct Access {
    pub url: String,
    pub token: String,
}

pub struct ToolServer {
    addr: SocketAddr,
    chats: Arc<Mutex<HashMap<String, BlockId>>>,
}

struct Shared {
    addr: SocketAddr,
    chats: Arc<Mutex<HashMap<String, BlockId>>>,
    runner: OnceLock<Weak<Runner>>,
}

impl ToolServer {
    pub async fn start(
        runner: oneshot::Receiver<Weak<Runner>>,
        shutdown: CancellationToken,
    ) -> anyhow::Result<Self> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let addr = listener.local_addr()?;
        let chats: Arc<Mutex<HashMap<String, BlockId>>> = Default::default();
        let shared = Arc::new(Shared {
            addr,
            chats: chats.clone(),
            runner: OnceLock::new(),
        });
        let app = Router::new()
            .route("/mcp", post(rpc))
            .with_state(shared.clone());
        tokio::spawn(async move {
            if let Ok(r) = runner.await {
                let _ = shared.runner.set(r);
            }
            let stop = async move { shutdown.cancelled().await };
            if let Err(e) = axum::serve(listener, app)
                .with_graceful_shutdown(stop)
                .await
            {
                tracing::error!(error = %e, "tool server stopped");
            }
        });
        Ok(Self { addr, chats })
    }

    /// Access for a chat's new agent process. Earlier ones of that chat stop working.
    pub fn grant(&self, id: BlockId) -> Access {
        let token = hex::encode(rand::random::<[u8; 32]>());
        let mut chats = self.chats.lock().unwrap();
        chats.retain(|_, b| *b != id);
        chats.insert(token.clone(), id);
        Access {
            url: format!("http://{}/mcp", self.addr),
            token,
        }
    }
}

async fn rpc(State(s): State<Arc<Shared>>, headers: HeaderMap, Json(req): Json<Value>) -> Response {
    let get = |h: header::HeaderName| headers.get(h).and_then(|v| v.to_str().ok());
    // A web page must not get here, not even with a name that resolves to this computer.
    let local = get(header::HOST)
        .is_some_and(|h| h == s.addr.to_string() || h == format!("localhost:{}", s.addr.port()));
    if !local || headers.contains_key(header::ORIGIN) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let chat = get(header::AUTHORIZATION)
        .and_then(|a| a.strip_prefix("Bearer "))
        .and_then(|t| s.chats.lock().unwrap().get(t).copied());
    let Some(chat) = chat else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let Some(id) = req.get("id").cloned() else {
        return StatusCode::ACCEPTED.into_response(); // a notification
    };
    let result = match req["method"].as_str().unwrap_or_default() {
        "initialize" => Ok(json!({
            "protocolVersion": version(&req["params"]),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "turnout", "version": env!("CARGO_PKG_VERSION")},
            "instructions": INSTRUCTIONS,
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools() })),
        "tools/call" => {
            let p = &req["params"];
            let name = p["name"].as_str().unwrap_or_default();
            let out = match s.runner.get().and_then(Weak::upgrade) {
                Some(r) => call(&r, chat, name, &p["arguments"]).await,
                None => Err(anyhow::anyhow!("Turnout is shutting down")),
            };
            let (text, failed) = match out {
                Ok(t) => (t, false),
                // What the Hub says is meant to be read; its error codes aren't.
                Err(e) => match e.downcast_ref::<HubRpcError>() {
                    Some(e) => (e.message.clone(), true),
                    None => (format!("{e:#}"), true),
                },
            };
            Ok(json!({"content": [{"type": "text", "text": text}], "isError": failed}))
        }
        m => Err(json!({"code": -32601, "message": format!("unknown method {m:?}")})),
    };
    Json(match result {
        Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
        Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": e}),
    })
    .into_response()
}

fn version(params: &Value) -> &'static str {
    let asked = params["protocolVersion"].as_str();
    VERSIONS
        .iter()
        .find(|v| Some(**v) == asked)
        .unwrap_or(&VERSIONS[0])
}

/// Claude otherwise hides them behind a search.
fn tools() -> Value {
    let mut all = definitions();
    for t in all.as_array_mut().into_iter().flatten() {
        t["_meta"] = json!({"anthropic/alwaysLoad": true});
    }
    all
}

fn definitions() -> Value {
    let text = |d: &str| json!({"type": "string", "description": d});
    json!([
        {
            "name": "status",
            "description": "Where this chat works (branch, node), all branches with who is working on them, and the nodes it could move to.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
            "annotations": {"readOnlyHint": true},
        },
        {
            "name": "switch_branch",
            "description": "Go on with another branch, existing or new. Returns the folder to work in from now on. Use this instead of `git switch`/`git checkout <branch>`. Uncommitted changes go along to a new branch made from the current one, otherwise they stay where they are. Fails if another node is working on that branch.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "branch": text("Branch name"),
                    "create": {"type": "boolean", "description": "Create the branch"},
                    "from": text("With create: the branch to start from. Default: the current one"),
                },
                "required": ["branch"],
                "additionalProperties": false,
            },
        },
        {
            "name": "move_to_node",
            "description": "Go on on another node (see `status`). Branch, commits and uncommitted changes come along. You are stopped here right after the answer and continue there, so make it your last call and don't leave commands running.",
            "inputSchema": {
                "type": "object",
                "properties": {"node": text("Name of the node")},
                "required": ["node"],
                "additionalProperties": false,
            },
        },
    ])
}

async fn call(r: &Runner, chat: BlockId, name: &str, args: &Value) -> anyhow::Result<String> {
    let arg = |k: &str| {
        let v = args[k].as_str().map(str::trim).filter(|v| !v.is_empty());
        v.map(str::to_owned)
    };
    let need = |k: &str| arg(k).ok_or_else(|| anyhow::anyhow!("{k} is missing"));
    match name {
        "status" => r.overview(chat).await,
        "switch_branch" => {
            let create = args["create"] == true;
            anyhow::ensure!(create || arg("from").is_none(), "`from` needs `create`");
            r.switch_branch(chat, &need("branch")?, create, arg("from"))
                .await
        }
        "move_to_node" => r.move_to_node(chat, need("node")?).await,
        n => anyhow::bail!("there is no tool {n:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_the_chats_agent_gets_in() {
        let s = ToolServer::start(oneshot::channel().1, CancellationToken::new())
            .await
            .unwrap();
        let id = BlockId::new();
        let old = s.grant(id);
        let new = s.grant(id);
        let http = reqwest::Client::new();
        let ask = |token: &str, method: &str| {
            http.post(&new.url)
                .bearer_auth(token)
                .json(&json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": {"protocolVersion": "2025-06-18"}}))
        };
        let status =
            |r: reqwest::RequestBuilder| async move { r.send().await.unwrap().status().as_u16() };
        assert_eq!(status(ask(&old.token, "tools/list")).await, 401);
        assert_eq!(status(ask("x", "tools/list")).await, 401);
        let page = ask(&new.token, "tools/list").header("origin", "http://evil.example");
        assert_eq!(status(page).await, 403);
        let rebound = ask(&new.token, "tools/list").header("host", "evil.example");
        assert_eq!(status(rebound).await, 403);

        let v: Value = ask(&new.token, "initialize")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(v["result"]["protocolVersion"], "2025-06-18");
        let v: Value = ask(&new.token, "tools/list")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(v["result"]["tools"].as_array().unwrap().len(), 3);
        // What clients try first these days; they go on with `initialize`.
        let v: Value = ask(&new.token, "server/discover")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(v["error"]["code"], -32601);
    }
}
