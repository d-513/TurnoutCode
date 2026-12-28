//! ACP bridge (`agent-client-protocol`, `process` feature): spawn harness CLIs, stream
//! session updates -> `SessionPayload`, permission requests (`auto`/`bypass`/`ask`),
//! harness profile injection (`inherit` vs `materialize` tmpfs). OWNER: W4.
//!
//! One ACP connection (child process) per running block. The connection task owns the
//! session and receives [`AcpCmd`]s (prompt / cancel / shutdown). What the agent sends goes
//! through [`super::stream`]: live pieces straight to the Hub, finished messages and tool calls as
//! `SessionPayload`s through [`SessionEmitter`] (local cache + outbox -> Hub).
//!
//! Turn end with nothing queued -> `BlockStatus::Completed`; the session stays alive for follow-ups
//! (`Runner::start_block` reuses it). User prompts are recorded by the Hub, never re-emitted here.
//! What a session knows of the chat, and how it catches up: [`super::memory`].
//!
//! Harness commands (override with `TURNOUT_HARNESS_CMD_<KIND>`, e.g.
//! `TURNOUT_HARNESS_CMD_CLAUDE_CODE="claude-code-acp"`):
//! `claude_code` -> `claude-code-acp` | `claude-agent-acp` | `npx -y @agentclientprotocol/claude-agent-acp`,
//! `codex` -> `codex-acp` | `npx -y @agentclientprotocol/codex-acp`, `antigravity` -> `agy acp`,
//! `opencode` -> `opencode acp`, `kimi` -> `kimi acp`, `copilot` -> `copilot --acp`,
//! `grok` -> `grok agent stdio`, `qwen` -> `qwen --acp`.

use crate::{
    hub_client::HubLink,
    local_cache::{Cursor, LocalCache},
    runner::{
        memory::{AgentMemory, Input, Start},
        profile::MaterializedProfile,
        questions::{self, Waiting},
        stream::{Out, Stream},
        tools::Access,
    },
};
use agent_client_protocol::{
    AcpAgent, AcpAgentConfig, Agent, Client, JsonRpcMessage, JsonRpcRequest, UntypedMessage,
    schema::ProtocolVersion,
    v1::{
        ConnectionTo,
        schema::{
            CancelNotification, ContentBlock, InitializeRequest, McpServer, NewSessionRequest,
            NewSessionResponse, PermissionOption, PermissionOptionKind, PromptRequest,
            RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse,
            SelectedPermissionOutcome, SessionId, SetSessionModeRequest, TextContent,
        },
    },
};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, oneshot};
use turnout_protocol::{
    agent_setup,
    commands::AgentCommand,
    events::{LiveChunk, LivePart},
    ids::{BlockId, SessionEventId},
    model::{
        ApprovalKind, ApprovalOption, BlockStatus, Effort, HarnessKind, PermissionMode,
        SessionEvent, SessionPayload, StepKind,
    },
    now_ms,
    questions::{Answer, AnswerAction},
    rpc::{DaemonEvent, Json, Turn, UserMessage},
};

// ---------------------------------------------------------------------------
// Event emission
// ---------------------------------------------------------------------------

/// Assigns ids/seqs to session events of one block and ships them (cache + outbox).
#[derive(Clone)]
pub struct SessionEmitter {
    block_id: BlockId,
    seq: Arc<AtomicI64>,
    /// Tells this run's [`Self::note`]s from those of earlier ones.
    notes_id: i64,
    turn: Arc<Mutex<Turn>>,
    link: HubLink,
    cache: LocalCache,
    /// Where files the agent shows are kept before they go to the Hub ([`super::media`]).
    store: Option<turnout_cas::BlobStore>,
    /// Files Turnout's own tools showed already (a browser screenshot): when the agent repeats
    /// them in the tool's result, they aren't shown twice.
    shown: Arc<Mutex<std::collections::HashSet<turnout_protocol::cas::BlobHash>>>,
}

impl SessionEmitter {
    pub async fn new(block_id: BlockId, link: HubLink, cache: LocalCache) -> anyhow::Result<Self> {
        let start = cache.max_event_seq(block_id).await?;
        Ok(Self {
            block_id,
            seq: Arc::new(AtomicI64::new(start)),
            notes_id: start,
            turn: Arc::new(Mutex::new(cache.turn(block_id).await?)),
            link,
            cache,
            store: None,
            shown: Default::default(),
        })
    }

    /// Bytes the agent showed: kept here and sent to the Hub's vault, before the event that refers
    /// to them. If the Hub can't be reached they wait in the local store (`media::send_unsent`).
    async fn keep(&self, hash: &turnout_protocol::cas::BlobHash, bytes: &[u8]) {
        let Some(store) = &self.store else { return };
        if let Err(e) = super::media::keep_or_later(&self.link, store, hash, bytes).await {
            tracing::warn!(%hash, error = %e, "keeping a file the agent showed failed");
        }
    }

    pub async fn emit(&self, payload: SessionPayload) {
        self.emit_as(SessionEventId::new(), payload).await;
    }

    async fn emit_as(&self, id: SessionEventId, payload: SessionPayload) {
        let ev = SessionEvent {
            id,
            block_id: self.block_id,
            seq: self.seq.fetch_add(1, Ordering::SeqCst) + 1,
            event_type: payload.event_type(),
            payload,
            turn: self.turn(),
            created_at: now_ms(),
        };
        if let Err(e) = self.cache.cache_session_event(&ev).await {
            tracing::warn!(error = %e, "caching session event failed");
        }
        self.link.emit(DaemonEvent::SessionEvent(Json(ev))).await;
    }

    fn turn(&self) -> Turn {
        *self.turn.lock().unwrap()
    }

    /// What the agent offers as slash commands (never queued: the next session sends it again).
    async fn commands(&self, harness: HarnessKind, commands: Vec<AgentCommand>) {
        let ev = DaemonEvent::Commands { harness, commands };
        self.link.emit(ev).await;
    }

    /// The title the agent gave its session; the Hub keeps it unless the user named the chat.
    async fn title(&self, title: String) {
        let block_id = self.block_id;
        self.link
            .emit(DaemonEvent::ChatTitle { block_id, title })
            .await;
    }

    /// The models the agent offered when its session started (never queued, like the commands).
    async fn models(
        &self,
        harness: HarnessKind,
        models: Vec<turnout_protocol::models::AgentModel>,
    ) {
        self.link
            .emit(DaemonEvent::Models { harness, models })
            .await;
    }

    /// Whether the agent takes messages into the turn that starts now (Send now).
    async fn steering(&self, supported: bool) {
        let block_id = self.block_id;
        let ev = DaemonEvent::Steering {
            block_id,
            supported,
        };
        self.link.emit(ev).await;
    }

    /// What is reported from now on is about this message.
    async fn begin_turn(&self, turn: Turn) -> anyhow::Result<()> {
        *self.turn.lock().unwrap() = turn;
        self.cache.set_turn(self.block_id, turn).await
    }

    /// Something Turnout itself did or noticed, shown in the chat. Not an `AgentMsg`: the Hub
    /// takes those as the answer to the prompt and wouldn't send it again on retry.
    /// The UI knows these by `raw.turnout` (EventStream.tsx). Same `what` = same entry.
    pub async fn note(&self, what: &str, title: &str, ok: bool, output: String) {
        self.note_status(what, title, if ok { "completed" } else { "failed" }, output)
            .await;
    }

    pub async fn note_status(&self, what: &str, title: &str, status: &str, output: String) {
        self.emit(SessionPayload::ToolCall {
            tool_call_id: format!("turnout-{what}-{}", self.notes_id),
            title: title.to_owned(),
            status: status.to_owned(),
            raw: serde_json::json!({ "turnout": what, "output": output }),
        })
        .await;
    }

    /// The next piece of a live text in this chat.
    pub async fn live(&self, id: String, part: LivePart, at: u32, text: String) {
        let chunk = LiveChunk {
            block_id: self.block_id,
            id,
            part,
            at,
            text,
            subagent: None,
        };
        let turn = self.turn();
        self.link.emit(DaemonEvent::Live { chunk, turn }).await;
    }

    pub async fn status(&self, status: BlockStatus, detail: Option<String>) {
        let active = matches!(status, BlockStatus::Running | BlockStatus::NeedsApproval);
        if let Err(e) = self.cache.set_block_active(self.block_id, active).await {
            tracing::warn!(error = %e, "caching block status failed");
        }
        self.link
            .emit(DaemonEvent::BlockStatus {
                block_id: self.block_id,
                status,
                detail,
                turn: self.turn(),
            })
            .await;
    }
}

/// Convert profile `{"mcpServers": {name: definition}}`, in any agent's dialect
/// (`agent_setup::canonical_mcp`), into ACP `McpServer`s. `${NAME}` is filled in by `lookup`,
/// which agents only do for their own files. `caps` are the agent's `mcpCapabilities`: one
/// server it can't reach would make it refuse the whole session. The second list says which
/// servers were left out and why.
pub fn mcp_servers_from_profile(
    v: &serde_json::Value,
    caps: &serde_json::Value,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> (Vec<McpServer>, Vec<String>) {
    let (mut out, mut skipped) = (Vec::new(), Vec::new());
    let Some(map) = v.get("mcpServers").and_then(|m| m.as_object()) else {
        return (out, skipped);
    };
    let fill =
        |v: &serde_json::Value| agent_setup::expand_vars(v.as_str().unwrap_or_default(), lookup);
    let kv = |v: &serde_json::Value| -> Vec<serde_json::Value> {
        v.as_object()
            .into_iter()
            .flatten()
            .map(|(k, v)| serde_json::json!({"name": k, "value": fill(v)}))
            .collect()
    };
    for (name, def) in map {
        let Some(def) = agent_setup::canonical_mcp(def) else {
            skipped.push(format!("{name}: it has neither a command nor a URL"));
            continue;
        };
        if def["disabled"] == true {
            continue;
        }
        let json = if def["url"].is_string() {
            let ty = def["type"].as_str().unwrap_or("http");
            if caps[ty] != true {
                skipped.push(format!("{name}: this agent can't connect to {ty} servers"));
                continue;
            }
            serde_json::json!({"type": ty, "name": name, "url": fill(&def["url"]), "headers": kv(&def["headers"])})
        } else {
            let args: Vec<String> = def["args"]
                .as_array()
                .into_iter()
                .flatten()
                .map(fill)
                .collect();
            serde_json::json!({
                "name": name,
                "command": fill(&def["command"]),
                "args": args,
                "env": kv(&def["env"]),
            })
        };
        match serde_json::from_value(json) {
            Ok(s) => out.push(s),
            // Not the error: it could quote a value.
            Err(_) => skipped.push(format!("{name}: its definition is not valid")),
        }
    }
    (out, skipped)
}

/// `session/new` fields that append `text` to the agent's system prompt, or `None` if it
/// doesn't say it can do that.
fn instruction_params(
    harness: HarnessKind,
    caps: &serde_json::Value,
    text: &str,
) -> Option<serde_json::Value> {
    if harness == HarnessKind::Antigravity {
        return (caps["_meta"]["antigravity"]["systemPrompt"]["append"] == true).then(
            || serde_json::json!({"_meta": {"antigravity": {"systemPrompt": {"append": text}}}}),
        );
    }
    caps["sessionCapabilities"]["systemPrompt"]
        .is_object()
        .then(|| {
            serde_json::json!({
                "systemPrompt": {"mode": "append", "content": [{"type": "text", "text": text}]}
            })
        })
}

fn init_params(harness: HarnessKind) -> serde_json::Value {
    let mut p =
        serde_json::to_value(InitializeRequest::new(ProtocolVersion::V1)).unwrap_or_default();
    // Subagents come as sessions of their own, which the chat shows (`stream.rs`). Without it
    // they are one opaque tool call.
    p["clientCapabilities"]["subagents"] = serde_json::json!({});
    // Have it name the points it can go back to.
    p["clientCapabilities"]["session"]["cursors"] = serde_json::json!({});
    // The agent's task lists (`stream.rs`): plans by id, instead of one per session.
    p["clientCapabilities"]["plan"] = serde_json::json!({});
    // Questions for the user (`questions.rs`). Without forms claude-agent-acp turns
    // AskUserQuestion off.
    p["clientCapabilities"]["elicitation"] = serde_json::json!({"form": {}, "url": {}});
    // Claude sends the output of a running command only to clients that can append it.
    if harness == HarnessKind::ClaudeCode {
        p["clientCapabilities"]["_meta"] =
            serde_json::json!({"terminal_output": true, "terminal_output_delta": true});
    }
    p
}

// ---------------------------------------------------------------------------
// Harness command resolution
// ---------------------------------------------------------------------------

/// `harness_cmd_<kind>` (`TURNOUT_HARNESS_CMD_<KIND>` or `node.toml`).
pub fn configured_command(kind: HarnessKind) -> Option<String> {
    crate::config::var(&format!("harness_cmd_{}", kind.as_str()))
}

/// Command line for a harness (`TURNOUT_HARNESS_CMD_<KIND>` override, else defaults).
pub fn harness_command(kind: HarnessKind) -> String {
    if let Some(cmd) = configured_command(kind) {
        return cmd;
    }
    let first = |cands: &[&str], fallback: &str| -> String {
        cands
            .iter()
            .find(|c| {
                crate::capabilities::which(c.split_whitespace().next().unwrap_or("")).is_some()
            })
            .map(|c| c.to_string())
            .unwrap_or_else(|| fallback.to_owned())
    };
    match kind {
        HarnessKind::ClaudeCode => first(
            &["claude-code-acp", "claude-agent-acp"],
            "npx -y @agentclientprotocol/claude-agent-acp",
        ),
        HarnessKind::Codex => first(&["codex-acp"], "npx -y @agentclientprotocol/codex-acp"),
        HarnessKind::Antigravity => "agy acp".into(),
        HarnessKind::Opencode => "opencode acp".into(),
        HarnessKind::Kimi => "kimi acp".into(),
        HarnessKind::Copilot => "copilot --acp".into(),
        HarnessKind::Grok => "grok agent stdio".into(),
        HarnessKind::Qwen => "qwen --acp".into(),
    }
}

/// What to say to `authenticate` for agents that don't log in by themselves, in the order to
/// try: a key we were given, else the login the user made on this computer.
fn auth_attempts(
    harness: HarnessKind,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Vec<serde_json::Value> {
    let has = |var: &str| lookup(var).is_some_and(|v| !v.is_empty());
    let method = |id: &str| serde_json::json!({ "methodId": id });
    match harness {
        HarnessKind::Antigravity => [
            ("GEMINI_API_KEY", "gemini-api-key"),
            ("AGY_ADC_AUTH", "agent-platform"),
        ]
        .into_iter()
        .find(|(var, _)| has(var))
        .map(|(_, id)| method(id))
        .into_iter()
        .collect(),
        // `grok.com` would open a browser. `headless` says there is nobody to ask.
        HarnessKind::Grok => {
            let id = if has("XAI_API_KEY") {
                "xai.api_key"
            } else {
                "cached_token"
            };
            vec![serde_json::json!({ "methodId": id, "_meta": { "headless": true } })]
        }
        HarnessKind::Kimi => vec![method("login")],
        HarnessKind::Copilot => vec![method("copilot-login")],
        _ => Vec::new(),
    }
}

/// Session mode ids to request for a permission profile (first one the agent offers wins).
///
/// Claude: `default acceptEdits plan auto bypassPermissions`; codex: `read-only
/// workspace-write agent agent-full-access`;
/// agy: `default accept-edits auto plan`; opencode: `build plan` (its permissions are in its own config);
/// kimi: `default auto yolo plan` (`auto` = never ask, `yolo` = ask when needed); qwen: `plan default
/// auto-edit auto yolo` (`auto` = a classifier decides, `yolo` = approve all); copilot: `agent plan`
/// (ids are URLs ending in `#agent`; what it asks about is the `allow_all` option, see
/// [`allow_all`]); grok has no modes.
pub fn preferred_modes(
    harness: HarnessKind,
    mode: PermissionMode,
    plan_mode: bool,
) -> &'static [&'static str] {
    match (harness, mode) {
        (HarnessKind::Kimi, PermissionMode::Bypass) if !plan_mode => return &["auto"],
        (HarnessKind::Kimi, PermissionMode::Auto) if !plan_mode => return &["yolo"],
        (HarnessKind::Kimi, PermissionMode::Ask) if !plan_mode => return &["default"],
        (HarnessKind::Qwen, PermissionMode::Bypass) if !plan_mode => return &["yolo"],
        (HarnessKind::Qwen, PermissionMode::Auto) if !plan_mode => return &["auto-edit"],
        (HarnessKind::Copilot, _) if !plan_mode => return &["agent"],
        _ => {}
    }
    if plan_mode {
        return &["plan", "read-only", "readonly"];
    }
    match mode {
        PermissionMode::Bypass => &[
            "bypassPermissions",
            "agent-full-access",
            "full-access",
            "yolo",
            // agy has no such mode: it is started with a flag instead.
            "auto",
            "build",
        ],
        PermissionMode::Auto => &[
            "acceptEdits",
            "accept-edits",
            "autoEdit",
            "auto",
            "default",
            "build",
        ],
        // Not simply "leave it": the user's own settings, or codex by default, may let the
        // agent decide for itself. codex asks before edits only in `read-only`.
        PermissionMode::Ask => &["default", "read-only", "build"],
    }
}

/// Copilot asks by itself unless its `allow_all` option says otherwise: `on` approves everything,
/// `auto` lets a model judge, `off` asks.
fn allow_all(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Bypass => "on",
        PermissionMode::Auto => "auto",
        PermissionMode::Ask => "off",
    }
}

/// An agent's effort setting: the ACP config option of category `thought_level`. Its id, its
/// steps and whether there is one depend on the agent and its model.
#[derive(Debug, PartialEq)]
pub(super) struct EffortOption {
    pub id: String,
    pub current: String,
    pub values: Vec<String>,
}

/// Find it in the `configOptions` of a session (JSON, so that kinds of options this version of
/// the schema doesn't know can't get in the way).
pub(super) fn effort_option(options: &serde_json::Value) -> Option<EffortOption> {
    let o = options
        .as_array()?
        .iter()
        .find(|o| o["category"] == "thought_level" && o["options"].is_array())?;
    let values = o["options"]
        .as_array()?
        .iter()
        // Either values or named groups of them.
        .flat_map(|v| match v["options"].as_array() {
            Some(group) => group.iter().collect(),
            None => vec![v],
        })
        .filter_map(|v| v["value"].as_str().map(str::to_owned))
        .collect();
    Some(EffortOption {
        id: o["id"].as_str()?.to_owned(),
        current: o["currentValue"].as_str().unwrap_or_default().to_owned(),
        values,
    })
}

/// The model selector reported in `session/new`, either a `configOptions` entry of category
/// `model` or the legacy `models` block.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct ModelOption {
    /// Config option id; `None` means use the legacy `session/set_model` (`modelId`) method.
    pub(super) config_id: Option<String>,
    pub(super) current: String,
    /// `(id/value, display name)` pairs in the agent's order.
    pub(super) values: Vec<(String, String)>,
}

impl ModelOption {
    /// Resolve a requested model id or display name to the agent's own spelling, or pass `wanted`
    /// verbatim so agents that accept unlisted ids can still honour it.
    pub(super) fn resolve(&self, wanted: &str) -> String {
        let w = wanted.trim();
        self.values
            .iter()
            .find(|(id, _)| id == w)
            .or_else(|| {
                self.values
                    .iter()
                    .find(|(id, _)| id.eq_ignore_ascii_case(w))
            })
            .or_else(|| {
                self.values
                    .iter()
                    .find(|(_, name)| name.eq_ignore_ascii_case(w))
            })
            .map(|(id, _)| id.clone())
            .unwrap_or_else(|| w.to_owned())
    }
}

pub(super) fn model_option(session: &serde_json::Value) -> Option<ModelOption> {
    if let Some(o) = session["configOptions"].as_array().and_then(|o| {
        o.iter()
            .find(|o| o["category"] == "model" && o["options"].is_array())
    }) {
        let values = o["options"]
            .as_array()?
            .iter()
            .flat_map(|v| match v["options"].as_array() {
                Some(group) => group.iter().collect(),
                None => vec![v],
            })
            .filter_map(|v| {
                let id = v["value"].as_str()?.trim();
                if id.is_empty() {
                    return None;
                }
                let name = v["name"]
                    .as_str()
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                    .unwrap_or(id);
                Some((id.to_owned(), name.to_owned()))
            })
            .collect();
        return Some(ModelOption {
            config_id: Some(o["id"].as_str()?.to_owned()),
            current: o["currentValue"].as_str().unwrap_or_default().to_owned(),
            values,
        });
    }
    let models = session["models"].as_object()?;
    let available = models.get("availableModels")?.as_array()?;
    let values = available
        .iter()
        .filter_map(|m| {
            let id = m["modelId"].as_str()?.trim();
            if id.is_empty() {
                return None;
            }
            let name = m["name"]
                .as_str()
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .unwrap_or(id);
            Some((id.to_owned(), name.to_owned()))
        })
        .collect();
    Some(ModelOption {
        config_id: None,
        current: models
            .get("currentModelId")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_owned(),
        values,
    })
}

/// The agent's value for `want`: that step, else the nearest one below, else above.
pub(super) fn nearest_effort(values: &[String], want: Effort) -> Option<&String> {
    let at = Effort::ALL.iter().position(|e| *e == want)?;
    let (below, above) = Effort::ALL.split_at(at + 1);
    below
        .iter()
        .rev()
        .chain(above)
        .find_map(|e| values.iter().find(|v| *v == e.as_str()))
}

// ---------------------------------------------------------------------------
// Permissions
// ---------------------------------------------------------------------------

/// Pending `ask`-mode permission requests awaiting `HubRequest::ResolvePermission`.
#[derive(Clone, Default)]
pub struct PermissionBroker {
    pending: Arc<Mutex<HashMap<String, oneshot::Sender<String>>>>,
}

impl PermissionBroker {
    fn register(&self, request_id: String) -> oneshot::Receiver<String> {
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(request_id, tx);
        rx
    }
    /// Resolve a pending request. `false` if unknown.
    pub fn resolve(&self, request_id: &str, choice: String) -> bool {
        match self.pending.lock().unwrap().remove(request_id) {
            Some(tx) => tx.send(choice).is_ok(),
            None => false,
        }
    }
    pub fn pending_ids(&self) -> Vec<String> {
        self.pending.lock().unwrap().keys().cloned().collect()
    }
}

/// Auto decision (`auto` / `bypass`): prefer `allow_once` (auto) or `allow_always`
/// (bypass). `None` -> no allow option offered.
fn auto_choice(req: &RequestPermissionRequest, mode: PermissionMode) -> Option<String> {
    let order: &[PermissionOptionKind] = match mode {
        PermissionMode::Bypass => &[
            PermissionOptionKind::AllowAlways,
            PermissionOptionKind::AllowOnce,
        ],
        _ => &[
            PermissionOptionKind::AllowOnce,
            PermissionOptionKind::AllowAlways,
        ],
    };
    order.iter().find_map(|k| {
        req.options
            .iter()
            .find(|o| o.kind == *k)
            .map(|o| o.option_id.to_string())
    })
}

/// The agent's own way to say no, if it offers one.
fn refusal(req: &RequestPermissionRequest) -> Option<String> {
    [
        PermissionOptionKind::RejectOnce,
        PermissionOptionKind::RejectAlways,
    ]
    .iter()
    .find_map(|k| {
        req.options
            .iter()
            .find(|o| o.kind == *k)
            .map(|o| o.option_id.to_string())
    })
}

fn approval_option(o: &PermissionOption) -> ApprovalOption {
    ApprovalOption {
        id: o.option_id.to_string(),
        name: o.name.clone(),
        kind: match o.kind {
            PermissionOptionKind::AllowOnce => ApprovalKind::AllowOnce,
            PermissionOptionKind::AllowAlways => ApprovalKind::AllowAlways,
            PermissionOptionKind::RejectAlways => ApprovalKind::RejectAlways,
            // Also for kinds a later ACP adds: never present one as a way to allow something.
            _ => ApprovalKind::RejectOnce,
        },
    }
}

/// Match a user's `choice` (option id, option name, or `allow`/`reject`) to an option id.
fn match_choice(req: &RequestPermissionRequest, choice: &str) -> Option<String> {
    let c = choice.trim();
    req.options
        .iter()
        .find(|o| o.option_id.to_string() == c || o.name.eq_ignore_ascii_case(c))
        .or_else(|| {
            let kinds: &[PermissionOptionKind] = match c.to_ascii_lowercase().as_str() {
                "allow" | "yes" | "approve" => &[
                    PermissionOptionKind::AllowOnce,
                    PermissionOptionKind::AllowAlways,
                ],
                "always" => &[PermissionOptionKind::AllowAlways],
                "reject" | "no" | "deny" => &[
                    PermissionOptionKind::RejectOnce,
                    PermissionOptionKind::RejectAlways,
                ],
                _ => &[],
            };
            kinds
                .iter()
                .find_map(|k| req.options.iter().find(|o| o.kind == *k))
        })
        .map(|o| o.option_id.to_string())
}

// ---------------------------------------------------------------------------
// Sessions
// ---------------------------------------------------------------------------

/// How the agent works; can change during a session, from one turn to the next.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentConfig {
    pub permission_mode: PermissionMode,
    /// The step of this turn ([`StepKind`]).
    pub step: Option<StepKind>,
    /// `None` = the agent's default model.
    pub model: Option<String>,
    pub effort: Option<Effort>,
}

impl AgentConfig {
    /// Read-only: the agent's own plan mode, if it has one.
    pub fn plan_mode(&self) -> bool {
        matches!(self.step, Some(StepKind::Plan | StepKind::Review))
    }
}

pub enum AcpCmd {
    Prompt(Input),
    Configure(AgentConfig),
    Cancel,
    /// `session/cancel` for one of the agent's subagents, by its session id.
    CancelSubagent(String),
    /// Send now: give the agent this in the turn that is running (`_session/steering`). The
    /// answer says whether it took it.
    Steer {
        input: Input,
        reply: oneshot::Sender<Result<(), String>>,
    },
    Shutdown,
}

/// Everything needed to start an ACP session for a block.
#[derive(Clone)]
pub struct AcpStart {
    pub block_id: BlockId,
    pub harness: HarnessKind,
    pub config: AgentConfig,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    pub profile: Option<Arc<MaterializedProfile>>,
    pub input: Input,
    /// Override the harness command (tests).
    pub command: Option<String>,
    /// Turnout's own tools.
    pub tools: Option<Access>,
    /// The project's artifacts folder.
    pub artifacts: Option<PathBuf>,
    /// The guide to dashboards ([`super::dashboards::SKILL`] written to a file), which the session's
    /// note points to.
    pub skill: Option<PathBuf>,
    /// The Code Graph guide (`SKILL.md`), passed ONLY when Code Graph is enabled for the project.
    pub codegraph_skill: Option<PathBuf>,
}

/// Where a session works.
#[derive(Clone, Debug)]
pub struct Place {
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
}

/// An agent's folder is fixed for the life of its process. To go on in another one, its session
/// is resumed there by a new process.
struct Elsewhere {
    session_id: String,
    place: Place,
    config: AgentConfig,
    queue: VecDeque<Input>,
    cmd_rx: mpsc::UnboundedReceiver<AcpCmd>,
}

type OnFailed = Box<dyn Fn(BlockId) + Send + Sync>;
/// Called when one of a chat's tool calls ended (a command may have started a server).
type OnToolDone = Arc<dyn Fn(BlockId) + Send + Sync>;

/// Notification sent to the runner when a prompt turn ends.
#[derive(Debug, Clone)]
pub struct TurnEnded {
    pub block_id: BlockId,
    pub stop_reason: String,
    /// The agent goes on with the next message right away.
    pub more: bool,
    /// Dropped once the chat's branch and folder agree again, see `Runner::settle`.
    pub settled: Arc<Mutex<Option<oneshot::Sender<()>>>>,
}

struct Handle {
    cmd: mpsc::UnboundedSender<AcpCmd>,
    start: AcpStart,
    broker: PermissionBroker,
    questions: Waiting,
    emitter: SessionEmitter,
    /// A turn is in progress (or about to start), as opposed to an idle live session.
    busy: Arc<AtomicBool>,
    /// Closed once the session has ended and reported everything.
    ended: tokio::sync::watch::Receiver<()>,
    /// The agent can be resumed in another folder (`None` until it has said so).
    movable: Arc<Mutex<Option<bool>>>,
    /// Go on here from the next turn on.
    place: Arc<Mutex<Option<Place>>>,
}

pub struct AcpManager {
    link: HubLink,
    cache: LocalCache,
    sessions: Mutex<HashMap<BlockId, Handle>>,
    turn_tx: mpsc::UnboundedSender<TurnEnded>,
    store: Option<turnout_cas::BlobStore>,
    /// Called when a chat's agent fails.
    failed: Mutex<Option<OnFailed>>,
    tool_done: Mutex<Option<OnToolDone>>,
}

impl AcpManager {
    pub fn new(
        link: HubLink,
        cache: LocalCache,
        turn_tx: mpsc::UnboundedSender<TurnEnded>,
    ) -> Self {
        Self {
            link,
            cache,
            sessions: Default::default(),
            turn_tx,
            store: None,
            failed: Mutex::new(None),
            tool_done: Mutex::new(None),
        }
    }

    pub fn on_failed(&self, f: impl Fn(BlockId) + Send + Sync + 'static) {
        *self.failed.lock().unwrap() = Some(Box::new(f));
    }

    pub fn on_tool_done(&self, f: impl Fn(BlockId) + Send + Sync + 'static) {
        *self.tool_done.lock().unwrap() = Some(Arc::new(f));
    }

    /// Where files that agents show are kept ([`super::media`]).
    pub fn with_store(mut self, store: turnout_cas::BlobStore) -> Self {
        self.store = Some(store);
        self
    }

    pub fn is_running(&self, block_id: BlockId) -> bool {
        self.sessions.lock().unwrap().contains_key(&block_id)
    }

    /// The agent is working right now. Idle sessions (kept alive for follow-ups) are not busy.
    pub fn is_busy(&self, block_id: BlockId) -> bool {
        self.sessions
            .lock()
            .unwrap()
            .get(&block_id)
            .is_some_and(|h| h.busy.load(Ordering::SeqCst))
    }

    pub fn active_blocks(&self) -> Vec<BlockId> {
        self.sessions.lock().unwrap().keys().copied().collect()
    }

    /// Start (or restart) the ACP session of a block.
    pub async fn start(self: &Arc<Self>, start: AcpStart) -> anyhow::Result<()> {
        self.stop(start.block_id);
        let mut emitter =
            SessionEmitter::new(start.block_id, self.link.clone(), self.cache.clone()).await?;
        emitter.store = self.store.clone();
        let (tx, rx) = mpsc::unbounded_channel();
        let broker = PermissionBroker::default();
        let questions = Waiting::default();
        let busy = Arc::new(AtomicBool::new(true));
        let (ending, ended) = tokio::sync::watch::channel(());
        let movable = Arc::new(Mutex::new(None));
        let place = Arc::new(Mutex::new(None));
        self.sessions.lock().unwrap().insert(
            start.block_id,
            Handle {
                cmd: tx.clone(),
                start: start.clone(),
                broker: broker.clone(),
                questions: questions.clone(),
                emitter: emitter.clone(),
                busy: busy.clone(),
                ended,
                movable: movable.clone(),
                place: place.clone(),
            },
        );
        let this = self.clone();
        let turn_tx = self.turn_tx.clone();
        tokio::spawn(async move {
            let _ending = ending;
            let (block_id, harness) = (start.block_id, start.harness);
            let (mut start, mut rx) = (start, rx);
            let memory = AgentMemory::new(block_id, harness, this.link.clone(), this.cache.clone());
            let mut input = std::mem::take(&mut start.input);
            let mut how = memory.catch_up(&mut input).await;
            let mut queue = VecDeque::from([input]);
            let result = loop {
                let from = match how {
                    Ok(from) => from,
                    Err(e) => break Err(e),
                };
                let run = Run {
                    emitter: emitter.clone(),
                    memory: memory.clone(),
                    broker: broker.clone(),
                    questions: questions.clone(),
                    busy: busy.clone(),
                    turn_tx: turn_tx.clone(),
                    movable: movable.clone(),
                    place: place.clone(),
                    tool_done: this.tool_done.lock().unwrap().clone(),
                };
                let result = run_session(start.clone(), from, queue, rx, run).await;
                // Its process is gone, and with it whoever waited for an answer.
                questions.clear();
                match result {
                    Ok(Some(r)) => {
                        tracing::info!(%block_id, cwd = %r.place.cwd.display(), "resuming the agent elsewhere");
                        start.cwd = r.place.cwd;
                        start.env = r.place.env;
                        start.config = r.config;
                        how = Ok(Start::Resume(r.session_id));
                        (queue, rx) = (r.queue, r.cmd_rx);
                    }
                    Ok(None) => break Ok(()),
                    Err(e) => break Err(e),
                }
            };
            // Only forget the handle if it is still ours (not stopped or replaced).
            let ours = {
                let mut map = this.sessions.lock().unwrap();
                let ours = map.get(&block_id).is_some_and(|h| h.cmd.same_channel(&tx));
                if ours {
                    map.remove(&block_id);
                }
                ours
            };
            match result {
                Ok(()) => tracing::info!(%block_id, "acp session ended"),
                // The last turn already reported its outcome (the chat may be waiting for
                // review); a follow-up simply starts a new session.
                // Some agents also complain when they are stopped in the middle of something.
                Err(e) if !ours || !busy.load(Ordering::SeqCst) => {
                    tracing::info!(%block_id, error = %e, "idle acp session ended");
                }
                Err(e) => {
                    tracing::warn!(%block_id, error = %e, "acp session failed");
                    let mut text = format!("{e:#}");
                    if text.contains("Authentication required") {
                        text.push_str(
                            "\n\nThe agent isn't logged in on this node. Add its login under \
                             Settings → Credentials, then retry.",
                        );
                    }
                    emitter
                        .note("stopped", "The agent stopped", false, text)
                        .await;
                    emitter
                        .status(BlockStatus::Failed, Some(format!("{e:#}")))
                        .await;
                    if let Some(f) = this.failed.lock().unwrap().as_ref() {
                        f(block_id);
                    }
                }
            }
        });
        Ok(())
    }

    fn send(&self, block_id: BlockId, cmd: AcpCmd) -> anyhow::Result<()> {
        let map = self.sessions.lock().unwrap();
        let h = map
            .get(&block_id)
            .ok_or_else(|| anyhow::anyhow!("no running ACP session for block {block_id}"))?;
        if matches!(cmd, AcpCmd::Prompt(_)) {
            h.busy.store(true, Ordering::SeqCst);
        }
        h.cmd
            .send(cmd)
            .map_err(|_| anyhow::anyhow!("ACP session for block {block_id} has ended"))
    }

    pub fn prompt(&self, block_id: BlockId, input: Input) -> anyhow::Result<()> {
        self.send(block_id, AcpCmd::Prompt(input))
    }

    /// The agent whose session is alive.
    pub fn harness(&self, block_id: BlockId) -> Option<HarnessKind> {
        let map = self.sessions.lock().unwrap();
        map.get(&block_id).map(|h| h.start.harness)
    }

    /// Applies from the next turn on. Nothing to do without a session: a new one starts with it.
    pub fn configure(&self, block_id: BlockId, config: AgentConfig) {
        if let Some(h) = self.sessions.lock().unwrap().get_mut(&block_id) {
            h.start.config = config.clone();
            let _ = h.cmd.send(AcpCmd::Configure(config));
        }
    }

    /// Whether the chat's agent can go on in another folder with its memory.
    pub fn can_move(&self, block_id: BlockId) -> bool {
        let map = self.sessions.lock().unwrap();
        map.get(&block_id)
            .is_some_and(|h| *h.movable.lock().unwrap() == Some(true))
    }

    /// Go on in another folder from the next turn on.
    pub fn relocate(&self, block_id: BlockId, place: Place) {
        if let Some(h) = self.sessions.lock().unwrap().get_mut(&block_id) {
            h.start.cwd = place.cwd.clone();
            h.start.env = place.env.clone();
            *h.place.lock().unwrap() = Some(place);
        }
    }

    pub fn cancel(&self, block_id: BlockId) -> anyhow::Result<()> {
        self.send(block_id, AcpCmd::Cancel)
    }

    /// Send now: the agent takes `messages` into the turn it is working on, at its next tool
    /// boundary. `Err` says why it did not (then nothing was sent).
    pub async fn steer(&self, block_id: BlockId, messages: Vec<UserMessage>) -> Result<(), String> {
        let (reply, answer) = oneshot::channel();
        {
            let map = self.sessions.lock().unwrap();
            let h = map
                .get(&block_id)
                .ok_or("The agent is not running on this computer.")?;
            if !h.busy.load(Ordering::SeqCst) {
                return Err("The agent is not working on a turn.".into());
            }
            let input = Input::new(messages);
            h.cmd
                .send(AcpCmd::Steer { input, reply })
                .map_err(|_| "The agent has stopped.")?;
        }
        match tokio::time::timeout(std::time::Duration::from_secs(15), answer).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err("The agent stopped before it took the message.".into()),
            Err(_) => Err("The agent did not answer in time.".into()),
        }
    }

    /// Stops one of the agent's subagents, not the chat's agent.
    pub fn cancel_subagent(&self, block_id: BlockId, session_id: String) -> anyhow::Result<()> {
        self.send(block_id, AcpCmd::CancelSubagent(session_id))
    }

    pub fn resolve_permission(
        &self,
        block_id: BlockId,
        request_id: &str,
        choice: String,
    ) -> anyhow::Result<()> {
        let map = self.sessions.lock().unwrap();
        let h = map
            .get(&block_id)
            .ok_or_else(|| anyhow::anyhow!("no running ACP session for block {block_id}"))?;
        anyhow::ensure!(
            h.broker.resolve(request_id, choice),
            "no pending permission request {request_id}"
        );
        Ok(())
    }

    /// Give the agent the user's answer. Fails if nobody waits for it.
    pub fn answer_question(
        &self,
        block_id: BlockId,
        request_id: &str,
        answer: Answer,
    ) -> anyhow::Result<()> {
        let map = self.sessions.lock().unwrap();
        let waits = map
            .get(&block_id)
            .is_some_and(|h| h.questions.answer(request_id, answer));
        anyhow::ensure!(waits, "nobody waits for an answer to {request_id}");
        Ok(())
    }

    /// Questions that wait for an answer, by chat.
    pub fn waiting_questions(&self) -> Vec<(BlockId, Vec<String>)> {
        let map = self.sessions.lock().unwrap();
        map.iter()
            .map(|(id, h)| (*id, h.questions.ids()))
            .filter(|(_, ids)| !ids.is_empty())
            .collect()
    }

    /// Record something in the chat as said by its agent's session here.
    pub async fn emit(&self, block_id: BlockId, payload: SessionPayload) -> anyhow::Result<()> {
        let emitter = {
            let map = self.sessions.lock().unwrap();
            let h = map
                .get(&block_id)
                .ok_or_else(|| anyhow::anyhow!("this chat has no agent here"))?;
            h.emitter.clone()
        };
        emitter.emit(payload).await;
        Ok(())
    }

    /// Like [`Self::emit`], for a file Turnout's own tool showed: the agent's copy of it in the
    /// tool's result is not shown again.
    pub async fn emit_shown(
        &self,
        block_id: BlockId,
        hash: turnout_protocol::cas::BlobHash,
        payload: SessionPayload,
    ) -> anyhow::Result<()> {
        let emitter = {
            let map = self.sessions.lock().unwrap();
            let h = map
                .get(&block_id)
                .ok_or_else(|| anyhow::anyhow!("this chat has no agent here"))?;
            h.emitter.clone()
        };
        emitter.shown.lock().unwrap().insert(hash);
        emitter.emit(payload).await;
        Ok(())
    }

    /// Ask the user for the chat's agent (Turnout's `ask`). The question stays open after the
    /// agent stopped waiting: then the answer comes as the next message.
    pub async fn ask(&self, block_id: BlockId, asked: &questions::Asked) -> anyhow::Result<Asking> {
        let (emitter, waiting) = {
            let map = self.sessions.lock().unwrap();
            let h = map
                .get(&block_id)
                .ok_or_else(|| anyhow::anyhow!("this chat has no agent here"))?;
            (h.emitter.clone(), h.questions.clone())
        };
        let request_id = uuid::Uuid::now_v7().to_string();
        let rx = waiting.register(request_id.clone());
        emitter
            .emit(SessionPayload::Question {
                request_id: request_id.clone(),
                message: asked.message.clone(),
                fields: asked.fields.clone(),
                url: None,
                answer_later: true,
            })
            .await;
        Ok(Asking {
            rx,
            waiting,
            request_id,
        })
    }

    /// Stop the session (kills the agent process).
    pub fn stop(&self, block_id: BlockId) -> Option<AcpStart> {
        let h = self.sessions.lock().unwrap().remove(&block_id)?;
        let _ = h.cmd.send(AcpCmd::Shutdown);
        Some(h.start)
    }

    /// [`Self::stop`], and wait until the agent's last words are on their way to the Hub.
    pub async fn stop_and_wait(&self, block_id: BlockId) {
        let Some(h) = self.sessions.lock().unwrap().remove(&block_id) else {
            return;
        };
        let _ = h.cmd.send(AcpCmd::Shutdown);
        let mut ended = h.ended;
        // Nothing is ever sent: `changed` returns when the sender is dropped.
        if tokio::time::timeout(std::time::Duration::from_secs(5), ended.changed())
            .await
            .is_err()
        {
            tracing::warn!(%block_id, "agent took too long to stop");
        }
    }
}

/// A question of [`AcpManager::ask`]. Dropping it stops waiting: a later answer is a message.
pub struct Asking {
    pub rx: oneshot::Receiver<Answer>,
    waiting: Waiting,
    request_id: String,
}

impl Drop for Asking {
    fn drop(&mut self) {
        self.waiting.forget(&self.request_id);
    }
}

/// `elicitation/create` as plain JSON: the schema's type would sort the fields by name.
#[derive(Clone, Debug)]
struct Elicitation(serde_json::Value);

impl JsonRpcMessage for Elicitation {
    fn matches_method(method: &str) -> bool {
        method == "elicitation/create"
    }
    fn method(&self) -> &str {
        "elicitation/create"
    }
    fn to_untyped_message(&self) -> Result<UntypedMessage, agent_client_protocol::Error> {
        UntypedMessage::new(self.method(), &self.0)
    }
    fn parse_message(
        method: &str,
        params: &serde_json::Value,
    ) -> Result<Self, agent_client_protocol::Error> {
        if !Self::matches_method(method) {
            return Err(agent_client_protocol::Error::method_not_found());
        }
        Ok(Self(params.clone()))
    }
}

impl JsonRpcRequest for Elicitation {
    type Response = serde_json::Value;
}

/// Build the agent process: `sh -c 'unset …; cd "$0" && exec "$@"' <cwd> <cmd...>` so the CLI
/// starts in the workspace (ACP's `AcpAgentConfig` has no cwd) and without our own secrets.
pub(super) fn build_agent(start: &AcpStart) -> anyhow::Result<AcpAgent> {
    let cmdline = start
        .command
        .clone()
        .unwrap_or_else(|| harness_command(start.harness));
    let parsed = AcpAgent::from_str(&cmdline)
        .map_err(|e| anyhow::anyhow!("invalid harness command {cmdline:?}: {e}"))?
        .into_config();
    let mut given: Vec<&String> = start.env.iter().map(|(k, _)| k).collect();
    if let Some(p) = &start.profile {
        given.extend(p.env.iter().map(|(k, _)| k));
    }
    let ident = |k: &String| k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    let unset: String = crate::child_env::chat_private_names()
        .iter()
        .filter(|k| ident(k) && !given.contains(k))
        .map(|k| format!("unset {k}; "))
        .collect();
    let mut argv = vec![
        "sh".to_owned(),
        "-c".to_owned(),
        format!("{unset}cd \"$0\" && exec \"$@\""),
        start.cwd.display().to_string(),
        parsed.command().display().to_string(),
    ];
    argv.extend(parsed.arguments().iter().cloned());
    // ACP starts it in a process group of its own and stops that group with the session.
    let argv = super::procs::launch(argv, &start.cwd, &start.env);
    let mut cfg = AcpAgentConfig::new(&argv[0])
        .args(argv[1..].iter().cloned())
        .envs(parsed.environment().clone());
    if start.harness == HarnessKind::Antigravity && start.command.is_none() {
        // `agy` finds its files through `$HOME` only.
        if let Some(dir) = start.profile.as_ref().and_then(|p| p.dir.as_ref()) {
            cfg = cfg.arg(format!("--gemini_dir={}", dir.join(".gemini").display()));
        }
        if start.config.permission_mode == PermissionMode::Bypass && !start.config.plan_mode() {
            cfg = cfg.arg("--dangerously-skip-permissions");
        }
    }
    cfg = cfg.envs(start.env.iter().cloned());
    if let Some(p) = &start.profile {
        cfg = cfg.envs(p.env.iter().cloned());
    }
    Ok(AcpAgent::new(cfg))
}

fn internal(e: anyhow::Error) -> agent_client_protocol::Error {
    agent_client_protocol::Error::internal_error().data(format!("{e:#}"))
}

/// ACP's error code for "log in first".
const AUTH_REQUIRED: i32 = -32000;

/// Pass on what a [`Stream`] made of an update, in order.
async fn deliver(emitter: &SessionEmitter, out: Vec<Out>) {
    for o in out {
        let ours = |h: &turnout_protocol::cas::BlobHash| emitter.shown.lock().unwrap().contains(h);
        match o {
            Out::Event(_, SessionPayload::Media { hash: Some(h), .. }) if ours(&h) => {}
            Out::Blob { hash, .. } if ours(&hash) => {}
            Out::Event(id, payload) => emitter.emit_as(id, payload).await,
            Out::Blob { hash, bytes } => emitter.keep(&hash, &bytes).await,
            Out::Live {
                id,
                part,
                at,
                text,
                sub,
            } => {
                let chunk = LiveChunk {
                    block_id: emitter.block_id,
                    id,
                    part,
                    at,
                    text,
                    subagent: sub,
                };
                let turn = emitter.turn();
                emitter.link.emit(DaemonEvent::Live { chunk, turn }).await;
            }
        }
    }
}

/// Reads on in the output files of the commands that run in the background. `only`: just that
/// command's (before its end is told). One reader at a time, so nothing is read twice.
async fn read_background(
    state: &Mutex<Stream>,
    reading: &tokio::sync::Mutex<()>,
    only: Option<&str>,
) -> Vec<Out> {
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    const MOST: u64 = 1024 * 1024;
    let _one = reading.lock().await;
    let files = state.lock().unwrap().background_files();
    let mut out = Vec::new();
    for (id, path, at) in files {
        if only.is_some_and(|o| o != id) {
            continue;
        }
        let Ok(mut f) = tokio::fs::File::open(&path).await else {
            continue;
        };
        if f.seek(std::io::SeekFrom::Start(at)).await.is_err() {
            continue;
        }
        let mut bytes = Vec::new();
        if f.take(MOST).read_to_end(&mut bytes).await.is_err() || bytes.is_empty() {
            continue;
        }
        out.extend(state.lock().unwrap().background_output(&id, &bytes));
    }
    out
}

/// `session/cancel` for a subagent that the agent announced: its work stops, the chat's goes on.
fn cancel_subagent(cx: &ConnectionTo<Agent>, state: &Mutex<Stream>, id: String) {
    if !state.lock().unwrap().is_subagent(&id) {
        tracing::warn!(%id, "asked to stop a subagent that is not known");
        return;
    }
    let _ = cx.send_notification(CancelNotification::new(SessionId::new(id)));
}

/// Note where the agent could go back to, see [`super::memory`].
async fn remember(
    memory: &AgentMemory,
    session: &serde_json::Value,
    update: &serde_json::Value,
) -> anyhow::Result<()> {
    match update["sessionUpdate"].as_str() {
        Some("cursor_update") if update["capabilities"]["fork"].is_object() => {
            let text = |v: &serde_json::Value| v.as_str().unwrap_or_default().to_owned();
            let at = Cursor {
                session: text(session),
                id: text(&update["cursorId"]),
            };
            memory.at(at).await
        }
        Some("agent_message_chunk" | "agent_thought_chunk" | "tool_call" | "tool_call_update") => {
            memory.answering().await
        }
        _ => Ok(()),
    }
}

/// What a session shares with the rest of the daemon.
struct Run {
    emitter: SessionEmitter,
    memory: AgentMemory,
    broker: PermissionBroker,
    questions: Waiting,
    busy: Arc<AtomicBool>,
    turn_tx: mpsc::UnboundedSender<TurnEnded>,
    movable: Arc<Mutex<Option<bool>>>,
    place: Arc<Mutex<Option<Place>>>,
    tool_done: Option<OnToolDone>,
}

/// `_session/steering`: the message joins the running turn (Claude takes it at its next tool
/// boundary). The agent must not start a turn of its own for it: that is Turnout's to do, when
/// this one ends. `taken` runs once the agent says it took it, before anything the agent wrote
/// after that answer is handled (the answer holds the dispatch loop while it runs), so it can
/// split what the agent says between the two messages.
async fn steer(
    cx: &ConnectionTo<Agent>,
    sid: &SessionId,
    supported: bool,
    input: &Input,
    artifacts: Option<&std::path::Path>,
    caps: &serde_json::Value,
    taken: impl Future<Output = ()> + Send + 'static,
) -> Result<(), String> {
    if !supported {
        return Err("This agent can't take a message while it works.".into());
    }
    let attached: Vec<String> = input
        .messages
        .iter()
        .flat_map(|m| m.attachments.iter().cloned())
        .collect();
    let (mut text, blocks) = match artifacts {
        Some(dir) => super::artifacts::prompt_blocks(dir, &attached, caps).await,
        None => Default::default(),
    };
    text.insert_str(0, &input.text());
    let mut prompt = vec![serde_json::json!({"type": "text", "text": text})];
    prompt.extend(blocks);
    let req = UntypedMessage::new(
        "_session/steering",
        serde_json::json!({
            "sessionId": sid,
            "prompt": prompt,
            "_meta": {"steering": {"idleBehavior": "promptRequired"}},
        }),
    )
    .map_err(|e| e.to_string())?;
    // Taken by whoever comes first: the answer, or giving up on it (then a late answer changes
    // nothing here).
    let (tx, rx) = oneshot::channel();
    let slot = Arc::new(Mutex::new(Some(tx)));
    cx.prepare_request(req)
        .on_receiving_result({
            let slot = slot.clone();
            async move |r: Result<serde_json::Value, agent_client_protocol::Error>| {
                let outcome = match r {
                    Err(e) => Err(format!("The agent refused it: {e}")),
                    Ok(r) => match r["outcome"].as_str() {
                        Some("injected") => Ok(()),
                        Some("promptRequired") => {
                            Err("The agent's turn is over. It gets it next.".into())
                        }
                        Some("startedNewTurn") => {
                            Err("The agent started a turn of its own for it.".into())
                        }
                        other => Err(format!(
                            "The agent answered {}.",
                            other.unwrap_or("nothing")
                        )),
                    },
                };
                let Some(tx) = slot.lock().unwrap().take() else {
                    return Ok(());
                };
                if outcome.is_ok() {
                    taken.await;
                }
                let _ = tx.send(outcome);
                Ok(())
            }
        })
        .map_err(|e| e.to_string())?;
    let mut rx = rx;
    match tokio::time::timeout(std::time::Duration::from_secs(10), &mut rx).await {
        Ok(answer) => answer.unwrap_or_else(|_| Err("The agent went away.".into())),
        // Its answer came just now and is being handled: wait for that.
        Err(_) if slot.lock().unwrap().take().is_none() => rx
            .await
            .unwrap_or_else(|_| Err("The agent went away.".into())),
        Err(_) => Err("The agent did not answer in time.".into()),
    }
}

/// Run one agent process. `Some`: go on with another one, in another folder.
async fn run_session(
    start: AcpStart,
    mut from: Start,
    mut queue: VecDeque<Input>,
    mut cmd_rx: mpsc::UnboundedReceiver<AcpCmd>,
    run: Run,
) -> anyhow::Result<Option<Elsewhere>> {
    let Run {
        emitter,
        memory,
        broker,
        questions,
        busy,
        turn_tx,
        movable,
        place,
        tool_done,
    } = run;
    let agent = build_agent(&start)?;
    let stream = Stream::new(start.harness, &start.cwd).with_artifacts(start.artifacts.as_deref());
    let state = Arc::new(Mutex::new(stream));
    let harness = start.harness;
    // Shared with the handler of permission requests.
    let mode = Arc::new(Mutex::new(start.config.permission_mode));
    let p_mode = mode.clone();
    let step = Arc::new(Mutex::new(start.config.step));
    let (p_step, q_step) = (step.clone(), step.clone());
    // The agent was kept planning, which ends its turn as if it had been stopped.
    let kept_planning = Arc::new(AtomicBool::new(false));
    let p_kept = kept_planning.clone();
    let p_artifacts = start.artifacts.clone();

    // Commands the agent sent to the background print to files: followed while they run.
    let reading = Arc::new(tokio::sync::Mutex::new(()));
    let follow = {
        let (state, reading, emitter) = (state.clone(), reading.clone(), emitter.clone());
        AbortOnDrop(tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
            loop {
                tick.tick().await;
                let out = read_background(&state, &reading, None).await;
                deliver(&emitter, out).await;
            }
        }))
    };
    let n_reading = reading.clone();
    let n_busy = busy.clone();
    let end_state = state.clone();
    let end_emitter = emitter.clone();

    let n_state = state.clone();
    let n_harness = harness;
    let n_emitter = emitter.clone();
    let n_memory = memory.clone();
    let p_emitter = emitter.clone();
    let p_state = state.clone();
    let q_emitter = emitter.clone();
    let q_state = state.clone();

    let ended = Client
        .v1()
        .name("turnoutd")
        // As plain JSON: these types don't have everything agents send.
        .on_receive_notification(
            async move |n: UntypedMessage, _cx| {
                let p = n.params();
                let out = match n.method() {
                    "session/update" => {
                        let (session, u) = (&p["sessionId"], &p["update"]);
                        let session_id = session.as_str().unwrap_or_default();
                        // Points to go back to are the chat's own, not a subagent's.
                        let own = !n_state.lock().unwrap().is_subagent(session_id);
                        if own && let Err(e) = remember(&n_memory, session, u).await {
                            tracing::warn!(error = %e, "remembering a point to go back to failed");
                        }
                        // What the agent can be asked with `/name`: the Hub keeps the list.
                        if u["sessionUpdate"] == "available_commands_update" {
                            if own {
                                let list = turnout_protocol::commands::parse_available(u);
                                n_emitter.commands(n_harness, list).await;
                            }
                            return Ok(());
                        }
                        // The agent named its session (`title: null` = cleared: ignored).
                        if u["sessionUpdate"] == "session_info_update" {
                            if own && let Some(t) = u["title"].as_str().filter(|t| !t.trim().is_empty()) {
                                n_emitter.title(t.to_owned()).await;
                            }
                            return Ok(());
                        }
                        let ended = u["sessionUpdate"] == "tool_call_update"
                            && matches!(u["status"].as_str(), Some("completed" | "failed"));
                        if ended && let Some(f) = &tool_done {
                            f(n_emitter.block_id);
                        }
                        // A command in the background ends: what it printed last comes first.
                        let mut out = Vec::new();
                        if let Some(id) = u["toolCallId"].as_str()
                            && !u["_meta"]["terminal_exit"].is_null()
                            && n_state.lock().unwrap().in_background(id)
                        {
                            out = read_background(&n_state, &n_reading, Some(id)).await;
                        }
                        out.extend(n_state.lock().unwrap().update_from(session_id, u));
                        // Claude starts a turn by itself when a command in the background ends.
                        // Its result (`usage_update` with a cost) is the only sign that turn is
                        // over: what it said is stored now, not with the next prompt's.
                        if own
                            && u["sessionUpdate"] == "usage_update"
                            && !u["cost"].is_null()
                            && !n_busy.load(Ordering::SeqCst)
                        {
                            out.extend(n_state.lock().unwrap().flush());
                        }
                        out
                    }
                    "_claude/sdkMessage" => n_state.lock().unwrap().raw_message(&p["message"]),
                    _ => return Ok(()),
                };
                deliver(&n_emitter, out).await;
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |req: RequestPermissionRequest, responder, _cx| {
                let respond = |id: Option<String>| {
                    RequestPermissionResponse::new(match id {
                        Some(id) => {
                            RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(id))
                        }
                        None => RequestPermissionOutcome::Cancelled,
                    })
                };
                let step = *p_step.lock().unwrap();
                if matches!(step, Some(StepKind::Plan | StepKind::Review))
                    && let Some((plan, keep)) = super::steps::exit_plan(&req)
                {
                    if step == Some(StepKind::Plan)
                        && !plan.is_empty()
                        && let Some(dir) = &p_artifacts
                        && let Err(e) = super::steps::save_plan(dir, &plan).await
                    {
                        tracing::warn!(error = %e, "saving the agent's plan failed");
                    }
                    p_kept.store(true, Ordering::SeqCst);
                    return responder.respond(respond(Some(keep)));
                }
                // A review changes nothing, whatever the chat's access.
                let tc = serde_json::to_value(&req.tool_call).unwrap_or_default();
                if step == Some(StepKind::Review)
                    && super::readonly::writes(tc.get("kind").and_then(|k| k.as_str()))
                {
                    return responder.respond(respond(refusal(&req)));
                }
                let mode = *p_mode.lock().unwrap();
                if mode != PermissionMode::Ask {
                    return responder.respond(respond(auto_choice(&req, mode)));
                }
                // Ask: surface to the Hub and answer later without holding the dispatch loop.
                let out = p_state.lock().unwrap().flush();
                deliver(&p_emitter, out).await;
                let request_id = uuid::Uuid::now_v7().to_string();
                let tc = serde_json::to_value(&req.tool_call).unwrap_or_default();
                let title = tc
                    .get("title")
                    .and_then(|t| t.as_str())
                    .map(str::to_owned)
                    .or_else(|| {
                        tc.get("toolCallId")
                            .and_then(|t| t.as_str())
                            .and_then(|id| p_state.lock().unwrap().title_of(id))
                    })
                    .unwrap_or_else(|| "Permission requested".into());
                let rx = broker.register(request_id.clone());
                p_emitter
                    .emit(SessionPayload::ApprovalReq {
                        request_id: request_id.clone(),
                        title,
                        options: req.options.iter().map(approval_option).collect(),
                    })
                    .await;
                let emitter = p_emitter.clone();
                tokio::spawn(async move {
                    let choice = rx.await.ok();
                    let id = choice.as_deref().and_then(|c| match_choice(&req, c));
                    if let Some(c) = choice {
                        emitter
                            .emit(SessionPayload::ApprovalRes {
                                request_id,
                                choice: c,
                            })
                            .await;
                    }
                    let _ = responder.respond(respond(id));
                });
                Ok(())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |req: Elicitation, responder, _cx| {
                let asked = match questions::from_elicitation(&req.0) {
                    Ok(a) => a,
                    Err(e) => {
                        tracing::warn!(error = %e, "an agent's question can't be shown");
                        return responder.respond_with_error(
                            agent_client_protocol::Error::invalid_params().data(e),
                        );
                    }
                };
                let out = q_state.lock().unwrap().flush();
                deliver(&q_emitter, out).await;
                if *q_step.lock().unwrap() == Some(StepKind::Build) {
                    let title = "Not asked: a build step decides itself";
                    q_emitter
                        .note("question", title, true, asked.message.clone())
                        .await;
                    let answer = Answer::closed(AnswerAction::Decline);
                    return responder.respond(questions::response(&asked.fields, &answer));
                }
                let request_id = uuid::Uuid::now_v7().to_string();
                let rx = questions.register(request_id.clone());
                q_emitter
                    .emit(SessionPayload::Question {
                        request_id: request_id.clone(),
                        message: asked.message,
                        fields: asked.fields.clone(),
                        url: asked.url,
                        answer_later: false,
                    })
                    .await;
                let (emitter, questions) = (q_emitter.clone(), questions.clone());
                let withdrawn = responder.cancellation();
                tokio::spawn(async move {
                    let answer = tokio::select! {
                        a = rx => a.unwrap_or(Answer::closed(AnswerAction::Cancel)),
                        _ = withdrawn.cancelled() => {
                            questions.forget(&request_id);
                            let answer = Answer::closed(AnswerAction::Cancel);
                            emitter
                                .emit(SessionPayload::Answer {
                                    request_id,
                                    answer: answer.clone(),
                                    note: Some("The agent withdrew the question.".into()),
                                })
                                .await;
                            answer
                        }
                    };
                    let _ = responder.respond(questions::response(&asked.fields, &answer));
                });
                Ok(())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(agent, async move |cx: ConnectionTo<Agent>| {
            // As plain JSON: these types don't have every capability agents announce.
            let init = cx
                .send_request(UntypedMessage::new("initialize", init_params(harness))?)
                .block_task()
                .await?;
            let caps = &init["agentCapabilities"];
            let profile = start.profile.as_deref();
            let private = crate::child_env::chat_private_names();
            let lookup = |name: &str| {
                let own = profile.and_then(|p| p.env.iter().find(|(k, _)| k == name));
                own.map(|(_, v)| v.clone()).or_else(|| {
                    (!private.iter().any(|p| p == name))
                        .then(|| std::env::var(name).ok())
                        .flatten()
                })
            };
            let no_servers = serde_json::Value::Null;
            let can_resume = caps["sessionCapabilities"]["resume"].is_object();
            *movable.lock().unwrap() = Some(can_resume);
            let (mut mcp, skipped) = mcp_servers_from_profile(
                profile.map_or(&no_servers, |p| &p.mcp_servers),
                &caps["mcpCapabilities"],
                &lookup,
            );
            if !skipped.is_empty() {
                emitter
                    .note(
                        "mcp",
                        "Some MCP servers were left out",
                        false,
                        skipped.join("\n"),
                    )
                    .await;
            }
            // Without `resume` the agent couldn't follow where its tools take it.
            if let Some(t) = &start.tools
                && can_resume
                && caps["mcpCapabilities"]["http"] == true
            {
                let ours = serde_json::json!({
                    "type": "http",
                    "name": "turnout",
                    "url": t.url,
                    "headers": [{"name": "Authorization", "value": format!("Bearer {}", t.token)}],
                });
                mcp.extend(serde_json::from_value::<McpServer>(ours));
            }
            let mut params =
                serde_json::to_value(NewSessionRequest::new(start.cwd.clone()).mcp_servers(mcp))
                    .unwrap_or_default();
            let user = profile.and_then(|p| p.session_instructions.as_deref());
            // In sandboxes it is in the agent's own file.
            let note = (start.artifacts.as_deref())
                .filter(|_| profile.is_none_or(|p| p.dir.is_none()))
                .map(|dir| {
                    super::artifacts::note(
                        dir,
                        start.skill.as_deref(),
                        start.codegraph_skill.as_deref(),
                    )
                });
            let bg_note = start.tools.is_some().then_some(super::bg::INSTRUCTIONS);
            let text = [note.as_deref(), bg_note, user].into_iter().flatten();
            let text = text.collect::<Vec<_>>().join("\n\n");
            // For agents that take none with the session: at the top of the first prompt.
            let mut preamble = None;
            if !text.is_empty() {
                match instruction_params(harness, caps, &text) {
                    Some(serde_json::Value::Object(extra)) => {
                        if let Some(p) = params.as_object_mut() {
                            p.extend(extra);
                        }
                    }
                    _ => {
                        let mut p = [note.as_deref(), bg_note]
                            .into_iter()
                            .flatten()
                            .map(|n| format!("{n}\n\n"))
                            .collect::<String>();
                        if let Some(u) = user {
                            p.push_str(&format!("## Instructions from the user\n\n{u}\n\n"));
                        }
                        preamble = Some(p);
                    }
                }
            }
            if harness == HarnessKind::ClaudeCode {
                // For tool input while it is being written, see `stream.rs`.
                params["_meta"]["claudeCode"]["emitRawSDKMessages"] =
                    serde_json::json!([{"type": "stream_event"}]);
            }
            // The folders of the other branches, which `switch_branch` leads to, and the artifacts,
            // which are next to them unless the folders have moved since.
            if caps["sessionCapabilities"]["additionalDirectories"].is_object()
                && let Some(all) = start.cwd.parent()
            {
                let mut dirs = vec![all];
                dirs.extend(start.artifacts.as_deref().filter(|a| !a.starts_with(all)));
                // So that the agent may read the guides (dashboards, and codegraph when enabled).
                dirs.extend(start.skill.as_deref().and_then(|s| s.parent()));
                dirs.extend(start.codegraph_skill.as_deref().and_then(|s| s.parent()));
                params["additionalDirectories"] = serde_json::json!(dirs);
            }
            let prompt_caps = caps["promptCapabilities"].clone();
            // `_session/steering`: claude-agent-acp and codex-acp.
            let can_steer = init["_meta"]["steering"]["supported"] == true;
            let method = match &from {
                Start::Resume(id) => {
                    params["sessionId"] = id.as_str().into();
                    "session/resume"
                }
                Start::Fork { at, .. } => {
                    params["sessionId"] = at.session.as_str().into();
                    params["cursorId"] = at.id.as_str().into();
                    "session/fork"
                }
                Start::New => "session/new",
            };
            let new_session = || UntypedMessage::new(method, params.clone());
            let mut session = cx.send_request(new_session()?).block_task().await;
            // Some agents ignore a key or a login until asked to use it. Only then, so that
            // one the agent finds by itself wins.
            if let Err(e) = &session
                && i32::from(e.code) == AUTH_REQUIRED
            {
                for attempt in auth_attempts(harness, &lookup) {
                    let authed = cx
                        .send_request(UntypedMessage::new("authenticate", attempt)?)
                        .block_task()
                        .await;
                    if authed.is_err() {
                        continue;
                    }
                    session = cx.send_request(new_session()?).block_task().await;
                    if session.is_ok() {
                        break;
                    }
                }
            }
            match (&from, &mut session) {
                (Start::Resume(id), Ok(s)) => s["sessionId"] = id.as_str().into(),
                // The agent has deleted it, or can't go back that far.
                (Start::Resume(_) | Start::Fork { .. }, Err(e))
                    if i32::from(e.code) != AUTH_REQUIRED =>
                {
                    tracing::warn!(error = %e, ?from, "the agent starts with a new session");
                    if let Some(p) = params.as_object_mut() {
                        p.remove("sessionId");
                        p.remove("cursorId");
                    }
                    let mut none = Input::default();
                    let input = queue.front_mut().unwrap_or(&mut none);
                    from = memory.start_over(input).await.map_err(internal)?;
                    let new = UntypedMessage::new("session/new", params.clone())?;
                    session = cx.send_request(new).block_task().await;
                }
                _ => {}
            }
            let session = session?;
            emitter
                .models(harness, turnout_protocol::models::parse_session(&session))
                .await;
            let mut model_opt = model_option(&session);
            let mut effort = effort_option(&session["configOptions"]);
            let has_allow_all = harness == HarnessKind::Copilot
                && session["configOptions"]
                    .as_array()
                    .is_some_and(|o| o.iter().any(|o| o["id"] == "allow_all"));
            let session: NewSessionResponse = serde_json::from_value(session)
                .map_err(agent_client_protocol::Error::into_internal_error)?;
            let sid = session.session_id.clone();
            memory
                .started(&from, &sid.to_string(), can_resume)
                .await
                .map_err(internal)?;
            let mut modes = session.modes;
            // What "default" means for this agent, for going back to it.
            let default_model = model_opt
                .as_ref()
                .map(|o| o.current.clone())
                .filter(|s| !s.is_empty());
            let default_effort = effort.as_ref().map(|o| {
                let named = o.values.iter().find(|v| *v == "default");
                named.unwrap_or(&o.current).clone()
            });
            // Applied before the next prompt.
            let mut config = Some(start.config.clone());
            let mut current = start.config.clone();
            let mut told = super::reconcile::Told::default();
            // What the session missed, which a command turn can't carry: for the next turn.
            let mut owed: Option<String> = None;
            // The dashboards the chat was told about last; a command turn can't carry the note.
            let mut latest: Option<Vec<turnout_protocol::dashboards::DashboardNote>> = None;

            loop {
                let mut input = match queue.pop_front() {
                    Some(t) => t,
                    None => {
                        if cmd_rx.is_empty() {
                            busy.store(false, Ordering::SeqCst);
                        }
                        match cmd_rx.recv().await {
                            Some(AcpCmd::Prompt(t)) => t,
                            Some(AcpCmd::Configure(c)) => {
                                config = Some(c);
                                continue;
                            }
                            Some(AcpCmd::Cancel) => continue,
                            Some(AcpCmd::CancelSubagent(id)) => {
                                cancel_subagent(&cx, &state, id);
                                continue;
                            }
                            Some(AcpCmd::Steer { reply, .. }) => {
                                let _ = reply.send(Err("The agent is not working on a turn.".into()));
                                continue;
                            }
                            Some(AcpCmd::Shutdown) | None => break,
                        }
                    }
                };
                busy.store(true, Ordering::SeqCst);
                if let Some(c) = config.as_ref() {
                    current = c.clone();
                }
                // Back where it started? Then there is nothing to do.
                let moved = place.lock().unwrap().take();
                if let Some(place) = moved.filter(|p| p.cwd != start.cwd || p.env != start.env) {
                    queue.push_front(input);
                    return Ok(Some(Elsewhere {
                        session_id: sid.to_string(),
                        place,
                        config: current,
                        queue,
                        cmd_rx,
                    }));
                }
                // A slash command is what the agent is given, alone: it takes the whole text as
                // the command and its arguments, so nothing of Turnout's can come with it. The
                // messages that waited behind it, what the session missed and the instructions of
                // a new session follow with the next turn.
                let command = input.command().map(str::to_owned);
                if let Some(d) = input.dashboards.take() {
                    latest = Some(d);
                }
                let mut telling = None;
                let mut text = match &command {
                    Some(c) => {
                        if input.messages.len() > 1 {
                            let rest = input.messages.split_off(1);
                            input.turn = input.messages.last().map(|m| m.event_id);
                            queue.push_front(Input::new(rest));
                        }
                        if let Some(m) = input.missed.take() {
                            owed = Some(match owed.take() {
                                Some(o) => format!("{o}\n\n{m}"),
                                None => m,
                            });
                        }
                        c.clone()
                    }
                    None => {
                        if let Some(o) = owed.take() {
                            input.missed = Some(match input.missed.take() {
                                Some(m) => format!("{o}\n\n{m}"),
                                None => o,
                            });
                        }
                        let mut text = input.text();
                        if let Some(now) = &latest {
                            let was = memory.told_dashboards().await.map_err(internal)?;
                            if let Some(note) = super::dashboards::note(now, &was) {
                                text.insert_str(0, &format!("{note}\n\n"));
                                telling = Some(now.clone());
                            }
                        }
                        if let Some(p) = preamble.take().filter(|_| from == Start::New) {
                            text.insert_str(0, &p);
                        }
                        told.tell(&mut text, &start.cwd).await;
                        text
                    }
                };
                emitter.begin_turn(input.turn).await.map_err(internal)?;
                if let Some(c) = config.take() {
                    *mode.lock().unwrap() = c.permission_mode;
                    *step.lock().unwrap() = c.step;
                    if let Some(modes) = &mut modes
                        && let Some(m) = preferred_modes(harness, c.permission_mode, c.plan_mode())
                            .iter()
                            .find_map(|w| {
                                modes.available_modes.iter().find(|m| {
                                    let id = m.id.to_string();
                                    // copilot: `https://agentclientprotocol.com/protocol/session-modes#agent`
                                    id == *w || id.rsplit_once('#').is_some_and(|(_, e)| e == *w)
                                })
                            })
                            .map(|m| m.id.clone())
                        && modes.current_mode_id != m
                    {
                        let req = SetSessionModeRequest::new(sid.clone(), m.clone());
                        match cx.send_request(req).block_task().await {
                            Ok(_) => modes.current_mode_id = m,
                            Err(e) => tracing::warn!(error = %e, "set session mode failed"),
                        }
                    }
                    if has_allow_all {
                        let req = UntypedMessage::new(
                            "session/set_config_option",
                            serde_json::json!({
                                "sessionId": sid,
                                "configId": "allow_all",
                                "value": allow_all(c.permission_mode),
                            }),
                        )?;
                        if let Err(e) = cx.send_request(req).block_task().await {
                            tracing::warn!(error = %e, "set allow_all failed");
                        }
                    }
                    // Apply model before effort: changing the model may change the effort options.
                    match (&mut model_opt, c.model.as_deref()) {
                        (None, Some(_)) => {
                            emitter
                                .note(
                                    "model",
                                    "This agent has no model selector here, so it uses its default",
                                    true,
                                    String::new(),
                                )
                                .await;
                        }
                        (Some(o), wanted) => {
                            let target = match wanted {
                                Some(w) => Some(o.resolve(w)),
                                None => default_model.clone(),
                            };
                            if let Some(w) = target
                                && o.current != w
                            {
                                let res: Result<serde_json::Value, _> = match &o.config_id {
                                    Some(cid) => {
                                        let req = UntypedMessage::new(
                                            "session/set_config_option",
                                            serde_json::json!({
                                                "sessionId": sid,
                                                "configId": cid,
                                                "value": w,
                                            }),
                                        )?;
                                        cx.send_request(req).block_task().await
                                    }
                                    None => {
                                        let req = UntypedMessage::new(
                                            "session/set_model",
                                            serde_json::json!({
                                                "sessionId": sid,
                                                "modelId": w,
                                            }),
                                        )?;
                                        cx.send_request(req).block_task().await
                                    }
                                };
                                match res {
                                    Ok(r) => {
                                        o.current = w;
                                        if r["configOptions"].is_array()
                                            && let Some(e) = effort_option(&r["configOptions"])
                                        {
                                            effort = Some(e);
                                        }
                                    }
                                    Err(e) => {
                                        emitter
                                            .note(
                                                "model",
                                                "The agent refused the model",
                                                false,
                                                e.to_string(),
                                            )
                                            .await;
                                    }
                                }
                            }
                        }
                        (None, None) => {}
                    }
                    let want = match (&effort, c.effort) {
                        (Some(o), Some(e)) => nearest_effort(&o.values, e).cloned(),
                        (Some(_), None) => default_effort.clone(),
                        (None, _) => None,
                    };
                    if let Some(e) = c.effort
                        && want.as_deref() != Some(e.as_str())
                    {
                        let title = match &want {
                            Some(w) => {
                                format!("This model has no effort level {e}, so it uses {w}")
                            }
                            None => "This agent has no effort levels here, so it uses its default"
                                .into(),
                        };
                        emitter.note("effort", &title, true, String::new()).await;
                    }
                    if let (Some(o), Some(w)) = (&mut effort, want)
                        && o.current != w
                    {
                        let req = UntypedMessage::new(
                            "session/set_config_option",
                            serde_json::json!({"sessionId": sid, "configId": o.id, "value": w}),
                        )?;
                        match cx.send_request(req).block_task().await {
                            Ok(_) => o.current = w,
                            Err(e) => {
                                emitter
                                    .note(
                                        "effort",
                                        "The agent refused the effort level",
                                        false,
                                        e.to_string(),
                                    )
                                    .await;
                            }
                        }
                    }
                }
                // The Hub records every user prompt itself (create / `POST .../prompt`);
                // re-emitting it here would duplicate it in the timeline.
                emitter.steering(can_steer).await;
                emitter.status(BlockStatus::Running, None).await;
                memory.asking(&input).await.map_err(internal)?;
                if let Some(told) = telling {
                    memory.tell_dashboards(&told).await.map_err(internal)?;
                }
                let attached: Vec<String> = input
                    .messages
                    .iter()
                    .flat_map(|m| m.attachments.iter().cloned())
                    .collect();
                let (line, blocks) = match &start.artifacts {
                    Some(dir) => {
                        super::artifacts::prompt_blocks(dir, &attached, &prompt_caps).await
                    }
                    None => Default::default(),
                };
                text.push_str(&line);
                let mut content = vec![ContentBlock::Text(TextContent::new(text))];
                content.extend(
                    blocks
                        .into_iter()
                        .filter_map(|b| serde_json::from_value(b).ok()),
                );
                let fut = cx
                    .send_request(PromptRequest::new(sid.clone(), content))
                    .block_task();
                tokio::pin!(fut);
                let mut shutdown = false;
                let resp = loop {
                    tokio::select! {
                        r = &mut fut => break Some(r),
                        cmd = cmd_rx.recv() => match cmd {
                            Some(AcpCmd::Prompt(t)) => queue.push_back(t),
                            Some(AcpCmd::Configure(c)) => config = Some(c),
                            Some(AcpCmd::Cancel) => {
                                let _ = cx.send_notification(CancelNotification::new(sid.clone()));
                            }
                            Some(AcpCmd::CancelSubagent(id)) => cancel_subagent(&cx, &state, id),
                            Some(AcpCmd::Steer { mut input, reply }) => {
                                // The note comes with the next turn.
                                if let Some(d) = input.dashboards.take() {
                                    latest = Some(d);
                                }
                                // Inline: until the agent has said it took the message, the turn's
                                // end must not be reported, or the Hub would see it before the
                                // message it now belongs to.
                                // What the agent said before its answer is about the message
                                // before, all after it about this one: `taken` runs between the
                                // two (see `steer`).
                                let taken = {
                                    let (state, emitter, turn) = (state.clone(), emitter.clone(), input.turn);
                                    async move {
                                        let out = state.lock().unwrap().flush();
                                        deliver(&emitter, out).await;
                                        if let Err(e) = emitter.begin_turn(turn).await {
                                            tracing::warn!(error = %e, "keeping the turn failed");
                                        }
                                    }
                                };
                                let taken = steer(
                                    &cx, &sid, can_steer, &input, start.artifacts.as_deref(), &prompt_caps,
                                    taken,
                                ).await;
                                if taken.is_ok() {
                                    let _ = memory.steered(&input).await;
                                }
                                let _ = reply.send(taken);
                            }
                            Some(AcpCmd::Shutdown) | None => { shutdown = true; break None; }
                        }
                    }
                };
                let out = state.lock().unwrap().flush();
                deliver(&emitter, out).await;
                if shutdown {
                    break;
                }
                let stop_reason = match resp {
                    Some(Ok(r)) => serde_json::to_value(r.stop_reason)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_owned))
                        .unwrap_or_else(|| "end_turn".into()),
                    Some(Err(e)) => return Err(e),
                    None => break,
                };
                let (settled, done) = oneshot::channel();
                let _ = turn_tx.send(TurnEnded {
                    block_id: start.block_id,
                    stop_reason: stop_reason.clone(),
                    more: !queue.is_empty() || !cmd_rx.is_empty(),
                    settled: Arc::new(Mutex::new(Some(settled))),
                });
                // While the chat still counts as working, so nobody gets in between.
                let _ = done.await;
                if command.is_none() {
                    told.leaves(&start.cwd).await;
                }
                // Turn over and nothing queued: the block is done for now. The session stays
                // alive (idle) so a follow-up prompt — delivered as a fresh `StartBlock`
                // after the Hub re-grants the (sticky) lease — keeps the agent's context.
                if queue.is_empty() {
                    // Before the Hub hears "completed": it may merge the branch right away.
                    if cmd_rx.is_empty() {
                        busy.store(false, Ordering::SeqCst);
                    }
                    let planned = kept_planning.swap(false, Ordering::SeqCst);
                    let status = if stop_reason == "cancelled" && !planned {
                        BlockStatus::Failed
                    } else {
                        BlockStatus::Completed
                    };
                    emitter.status(status, Some(stop_reason)).await;
                }
            }
            Ok(None)
        })
        .await;
    // The agent's process is gone, and the commands it left running in the background with it.
    drop(follow);
    let out = end_state
        .lock()
        .unwrap()
        .end_background("The agent's session ended: Turnout no longer follows the command.");
    deliver(&end_emitter, out).await;
    ended.map_err(|e| anyhow::anyhow!("ACP ({}): {e}", harness.as_str()))
}

/// A task that stops when this is dropped.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn mcp_profile_conversion() {
        let v = json!({"mcpServers": {
            "fs": {"command": "mcp-fs", "args": ["/tmp"], "env": {"A": "1"}},
            "web": {"type": "http", "url": "http://localhost:1234/mcp", "headers": {"A": "Bearer ${T}"}},
            "old": {"type": "sse", "url": "http://localhost:1234/sse"},
            "off": {"command": "x", "enabled": false},
            "bad": {"note": "?"}
        }});
        let get = |n: &str| (n == "T").then(|| "t0k".to_owned());
        let caps = json!({"http": true});
        let (servers, mut skipped) = mcp_servers_from_profile(&v, &caps, &get);
        skipped.sort();
        assert_eq!(servers.len(), 2);
        assert!(skipped.len() == 2 && skipped[0].starts_with("bad") && skipped[1].contains("sse"));
        let j = serde_json::to_value(&servers).unwrap();
        let s = j.to_string();
        assert!(
            s.contains("mcp-fs")
                && s.contains("Bearer t0k")
                && s.contains("http://localhost:1234/mcp"),
            "{s}"
        );
        let none = mcp_servers_from_profile(&serde_json::Value::Null, &caps, &get);
        assert!(none.0.is_empty() && none.1.is_empty());
    }

    #[test]
    fn effort_levels() {
        // As announced by claude-agent-acp, and agy.
        let claude = json!([
            {"id": "model", "category": "model", "options": [{"value": "opus"}]},
            {"id": "effort", "category": "thought_level", "type": "select", "currentValue": "medium",
             "options": (["default", "low", "medium", "high", "xhigh", "max"].map(|v| json!({"value": v})))}
        ]);
        let o = effort_option(&claude).unwrap();
        assert_eq!((o.id.as_str(), o.current.as_str()), ("effort", "medium"));
        assert_eq!(nearest_effort(&o.values, Effort::Max).unwrap(), "max");
        let agy = json!([{"id": "thought_level", "category": "thought_level", "currentValue": "high",
            "options": [{"group": "g", "options": (["low", "medium", "high", "xhigh"].map(|v| json!({"value": v})))}]}]);
        let o = effort_option(&agy).unwrap();
        assert_eq!(nearest_effort(&o.values, Effort::Max).unwrap(), "xhigh");
        let opencode = ["low", "high", "max", "default"].map(str::to_owned);
        assert_eq!(nearest_effort(&opencode, Effort::Medium).unwrap(), "low");
        assert_eq!(
            nearest_effort(&["high".to_owned()], Effort::Low).unwrap(),
            "high"
        );
        assert_eq!(nearest_effort(&["on".to_owned()], Effort::Low), None);
        assert_eq!(effort_option(&json!(null)), None);
        assert_eq!(
            effort_option(&json!([{"id": "x", "category": "thought_level", "type": "boolean"}])),
            None
        );
    }

    #[test]
    fn model_options() {
        let modern = json!({"configOptions": [
            {"id": "model", "category": "model", "currentValue": "claude-sonnet-4-6", "options": [
                {"value": "claude-sonnet-4-6", "name": "Sonnet 4.6"},
                {"group": "more", "options": [{"value": "claude-opus-4-6", "name": "Opus 4.6"}]}
            ]}
        ]});
        let m = model_option(&modern).unwrap();
        assert_eq!(m.config_id.as_deref(), Some("model"));
        assert_eq!(m.current, "claude-sonnet-4-6");
        assert_eq!(m.resolve("opus 4.6"), "claude-opus-4-6");
        assert_eq!(m.resolve("CLAUDE-SONNET-4-6"), "claude-sonnet-4-6");
        assert_eq!(m.resolve("custom-model-id"), "custom-model-id");

        let legacy = json!({"models": {
            "currentModelId": "gpt-5",
            "availableModels": [
                {"modelId": "gpt-5", "name": "GPT-5"},
                {"modelId": "gpt-5-mini", "name": "GPT-5 Mini"}
            ]
        }});
        let m = model_option(&legacy).unwrap();
        assert_eq!(m.config_id, None);
        assert_eq!(m.current, "gpt-5");
        assert_eq!(m.resolve("gpt-5 mini"), "gpt-5-mini");
        assert_eq!(model_option(&json!({})), None);
    }

    #[test]
    fn permission_profiles() {
        assert_eq!(
            preferred_modes(HarnessKind::ClaudeCode, PermissionMode::Bypass, false)[0],
            "bypassPermissions"
        );
        assert_eq!(
            preferred_modes(HarnessKind::ClaudeCode, PermissionMode::Auto, true)[0],
            "plan"
        );
        // What each agent offers -> what Ask / Auto / Bypass / plan pick.
        let pick = |harness, offered: &[&str], mode, plan| {
            preferred_modes(harness, mode, plan)
                .iter()
                .find(|w| {
                    offered
                        .iter()
                        .any(|o| o == *w || o.rsplit_once('#').is_some_and(|(_, e)| e == **w))
                })
                .copied()
        };
        let sess = "https://agentclientprotocol.com/protocol/session-modes#";
        let copilot = [
            format!("{sess}agent"),
            format!("{sess}plan"),
            format!("{sess}autopilot"),
        ];
        let copilot: Vec<&str> = copilot.iter().map(String::as_str).collect();
        for (harness, offered, want) in [
            (
                HarnessKind::ClaudeCode,
                &[
                    "default",
                    "acceptEdits",
                    "plan",
                    "auto",
                    "bypassPermissions",
                ][..],
                ["default", "acceptEdits", "bypassPermissions", "plan"],
            ),
            (
                HarnessKind::Codex,
                &["read-only", "workspace-write", "agent", "agent-full-access"],
                ["read-only", "", "agent-full-access", "read-only"],
            ),
            (
                HarnessKind::Antigravity,
                &["default", "accept-edits", "auto", "plan"],
                ["default", "accept-edits", "auto", "plan"],
            ),
            (
                HarnessKind::Kimi,
                &["default", "auto", "yolo", "plan"],
                ["default", "yolo", "auto", "plan"],
            ),
            (
                HarnessKind::Qwen,
                &["plan", "default", "auto-edit", "auto", "yolo"],
                ["default", "auto-edit", "yolo", "plan"],
            ),
            (
                HarnessKind::Copilot,
                &copilot[..],
                ["agent", "agent", "agent", "plan"],
            ),
        ] {
            let got = [
                (PermissionMode::Ask, false),
                (PermissionMode::Auto, false),
                (PermissionMode::Bypass, false),
                (PermissionMode::Auto, true),
            ]
            .map(|(m, plan)| pick(harness, offered, m, plan).unwrap_or(""));
            assert_eq!(got, want, "{harness}");
        }
        assert_eq!(allow_all(PermissionMode::Bypass), "on");
        assert_eq!(allow_all(PermissionMode::Ask), "off");
        let req: RequestPermissionRequest = serde_json::from_value(json!({
            "sessionId": "s",
            "toolCall": {"toolCallId": "t1"},
            "options": [
                {"optionId": "a1", "name": "Allow", "kind": "allow_once"},
                {"optionId": "a2", "name": "Always", "kind": "allow_always"},
                {"optionId": "r1", "name": "Reject", "kind": "reject_once"}
            ]
        }))
        .unwrap();
        assert_eq!(
            auto_choice(&req, PermissionMode::Auto).as_deref(),
            Some("a1")
        );
        assert_eq!(
            auto_choice(&req, PermissionMode::Bypass).as_deref(),
            Some("a2")
        );
        assert_eq!(match_choice(&req, "Reject").as_deref(), Some("r1"));
        assert_eq!(match_choice(&req, "a2").as_deref(), Some("a2"));
        assert_eq!(match_choice(&req, "deny").as_deref(), Some("r1"));
        assert_eq!(match_choice(&req, "??"), None);
        assert_eq!(refusal(&req).as_deref(), Some("r1"));
        assert!(super::super::readonly::writes(Some("edit")));
        assert!(!super::super::readonly::writes(Some("read")));

        let b = PermissionBroker::default();
        let mut rx = b.register("x".into());
        assert!(b.resolve("x", "allow".into()));
        assert_eq!(rx.try_recv().unwrap(), "allow");
        assert!(!b.resolve("x", "allow".into()));
    }

    #[test]
    fn harness_command_override() {
        // SAFETY: test-only env mutation of a variable no other test reads.
        unsafe { std::env::set_var("TURNOUT_HARNESS_CMD_CODEX", "my-agent --acp") };
        assert_eq!(harness_command(HarnessKind::Codex), "my-agent --acp");
        assert_eq!(harness_command(HarnessKind::Antigravity), "agy acp");
        assert!(crate::capabilities::detect_harnesses().contains(&HarnessKind::Codex));
    }

    #[test]
    fn build_agent_keeps_dbus_for_keyring_logins() {
        let start = AcpStart {
            block_id: BlockId::new(),
            harness: HarnessKind::Antigravity,
            config: AgentConfig {
                permission_mode: PermissionMode::Auto,
                step: None,
                model: None,
                effort: None,
            },
            cwd: PathBuf::from("/tmp"),
            env: vec![],
            profile: None,
            input: Input::default(),
            command: None,
            tools: None,
            artifacts: None,
            skill: None,
            codegraph_skill: None,
        };
        let cfg = build_agent(&start).unwrap().into_config();
        let script = &cfg.arguments()[1];
        assert!(script.contains("unset DISPLAY;"), "{script}");
        assert!(script.contains("unset WAYLAND_DISPLAY;"), "{script}");
        assert!(!script.contains("DBUS_SESSION_BUS_ADDRESS"), "{script}");
    }
}
