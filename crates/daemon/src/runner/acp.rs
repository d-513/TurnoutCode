//! ACP bridge (`agent-client-protocol`, `process` feature): spawn harness CLIs, stream
//! session updates -> `SessionPayload`, permission requests (`auto`/`bypass`/`ask`),
//! harness profile injection (`inherit` vs `materialize` tmpfs), handoff context. OWNER: W4.
//!
//! One ACP connection (child process) per running block. The connection task owns the
//! session and receives [`AcpCmd`]s (prompt / cancel / shutdown). Session updates are
//! mapped to `SessionPayload`s ([`map_update`]) and emitted through [`SessionEmitter`]
//! (local cache + outbox -> Hub). Agent text chunks are coalesced per turn into one
//! `AgentMsg` (flushed before tool calls to preserve ordering).
//!
//! Turn end with nothing queued -> `BlockStatus::Completed`; the session stays alive for follow-ups
//! (`Runner::start_block` reuses it). User prompts are recorded by the Hub, never re-emitted here.
//!
//! Harness commands (override with `TURNOUT_HARNESS_CMD_<KIND>`, e.g.
//! `TURNOUT_HARNESS_CMD_CLAUDE_CODE="claude-code-acp"`):
//! `claude_code` -> `claude-code-acp` | `claude-agent-acp` | `npx -y @agentclientprotocol/claude-agent-acp`,
//! `codex` -> `codex-acp` | `npx -y @agentclientprotocol/codex-acp`, `gemini` -> `gemini --experimental-acp` | npx, `antigravity` -> `agy acp`,
//! `ollama` / `llama_cpp` / `lm_studio` -> `opencode acp`.

use crate::{hub_client::HubLink, local_cache::LocalCache, runner::profile::MaterializedProfile};
use agent_client_protocol::{
    AcpAgent, AcpAgentConfig, Agent, Client, UntypedMessage,
    schema::ProtocolVersion,
    v1::{
        ConnectionTo,
        schema::{
            CancelNotification, ContentBlock, InitializeRequest, McpServer, NewSessionRequest,
            NewSessionResponse, PermissionOptionKind, PromptRequest, RequestPermissionOutcome,
            RequestPermissionRequest, RequestPermissionResponse, SelectedPermissionOutcome,
            SessionNotification, SetSessionModeRequest, TextContent,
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
    ids::{BlockId, SessionEventId},
    model::{BlockKind, BlockStatus, HarnessKind, PermissionMode, SessionEvent, SessionPayload},
    now_ms,
    rpc::{DaemonEvent, Json},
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
    link: HubLink,
    cache: LocalCache,
}

impl SessionEmitter {
    pub async fn new(block_id: BlockId, link: HubLink, cache: LocalCache) -> anyhow::Result<Self> {
        let start = cache.max_event_seq(block_id).await?;
        Ok(Self {
            block_id,
            seq: Arc::new(AtomicI64::new(start)),
            notes_id: start,
            link,
            cache,
        })
    }

    pub async fn emit(&self, payload: SessionPayload) {
        let ev = SessionEvent {
            id: SessionEventId::new(),
            block_id: self.block_id,
            seq: self.seq.fetch_add(1, Ordering::SeqCst) + 1,
            event_type: payload.event_type(),
            payload,
            created_at: now_ms(),
        };
        if let Err(e) = self.cache.cache_session_event(&ev).await {
            tracing::warn!(error = %e, "caching session event failed");
        }
        self.link.emit(DaemonEvent::SessionEvent(Json(ev))).await;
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
            })
            .await;
    }
}

// ---------------------------------------------------------------------------
// Session update mapping (pure, unit-tested)
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq)]
pub enum Mapped {
    AgentText(String),
    ToolCall {
        tool_call_id: String,
        title: String,
        status: String,
        raw: serde_json::Value,
    },
    Ignore,
}

/// Map an ACP `SessionUpdate` (as JSON, tag `sessionUpdate`) to our event model.
/// `titles` remembers tool-call titles so updates (which often omit them) stay readable.
pub fn map_update(v: &serde_json::Value, titles: &mut HashMap<String, String>) -> Mapped {
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_owned);
    match v.get("sessionUpdate").and_then(|x| x.as_str()) {
        Some("agent_message_chunk") => {
            let c = &v["content"];
            match (
                c.get("type").and_then(|t| t.as_str()),
                c.get("text").and_then(|t| t.as_str()),
            ) {
                (Some("text"), Some(t)) => Mapped::AgentText(t.to_owned()),
                _ => Mapped::Ignore,
            }
        }
        Some("tool_call") => {
            let id = s("toolCallId").unwrap_or_default();
            let title = s("title").unwrap_or_else(|| "tool".into());
            titles.insert(id.clone(), title.clone());
            Mapped::ToolCall {
                tool_call_id: id,
                title,
                status: s("status").unwrap_or_else(|| "pending".into()),
                raw: v.clone(),
            }
        }
        Some("tool_call_update") => {
            let id = s("toolCallId").unwrap_or_default();
            if let Some(t) = s("title") {
                titles.insert(id.clone(), t);
            }
            match s("status").as_deref() {
                Some(st @ ("completed" | "failed")) => Mapped::ToolCall {
                    title: titles.get(&id).cloned().unwrap_or_else(|| "tool".into()),
                    tool_call_id: id,
                    status: st.to_owned(),
                    raw: v.clone(),
                },
                _ => Mapped::Ignore,
            }
        }
        _ => Mapped::Ignore,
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
    if caps["sessionCapabilities"]["systemPrompt"].is_object() {
        return Some(serde_json::json!({
            "systemPrompt": {"mode": "append", "content": [{"type": "text", "text": text}]}
        }));
    }
    // What Claude's adapter took before there was a standard field.
    (harness == HarnessKind::ClaudeCode)
        .then(|| serde_json::json!({"_meta": {"systemPrompt": {"append": text}}}))
}

// ---------------------------------------------------------------------------
// Harness command resolution
// ---------------------------------------------------------------------------

/// Command line for a harness (`TURNOUT_HARNESS_CMD_<KIND>` override, else defaults).
pub fn harness_command(kind: HarnessKind) -> String {
    let var = format!("TURNOUT_HARNESS_CMD_{}", kind.as_str().to_ascii_uppercase());
    if let Ok(cmd) = std::env::var(&var)
        && !cmd.trim().is_empty()
    {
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
        HarnessKind::Gemini => first(
            &["gemini --experimental-acp"],
            "npx -y @google/gemini-cli --experimental-acp",
        ),
        HarnessKind::Antigravity => "agy acp".into(),
        HarnessKind::Ollama | HarnessKind::LlamaCpp | HarnessKind::LmStudio => {
            "opencode acp".into()
        }
    }
}

/// Session mode ids to request for a permission profile (first one the agent offers wins).
///
/// Claude: `default acceptEdits plan auto bypassPermissions`; codex: `read-only
/// workspace-write agent agent-full-access`; gemini: `default autoEdit yolo plan`;
/// agy: `default accept-edits auto plan`; opencode: `build plan`.
pub fn preferred_modes(mode: PermissionMode, plan_mode: bool) -> &'static [&'static str] {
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
        ],
        PermissionMode::Auto => &["acceptEdits", "accept-edits", "autoEdit", "auto", "default"],
        // Not simply "leave it": the user's own settings, or codex by default, may let the
        // agent decide for itself. codex asks before edits only in `read-only`.
        PermissionMode::Ask => &["default", "read-only"],
    }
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

pub enum AcpCmd {
    Prompt(String),
    Cancel,
    Shutdown,
}

/// Everything needed to start an ACP session for a block.
#[derive(Clone)]
pub struct AcpStart {
    pub block_id: BlockId,
    pub block_kind: BlockKind,
    pub harness: HarnessKind,
    pub permission_mode: PermissionMode,
    pub plan_mode: bool,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    pub profile: Option<Arc<MaterializedProfile>>,
    pub initial_prompt: Option<String>,
    pub handoff_context: Option<String>,
    /// Override the harness command (tests).
    pub command: Option<String>,
}

/// Notification sent to the runner when a prompt turn ends.
#[derive(Debug, Clone)]
pub struct TurnEnded {
    pub block_id: BlockId,
    pub stop_reason: String,
}

struct Handle {
    cmd: mpsc::UnboundedSender<AcpCmd>,
    start: AcpStart,
    broker: PermissionBroker,
    /// A turn is in progress (or about to start), as opposed to an idle live session.
    busy: Arc<AtomicBool>,
}

pub struct AcpManager {
    link: HubLink,
    cache: LocalCache,
    sessions: Mutex<HashMap<BlockId, Handle>>,
    turn_tx: mpsc::UnboundedSender<TurnEnded>,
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
        }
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
        let emitter =
            SessionEmitter::new(start.block_id, self.link.clone(), self.cache.clone()).await?;
        let (tx, rx) = mpsc::unbounded_channel();
        let broker = PermissionBroker::default();
        let busy = Arc::new(AtomicBool::new(true));
        self.sessions.lock().unwrap().insert(
            start.block_id,
            Handle {
                cmd: tx.clone(),
                start: start.clone(),
                broker: broker.clone(),
                busy: busy.clone(),
            },
        );
        let this = self.clone();
        let turn_tx = self.turn_tx.clone();
        tokio::spawn(async move {
            let (block_id, harness) = (start.block_id, start.harness);
            let result =
                run_session(start, rx, emitter.clone(), broker, busy.clone(), turn_tx).await;
            // Only forget the handle if it is still ours (not replaced by a restart).
            {
                let mut map = this.sessions.lock().unwrap();
                if map.get(&block_id).is_some_and(|h| h.cmd.same_channel(&tx)) {
                    map.remove(&block_id);
                }
            }
            match result {
                Ok(()) => tracing::info!(%block_id, "acp session ended"),
                // The last turn already reported its outcome (the chat may be waiting for
                // review); a follow-up simply starts a new session.
                Err(e) if !busy.load(Ordering::SeqCst) => {
                    tracing::info!(%block_id, error = %e, "idle acp session ended");
                }
                Err(e) => {
                    tracing::warn!(%block_id, error = %e, "acp session failed");
                    let mut text = format!("{e:#}");
                    if text.contains("Authentication required") {
                        text.push_str(
                            "\n\nThe agent isn't logged in on this node. Add a login under \
                             Settings → Agents, then retry.",
                        );
                    }
                    if runs_local_models(harness) && text.contains("No models are available") {
                        text.push_str(
                            "\n\nopencode, which runs local models, has no model configured \
                             here. Add your local model to ~/.config/opencode/opencode.json on \
                             this computer (for a sandbox: Settings → Agents → Files), then \
                             retry. Turnout turns off its free cloud models, so nothing was sent.",
                        );
                    }
                    emitter
                        .note("stopped", "The agent stopped", false, text)
                        .await;
                    emitter
                        .status(BlockStatus::Failed, Some(format!("{e:#}")))
                        .await;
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

    pub fn prompt(&self, block_id: BlockId, text: String) -> anyhow::Result<()> {
        self.send(block_id, AcpCmd::Prompt(text))
    }

    pub fn cancel(&self, block_id: BlockId) -> anyhow::Result<()> {
        self.send(block_id, AcpCmd::Cancel)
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

    /// Stop the session (kills the agent process).
    pub fn stop(&self, block_id: BlockId) -> Option<AcpStart> {
        let h = self.sessions.lock().unwrap().remove(&block_id)?;
        let _ = h.cmd.send(AcpCmd::Shutdown);
        Some(h.start)
    }

    /// Cross-harness handoff: stop the current CLI, record a `Handoff` event, and start
    /// `to` with `context` injected as the first prompt.
    pub async fn switch_harness(
        self: &Arc<Self>,
        block_id: BlockId,
        to: HarnessKind,
        profile: Option<Arc<MaterializedProfile>>,
        context: String,
        fallback: Option<AcpStart>,
    ) -> anyhow::Result<()> {
        let prev = self
            .stop(block_id)
            .or(fallback)
            .ok_or_else(|| anyhow::anyhow!("block {block_id} has no ACP session to hand off"))?;
        let emitter = SessionEmitter::new(block_id, self.link.clone(), self.cache.clone()).await?;
        emitter
            .emit(SessionPayload::Handoff {
                from: prev.harness,
                to,
                context: context.clone(),
            })
            .await;
        let mut next = prev;
        next.harness = to;
        next.profile = profile;
        next.command = None;
        next.initial_prompt = None;
        next.handoff_context = Some(context);
        self.start(next).await
    }
}

/// Build the agent process: `sh -c 'unset …; cd "$0" && exec "$@"' <cwd> <cmd...>` so the CLI
/// starts in the workspace (ACP's `AcpAgentConfig` has no cwd) and without our own secrets.
fn runs_local_models(kind: HarnessKind) -> bool {
    matches!(
        kind,
        HarnessKind::Ollama | HarnessKind::LlamaCpp | HarnessKind::LmStudio
    )
}

fn build_agent(start: &AcpStart) -> anyhow::Result<AcpAgent> {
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
    let unset: String = crate::child_env::private_names()
        .iter()
        .filter(|k| ident(k) && !given.contains(k))
        .map(|k| format!("unset {k}; "))
        .collect();
    let mut cfg = AcpAgentConfig::new("sh")
        .arg("-c")
        .arg(format!("{unset}cd \"$0\" && exec \"$@\""))
        .arg(start.cwd.display().to_string())
        .arg(parsed.command().display().to_string())
        .args(parsed.arguments().iter().cloned())
        .envs(parsed.environment().clone());
    if start.harness == HarnessKind::Gemini {
        // Else it silently ignores the project's GEMINI.md and every MCP server in a folder
        // nobody has "trusted" in its terminal UI.
        cfg = cfg.env("GEMINI_CLI_TRUST_WORKSPACE", "true");
    }
    if runs_local_models(start.harness) {
        // Without a configured model opencode falls back to a free *cloud* one, so a chat the
        // user believes to be local would send the code away.
        cfg = cfg.env("OPENCODE_DISABLE_FREE_MODELS", "1");
    }
    if start.harness == HarnessKind::Antigravity && start.command.is_none() {
        // `agy` finds its files through `$HOME` only.
        if let Some(dir) = start.profile.as_ref().and_then(|p| p.dir.as_ref()) {
            cfg = cfg.arg(format!("--gemini_dir={}", dir.join(".gemini").display()));
        }
        if start.permission_mode == PermissionMode::Bypass && !start.plan_mode {
            cfg = cfg.arg("--dangerously-skip-permissions");
        }
    }
    cfg = cfg.envs(start.env.iter().cloned());
    if let Some(p) = &start.profile {
        cfg = cfg.envs(p.env.iter().cloned());
    }
    Ok(AcpAgent::new(cfg))
}

/// ACP's error code for "log in first".
const AUTH_REQUIRED: i32 = -32000;

#[derive(Default)]
struct TurnState {
    text: String,
    titles: HashMap<String, String>,
}

async fn flush_text(state: &Arc<Mutex<TurnState>>, emitter: &SessionEmitter, harness: HarnessKind) {
    let text = std::mem::take(&mut state.lock().unwrap().text);
    if !text.trim().is_empty() {
        emitter
            .emit(SessionPayload::AgentMsg { text, harness })
            .await;
    }
}

async fn run_session(
    start: AcpStart,
    mut cmd_rx: mpsc::UnboundedReceiver<AcpCmd>,
    emitter: SessionEmitter,
    broker: PermissionBroker,
    busy: Arc<AtomicBool>,
    turn_tx: mpsc::UnboundedSender<TurnEnded>,
) -> anyhow::Result<()> {
    let agent = build_agent(&start)?;
    let state = Arc::new(Mutex::new(TurnState::default()));
    let harness = start.harness;
    let mode = start.permission_mode;

    let n_state = state.clone();
    let n_emitter = emitter.clone();
    let p_emitter = emitter.clone();
    let p_state = state.clone();

    Client
        .v1()
        .name("turnoutd")
        .on_receive_notification(
            async move |n: SessionNotification, _cx| {
                let json = serde_json::to_value(&n.update).unwrap_or_default();
                let mapped = {
                    let mut st = n_state.lock().unwrap();
                    let m = map_update(&json, &mut st.titles);
                    if let Mapped::AgentText(t) = &m {
                        st.text.push_str(t);
                    }
                    m
                };
                if let Mapped::ToolCall { tool_call_id, title, status, raw } = mapped {
                    flush_text(&n_state, &n_emitter, harness).await;
                    n_emitter
                        .emit(SessionPayload::ToolCall { tool_call_id, title, status, raw })
                        .await;
                }
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |req: RequestPermissionRequest, responder, _cx| {
                let respond = |id: Option<String>| {
                    RequestPermissionResponse::new(match id {
                        Some(id) => RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(id)),
                        None => RequestPermissionOutcome::Cancelled,
                    })
                };
                if mode != PermissionMode::Ask {
                    return responder.respond(respond(auto_choice(&req, mode)));
                }
                // Ask: surface to the Hub and answer later without holding the dispatch loop.
                flush_text(&p_state, &p_emitter, harness).await;
                let request_id = uuid::Uuid::now_v7().to_string();
                let tc = serde_json::to_value(&req.tool_call).unwrap_or_default();
                let title = tc
                    .get("title")
                    .and_then(|t| t.as_str())
                    .map(str::to_owned)
                    .or_else(|| {
                        tc.get("toolCallId")
                            .and_then(|t| t.as_str())
                            .and_then(|id| p_state.lock().unwrap().titles.get(id).cloned())
                    })
                    .unwrap_or_else(|| "Permission requested".into());
                let rx = broker.register(request_id.clone());
                p_emitter
                    .emit(SessionPayload::ApprovalReq {
                        request_id: request_id.clone(),
                        title,
                        options: req.options.iter().map(|o| o.name.clone()).collect(),
                    })
                    .await;
                let emitter = p_emitter.clone();
                tokio::spawn(async move {
                    let choice = rx.await.ok();
                    let id = choice.as_deref().and_then(|c| match_choice(&req, c));
                    if let Some(c) = choice {
                        emitter
                            .emit(SessionPayload::ApprovalRes { request_id, choice: c })
                            .await;
                    }
                    let _ = responder.respond(respond(id));
                });
                Ok(())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(agent, async move |cx: ConnectionTo<Agent>| {
            // As plain JSON: these types don't have every capability agents announce.
            let init = cx
                .send_request(UntypedMessage::new(
                    "initialize",
                    InitializeRequest::new(ProtocolVersion::V1),
                )?)
                .block_task()
                .await?;
            let caps = &init["agentCapabilities"];
            let profile = start.profile.as_deref();
            let private = crate::child_env::private_names();
            let lookup = |name: &str| {
                let own = profile.and_then(|p| p.env.iter().find(|(k, _)| k == name));
                own.map(|(_, v)| v.clone()).or_else(|| {
                    (!private.iter().any(|p| p == name))
                        .then(|| std::env::var(name).ok())
                        .flatten()
                })
            };
            let no_servers = serde_json::Value::Null;
            let (mcp, skipped) = mcp_servers_from_profile(
                profile.map_or(&no_servers, |p| &p.mcp_servers),
                &caps["mcpCapabilities"],
                &lookup,
            );
            if !skipped.is_empty() {
                emitter
                    .note("mcp", "Some MCP servers were left out", false, skipped.join("\n"))
                    .await;
            }
            let mut params =
                serde_json::to_value(NewSessionRequest::new(start.cwd.clone()).mcp_servers(mcp))
                    .unwrap_or_default();
            let instructions = profile.and_then(|p| p.session_instructions.as_deref());
            // For agents that take none with the session: at the top of the first prompt.
            let mut preamble = None;
            if let Some(text) = instructions {
                match instruction_params(harness, caps, text) {
                    Some(serde_json::Value::Object(extra)) => {
                        if let Some(p) = params.as_object_mut() {
                            p.extend(extra);
                        }
                    }
                    _ => preamble = Some(format!("## Instructions from the user\n\n{text}\n\n")),
                }
            }
            let new_session = || UntypedMessage::new("session/new", params.clone());
            let mut session = cx.send_request(new_session()?).block_task().await;
            // `agy` ignores a key until asked to use it. Only then, so a Google login wins.
            if let Err(e) = &session
                && harness == HarnessKind::Antigravity
                && i32::from(e.code) == AUTH_REQUIRED
                && let Some(method) = [("GEMINI_API_KEY", "gemini-api-key"), ("AGY_ADC_AUTH", "agent-platform")]
                    .into_iter()
                    .find_map(|(var, method)| lookup(var).filter(|v| !v.is_empty()).map(|_| method))
            {
                cx.send_request(UntypedMessage::new(
                    "authenticate",
                    serde_json::json!({ "methodId": method }),
                )?)
                .block_task()
                .await?;
                session = cx.send_request(new_session()?).block_task().await;
            }
            let session: NewSessionResponse = serde_json::from_value(session?)
                .map_err(agent_client_protocol::Error::into_internal_error)?;
            let sid = session.session_id.clone();
            if let Some(modes) = &session.modes {
                let wanted = preferred_modes(start.permission_mode, start.plan_mode);
                if let Some(m) = wanted.iter().find_map(|w| {
                    modes.available_modes.iter().find(|m| m.id.to_string() == *w)
                })
                    && modes.current_mode_id != m.id
                        && let Err(e) = cx
                            .send_request(SetSessionModeRequest::new(sid.clone(), m.id.clone()))
                            .block_task()
                            .await
                        {
                            tracing::warn!(error = %e, "set session mode failed");
                        }
            }

            let mut queue: VecDeque<String> = VecDeque::new();
            let first = match (&start.handoff_context, &start.initial_prompt) {
                (Some(ctx), Some(p)) => Some(format!("## Handoff context\n\n{ctx}\n\n## Task\n\n{p}")),
                (Some(ctx), None) => Some(format!(
                    "## Handoff context\n\nYou are taking over this task from another coding agent.\n\n{ctx}\n\nContinue the work."
                )),
                (None, Some(p)) => Some(p.clone()),
                (None, None) => None,
            };
            if let Some(p) = first {
                queue.push_back(p);
            }
            loop {
                let mut text = match queue.pop_front() {
                    Some(t) => t,
                    None => {
                        if cmd_rx.is_empty() {
                            busy.store(false, Ordering::SeqCst);
                        }
                        match cmd_rx.recv().await {
                            Some(AcpCmd::Prompt(t)) => t,
                            Some(AcpCmd::Cancel) => continue,
                            Some(AcpCmd::Shutdown) | None => break,
                        }
                    }
                };
                if let Some(p) = preamble.take() {
                    text.insert_str(0, &p);
                }
                busy.store(true, Ordering::SeqCst);
                // The Hub records every user prompt itself (create / `POST .../prompt`);
                // re-emitting it here would duplicate it in the timeline.
                emitter.status(BlockStatus::Running, None).await;
                let fut = cx
                    .send_request(PromptRequest::new(
                        sid.clone(),
                        vec![ContentBlock::Text(TextContent::new(text))],
                    ))
                    .block_task();
                tokio::pin!(fut);
                let mut shutdown = false;
                let resp = loop {
                    tokio::select! {
                        r = &mut fut => break Some(r),
                        cmd = cmd_rx.recv() => match cmd {
                            Some(AcpCmd::Prompt(t)) => queue.push_back(t),
                            Some(AcpCmd::Cancel) => {
                                let _ = cx.send_notification(CancelNotification::new(sid.clone()));
                            }
                            Some(AcpCmd::Shutdown) | None => { shutdown = true; break None; }
                        }
                    }
                };
                flush_text(&state, &emitter, harness).await;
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
                let _ = turn_tx.send(TurnEnded {
                    block_id: start.block_id,
                    stop_reason: stop_reason.clone(),
                });
                // Turn over and nothing queued: the block is done for now. The session stays
                // alive (idle) so a follow-up prompt — delivered as a fresh `StartBlock`
                // after the Hub re-grants the (sticky) lease — keeps the agent's context.
                if queue.is_empty() {
                    // Before the Hub hears "completed": it may merge the branch right away.
                    if cmd_rx.is_empty() {
                        busy.store(false, Ordering::SeqCst);
                    }
                    let status = if stop_reason == "cancelled" {
                        BlockStatus::Failed
                    } else {
                        BlockStatus::Completed
                    };
                    emitter.status(status, Some(stop_reason)).await;
                }
            }
            Ok(())
        })
        .await
        .map_err(|e| anyhow::anyhow!("ACP ({}): {e}", harness.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn maps_updates() {
        let mut titles = HashMap::new();
        assert_eq!(
            map_update(
                &json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "hi"}}),
                &mut titles
            ),
            Mapped::AgentText("hi".into())
        );
        let tc = json!({"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Edit foo.rs", "status": "pending"});
        assert!(matches!(
            map_update(&tc, &mut titles),
            Mapped::ToolCall { ref title, ref status, .. } if title == "Edit foo.rs" && status == "pending"
        ));
        // In-progress updates are noise.
        assert_eq!(
            map_update(
                &json!({"sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "in_progress"}),
                &mut titles
            ),
            Mapped::Ignore
        );
        // Completion keeps the remembered title.
        assert!(matches!(
            map_update(&json!({"sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed"}), &mut titles),
            Mapped::ToolCall { ref title, ref status, .. } if title == "Edit foo.rs" && status == "completed"
        ));
        assert_eq!(
            map_update(
                &json!({"sessionUpdate": "plan", "entries": []}),
                &mut titles
            ),
            Mapped::Ignore
        );
    }

    #[test]
    fn real_session_update_serializes_with_tag() {
        use agent_client_protocol::v1::schema::{ContentChunk, SessionUpdate};
        let u = SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
            TextContent::new("yo"),
        )));
        let v = serde_json::to_value(&u).unwrap();
        assert_eq!(
            map_update(&v, &mut HashMap::new()),
            Mapped::AgentText("yo".into())
        );
    }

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
    fn permission_profiles() {
        assert_eq!(
            preferred_modes(PermissionMode::Bypass, false)[0],
            "bypassPermissions"
        );
        assert_eq!(preferred_modes(PermissionMode::Auto, true)[0], "plan");
        // What each agent offers -> what Ask / Auto / Bypass / plan pick.
        let pick = |offered: &[&str], mode, plan| {
            preferred_modes(mode, plan)
                .iter()
                .find(|w| offered.contains(w))
                .copied()
        };
        for (offered, want) in [
            (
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
                &["read-only", "workspace-write", "agent", "agent-full-access"],
                ["read-only", "", "agent-full-access", "read-only"],
            ),
            (
                &["default", "autoEdit", "yolo", "plan"],
                ["default", "autoEdit", "yolo", "plan"],
            ),
            (
                &["default", "accept-edits", "auto", "plan"],
                ["default", "accept-edits", "auto", "plan"],
            ),
        ] {
            let got = [
                (PermissionMode::Ask, false),
                (PermissionMode::Auto, false),
                (PermissionMode::Bypass, false),
                (PermissionMode::Auto, true),
            ]
            .map(|(m, plan)| pick(offered, m, plan).unwrap_or(""));
            assert_eq!(got, want);
        }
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

        let b = PermissionBroker::default();
        let mut rx = b.register("x".into());
        assert!(b.resolve("x", "allow".into()));
        assert_eq!(rx.try_recv().unwrap(), "allow");
        assert!(!b.resolve("x", "allow".into()));
    }

    #[test]
    fn harness_command_override() {
        // SAFETY: test-only env mutation of a variable no other test reads.
        unsafe { std::env::set_var("TURNOUT_HARNESS_CMD_LM_STUDIO", "my-agent --acp") };
        assert_eq!(harness_command(HarnessKind::LmStudio), "my-agent --acp");
        assert!(harness_command(HarnessKind::Gemini).ends_with(" --experimental-acp"));
    }
}
