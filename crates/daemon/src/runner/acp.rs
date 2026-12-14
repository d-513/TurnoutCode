//! ACP bridge (`agent-client-protocol`, `process` feature): spawn harness CLIs, stream
//! session updates -> `SessionPayload`, permission requests (`auto`/`bypass`/`ask`),
//! harness profile injection (`inherit` vs `materialize` tmpfs), handoff context. OWNER: W4.
//!
//! One ACP connection (child process) per running block. The connection task owns the
//! session and receives [`AcpCmd`]s (prompt / cancel / shutdown). What the agent sends goes
//! through [`super::stream`]: live pieces straight to the Hub, finished messages and tool calls as
//! `SessionPayload`s through [`SessionEmitter`] (local cache + outbox -> Hub).
//!
//! Turn end with nothing queued -> `BlockStatus::Completed`; the session stays alive for follow-ups
//! (`Runner::start_block` reuses it). User prompts are recorded by the Hub, never re-emitted here.
//!
//! Harness commands (override with `TURNOUT_HARNESS_CMD_<KIND>`, e.g.
//! `TURNOUT_HARNESS_CMD_CLAUDE_CODE="claude-code-acp"`):
//! `claude_code` -> `claude-code-acp` | `claude-agent-acp` | `npx -y @agentclientprotocol/claude-agent-acp`,
//! `codex` -> `codex-acp` | `npx -y @agentclientprotocol/codex-acp`, `gemini` -> `gemini --experimental-acp` | npx, `antigravity` -> `agy acp`,
//! `ollama` / `llama_cpp` / `lm_studio` -> `opencode acp`.

use crate::{
    hub_client::HubLink,
    local_cache::LocalCache,
    runner::{
        profile::MaterializedProfile,
        stream::{Out, Stream},
        tools::Access,
    },
};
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
    events::LiveChunk,
    ids::{BlockId, SessionEventId},
    model::{
        BlockKind, BlockStatus, Effort, HarnessKind, PermissionMode, SessionEvent, SessionPayload,
    },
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
        self.emit_as(SessionEventId::new(), payload).await;
    }

    async fn emit_as(&self, id: SessionEventId, payload: SessionPayload) {
        let ev = SessionEvent {
            id,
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

    /// The chat's last session with this agent on this node.
    async fn session(&self, harness: HarnessKind) -> Option<String> {
        let key = format!("acp_session:{}:{harness}", self.block_id);
        self.cache.meta_get(&key).await.ok().flatten()
    }

    async fn remember_session(&self, harness: HarnessKind, id: &str) {
        let key = format!("acp_session:{}:{harness}", self.block_id);
        if let Err(e) = self.cache.meta_set(&key, id).await {
            tracing::warn!(error = %e, "remembering the agent's session failed");
        }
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

/// Claude sends the output of a running command only to clients that say they can append it.
fn init_params(harness: HarnessKind) -> serde_json::Value {
    let mut p =
        serde_json::to_value(InitializeRequest::new(ProtocolVersion::V1)).unwrap_or_default();
    if harness == HarnessKind::ClaudeCode {
        p["clientCapabilities"]["_meta"] =
            serde_json::json!({"terminal_output": true, "terminal_output_delta": true});
    }
    p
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

/// An agent's effort setting: the ACP config option of category `thought_level`. Its id, its
/// steps and whether there is one depend on the agent and its model.
#[derive(Debug, PartialEq)]
struct EffortOption {
    id: String,
    current: String,
    values: Vec<String>,
}

/// Find it in the `configOptions` of a session (JSON, so that kinds of options this version of
/// the schema doesn't know can't get in the way).
fn effort_option(options: &serde_json::Value) -> Option<EffortOption> {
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

/// The agent's value for `want`: that step, else the nearest one below, else above.
fn nearest_effort(values: &[String], want: Effort) -> Option<&String> {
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
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AgentConfig {
    pub permission_mode: PermissionMode,
    pub plan_mode: bool,
    pub effort: Option<Effort>,
}

pub enum AcpCmd {
    Prompt(String),
    Configure(AgentConfig),
    Cancel,
    Shutdown,
}

/// Everything needed to start an ACP session for a block.
#[derive(Clone)]
pub struct AcpStart {
    pub block_id: BlockId,
    pub block_kind: BlockKind,
    pub harness: HarnessKind,
    pub config: AgentConfig,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    pub profile: Option<Arc<MaterializedProfile>>,
    pub initial_prompt: Option<String>,
    pub handoff_context: Option<String>,
    /// Override the harness command (tests).
    pub command: Option<String>,
    /// Turnout's own tools.
    pub tools: Option<Access>,
}

/// Where a session works.
#[derive(Clone, Debug)]
pub struct Place {
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
}

/// An agent's folder is fixed for the life of its process. To go on in another one, its session
/// is resumed there by a new process.
struct Resume {
    session_id: String,
    place: Place,
    config: AgentConfig,
    queue: VecDeque<String>,
    cmd_rx: mpsc::UnboundedReceiver<AcpCmd>,
}

/// Notification sent to the runner when a prompt turn ends.
#[derive(Debug, Clone)]
pub struct TurnEnded {
    pub block_id: BlockId,
    pub stop_reason: String,
    /// Dropped once the chat's branch and folder agree again, see `Runner::settle`.
    pub settled: Arc<Mutex<Option<oneshot::Sender<()>>>>,
}

struct Handle {
    cmd: mpsc::UnboundedSender<AcpCmd>,
    start: AcpStart,
    broker: PermissionBroker,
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
        let (ending, ended) = tokio::sync::watch::channel(());
        let movable = Arc::new(Mutex::new(None));
        let place = Arc::new(Mutex::new(None));
        self.sessions.lock().unwrap().insert(
            start.block_id,
            Handle {
                cmd: tx.clone(),
                start: start.clone(),
                broker: broker.clone(),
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
            let mut queue = VecDeque::new();
            // Its process has ended since (restart, branch lent to another node), its memory
            // hasn't. With a context it is to start afresh.
            let mut resume = match start.handoff_context {
                Some(_) => None,
                None => emitter.session(harness).await,
            };
            let result = loop {
                let run = Run {
                    emitter: emitter.clone(),
                    broker: broker.clone(),
                    busy: busy.clone(),
                    turn_tx: turn_tx.clone(),
                    movable: movable.clone(),
                    place: place.clone(),
                };
                match run_session(start.clone(), resume.take(), queue, rx, run).await {
                    Ok(Some(r)) => {
                        tracing::info!(%block_id, cwd = %r.place.cwd.display(), "resuming the agent elsewhere");
                        start.cwd = r.place.cwd;
                        start.env = r.place.env;
                        start.config = r.config;
                        (start.initial_prompt, start.handoff_context) = (None, None);
                        (resume, queue, rx) = (Some(r.session_id), r.queue, r.cmd_rx);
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

    /// Applies from the next turn on. Nothing to do without a session: a new one starts with it.
    pub fn configure(&self, block_id: BlockId, config: AgentConfig) {
        if let Some(h) = self.sessions.lock().unwrap().get_mut(&block_id) {
            h.start.config = config;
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
        if start.config.permission_mode == PermissionMode::Bypass && !start.config.plan_mode {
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

/// Pass on what a [`Stream`] made of an update, in order.
async fn deliver(emitter: &SessionEmitter, out: Vec<Out>) {
    for o in out {
        match o {
            Out::Event(id, payload) => emitter.emit_as(id, payload).await,
            Out::Live { id, part, at, text } => {
                let chunk = LiveChunk {
                    block_id: emitter.block_id,
                    id,
                    part,
                    at,
                    text,
                };
                emitter.link.emit(DaemonEvent::Live(chunk)).await;
            }
        }
    }
}

/// What a session shares with the rest of the daemon.
struct Run {
    emitter: SessionEmitter,
    broker: PermissionBroker,
    busy: Arc<AtomicBool>,
    turn_tx: mpsc::UnboundedSender<TurnEnded>,
    movable: Arc<Mutex<Option<bool>>>,
    place: Arc<Mutex<Option<Place>>>,
}

/// Run one agent process. `Some`: go on with another one, in another folder.
async fn run_session(
    start: AcpStart,
    resume: Option<String>,
    mut queue: VecDeque<String>,
    mut cmd_rx: mpsc::UnboundedReceiver<AcpCmd>,
    run: Run,
) -> anyhow::Result<Option<Resume>> {
    let Run {
        emitter,
        broker,
        busy,
        turn_tx,
        movable,
        place,
    } = run;
    let agent = build_agent(&start)?;
    let state = Arc::new(Mutex::new(Stream::new(start.harness, &start.cwd)));
    let harness = start.harness;
    // Shared with the handler of permission requests.
    let mode = Arc::new(Mutex::new(start.config.permission_mode));
    let p_mode = mode.clone();

    let n_state = state.clone();
    let n_emitter = emitter.clone();
    let p_emitter = emitter.clone();
    let p_state = state.clone();
    let (r_state, r_emitter) = (state.clone(), emitter.clone());

    Client
        .v1()
        .name("turnoutd")
        .on_receive_notification(
            async move |n: SessionNotification, _cx| {
                let json = serde_json::to_value(&n.update).unwrap_or_default();
                let out = n_state.lock().unwrap().update(&json);
                deliver(&n_emitter, out).await;
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_notification(
            async move |n: UntypedMessage, _cx| {
                if n.method() == "_claude/sdkMessage" {
                    let out = r_state.lock().unwrap().raw_message(&n.params()["message"]);
                    deliver(&r_emitter, out).await;
                }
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
                        options: req.options.iter().map(|o| o.name.clone()).collect(),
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
        .connect_with(agent, async move |cx: ConnectionTo<Agent>| {
            // As plain JSON: these types don't have every capability agents announce.
            let init = cx
                .send_request(UntypedMessage::new("initialize", init_params(harness))?)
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
            if harness == HarnessKind::ClaudeCode {
                // For tool input while it is being written, see `stream.rs`.
                params["_meta"]["claudeCode"]["emitRawSDKMessages"] =
                    serde_json::json!([{"type": "stream_event"}]);
            }
            // The folders of the other branches, which `switch_branch` leads to.
            if caps["sessionCapabilities"]["additionalDirectories"].is_object()
                && let Some(all) = start.cwd.parent()
            {
                params["additionalDirectories"] = serde_json::json!([all]);
            }
            let method = match &resume {
                Some(id) => {
                    params["sessionId"] = id.as_str().into();
                    "session/resume"
                }
                None => "session/new",
            };
            let new_session = || UntypedMessage::new(method, params.clone());
            let mut session = cx.send_request(new_session()?).block_task().await;
            // `agy` ignores a key until asked to use it. Only then, so a Google login wins.
            if let Err(e) = &session
                && harness == HarnessKind::Antigravity
                && i32::from(e.code) == AUTH_REQUIRED
                && let Some(method) = [
                    ("GEMINI_API_KEY", "gemini-api-key"),
                    ("AGY_ADC_AUTH", "agent-platform"),
                ]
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
            let mut resumed = resume.is_some();
            if let Some(id) = &resume {
                match &mut session {
                    Ok(s) => s["sessionId"] = id.as_str().into(),
                    Err(e) if i32::from(e.code) == AUTH_REQUIRED => {}
                    // The agent has deleted it.
                    Err(e) => {
                        tracing::warn!(error = %e, "resuming the agent's session failed");
                        let title = "The agent could not be resumed and starts without its memory";
                        emitter.note("memory", title, false, e.to_string()).await;
                        if let Some(p) = params.as_object_mut() {
                            p.remove("sessionId");
                        }
                        let new = UntypedMessage::new("session/new", params.clone())?;
                        session = cx.send_request(new).block_task().await;
                        resumed = false;
                    }
                }
            }
            let session = session?;
            let mut effort = effort_option(&session["configOptions"]);
            let session: NewSessionResponse = serde_json::from_value(session)
                .map_err(agent_client_protocol::Error::into_internal_error)?;
            let sid = session.session_id.clone();
            if can_resume {
                emitter.remember_session(harness, &sid.to_string()).await;
            }
            let mut modes = session.modes;
            // What "default" means for this agent, for going back to it.
            let default_effort = effort.as_ref().map(|o| {
                let named = o.values.iter().find(|v| *v == "default");
                named.unwrap_or(&o.current).clone()
            });
            // Applied before the next prompt.
            let mut config = Some(start.config);
            let mut current = start.config;

            let first = match (&start.handoff_context, &start.initial_prompt) {
                (Some(ctx), Some(p)) => {
                    Some(format!("## Handoff context\n\n{ctx}\n\n## Task\n\n{p}"))
                }
                (Some(ctx), None) => {
                    Some(format!("## Handoff context\n\n{ctx}\n\nContinue the work."))
                }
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
                            Some(AcpCmd::Configure(c)) => {
                                config = Some(c);
                                continue;
                            }
                            Some(AcpCmd::Cancel) => continue,
                            Some(AcpCmd::Shutdown) | None => break,
                        }
                    }
                };
                busy.store(true, Ordering::SeqCst);
                if let Some(c) = config {
                    current = c;
                }
                // Back where it started? Then there is nothing to do.
                let moved = place.lock().unwrap().take();
                if let Some(place) = moved.filter(|p| p.cwd != start.cwd) {
                    queue.push_front(text);
                    return Ok(Some(Resume {
                        session_id: sid.to_string(),
                        place,
                        config: current,
                        queue,
                        cmd_rx,
                    }));
                }
                if let Some(p) = preamble.take().filter(|_| !resumed) {
                    text.insert_str(0, &p);
                }
                if let Some(c) = config.take() {
                    *mode.lock().unwrap() = c.permission_mode;
                    if let Some(modes) = &mut modes
                        && let Some(m) = preferred_modes(c.permission_mode, c.plan_mode)
                            .iter()
                            .find_map(|w| {
                                modes
                                    .available_modes
                                    .iter()
                                    .find(|m| m.id.to_string() == *w)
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
                            Some(AcpCmd::Configure(c)) => config = Some(c),
                            Some(AcpCmd::Cancel) => {
                                let _ = cx.send_notification(CancelNotification::new(sid.clone()));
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
                    settled: Arc::new(Mutex::new(Some(settled))),
                });
                // While the chat still counts as working, so nobody gets in between.
                let _ = done.await;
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
            Ok(None)
        })
        .await
        .map_err(|e| anyhow::anyhow!("ACP ({}): {e}", harness.as_str()))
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
        // As announced by claude-agent-acp, agy and opencode.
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
