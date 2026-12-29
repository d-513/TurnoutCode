//! Daemon <-> Hub RPC over `iroh` QUIC (blueprint §3, §4, §8).
//!
//! ## Connection model
//! * `turnoutd` always dials **outbound** to the Hub `EndpointId` with ALPN [`ALPN`].
//! * Every bi-stream (`open_bi()`, opened by *either* side) begins with exactly one
//!   [`StreamHeader`] frame (see [`crate::framing`]). What follows depends on the header:
//!   - [`StreamHeader::Control`] (opened by the daemon, exactly one per connection):
//!     daemon sends [`DaemonToHub::Hello`], Hub answers [`HubToDaemon::Welcome`] or
//!     [`HubToDaemon::Rejected`]; afterwards both sides exchange framed
//!     [`DaemonToHub`] / [`HubToDaemon`] messages (requests carry a `req_id`, answered by
//!     a `Response` with the same `req_id`; notifications have no reply).
//!   - All other headers switch the stream to **raw bytes** after the header
//!     (git stateless-rpc bodies, blob bytes, PTY/VNC/TCP/HTTP tunnels).
//!
//! ## Encoding caveat
//! Frames are `postcard`, which cannot (de)serialize `serde_json::Value` or internally
//! tagged enums. Such model types ([`SessionEvent`], [`ChatSetup`]) are
//! carried inside [`Json<T>`], which encodes them as a JSON string.

use crate::{
    api::{AgentConfigItem, AgentEntryContent, AgentEntryKind, FileEdit},
    artifacts::{ArtifactChange, ArtifactFiles},
    cas::{BlobHash, CasManifest},
    config::RepoConfig,
    credentials::{ChatSetup, Delivered, LoginRead, Offer, RequestOutcome},
    events::LiveChunk,
    ids::{BlockId, CredentialId, GrantId, NodeId, ProjectId, RunId, SessionEventId},
    model::{
        Block, BlockStatus, Effort, HarnessKind, IsolationTier, NodeCapabilities, NodeStatus,
        PermissionMode, Project, SessionEvent, StepKind, Workspace,
    },
    questions::Answer,
    sandboxes::{GuestBootstrap, SandboxBackendKind},
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// iroh ALPN for the Turnout daemon<->hub protocol.
pub const ALPN: &[u8] = b"turnout/rpc/1";

/// Wraps a value that must travel as a JSON string inside a postcard frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Json<T>(pub T);

impl<T: Serialize> Serialize for Json<T> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let json = serde_json::to_string(&self.0).map_err(serde::ser::Error::custom)?;
        s.serialize_str(&json)
    }
}
impl<'de, T: serde::de::DeserializeOwned> Deserialize<'de> for Json<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        serde_json::from_str(&s)
            .map(Json)
            .map_err(serde::de::Error::custom)
    }
}

/// First frame on every bi-stream.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum StreamHeader {
    /// Control channel (daemon -> hub, once per connection).
    Control,
    /// Git smart-HTTP over iroh (daemon -> hub). Daemon writes the request body then
    /// finishes its send side; Hub pipes it into `git <service> --stateless-rpc
    /// [--advertise-refs] <bare repo>` and streams stdout back.
    Git {
        project_id: ProjectId,
        service: GitService,
        advertise_refs: bool,
    },
    /// Upload blob bytes (daemon -> hub). Hub verifies the BLAKE3 hash, then replies with
    /// one [`BlobAck`] frame.
    BlobPut { hash: BlobHash, size: u64 },
    /// Download blob bytes (daemon -> hub). Hub replies with one [`BlobAck`] frame, then the
    /// raw bytes if `ok`.
    BlobGet { hash: BlobHash },
    /// A terminal of a branch on this node ([`crate::terminals`], hub -> daemon). Raw duplex bytes;
    /// resizes are sent on the control channel ([`HubRequest::PtyResize`]). On open, the daemon
    /// first replays the terminal's ring buffer. The node closes the stream for a terminal it
    /// doesn't have.
    Pty {
        terminal_id: crate::ids::TerminalId,
        cols: u16,
        rows: u16,
    },
    /// RFB (VNC) bytes of the chat's screen (`crate::desktop`), hub -> daemon. The node relays
    /// them to the screen's wayvnc and drops keys, pointer and clipboard unless the user has taken
    /// over.
    Vnc { block_id: BlockId },
    /// Raw TCP forward to `127.0.0.1:<port>` on the node (hub -> daemon).
    /// Used for `turnout forward` and HTTP web previews.
    Tcp {
        project_id: ProjectId,
        branch: String,
        port: u16,
    },
    /// Raw bytes to a sandbox backend's API (hub -> daemon): `host:port` or a Unix socket path.
    /// The node only connects to targets in its last [`HubRequest::ForwardTargets`] (or
    /// [`Welcome::forward_targets`]) and closes the stream on anything else. Sandboxes refuse all.
    Forward { target: String },
    /// The user watches a chat's browser (hub -> daemon): [`crate::browser`] frames both ways.
    Browser { block_id: BlockId },
    /// A language server for files of a branch's folder on this node (hub -> daemon): messages in
    /// both directions as [`crate::lsp`] says. The node starts the server (or reuses the running one)
    /// from its own table of commands; nothing the Hub sends names a program.
    Lsp {
        project_id: ProjectId,
        branch: String,
        server: crate::lsp::LspServer,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GitService {
    UploadPack,
    ReceivePack,
}

impl GitService {
    pub fn as_str(self) -> &'static str {
        match self {
            GitService::UploadPack => "git-upload-pack",
            GitService::ReceivePack => "git-receive-pack",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BlobAck {
    pub ok: bool,
    pub size: u64,
    pub error: Option<String>,
}

// ---------------------------------------------------------------------------
// Control channel
// ---------------------------------------------------------------------------

pub type ReqId = u64;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RpcError {
    /// One of [`rpc_error_codes`].
    pub code: String,
    pub message: String,
}

pub mod rpc_error_codes {
    /// Caller's `lease_epoch` is older than the Hub's (fenced after Force Unlock).
    pub const STALE_EPOCH: &str = "stale_epoch";
    pub const NOT_FOUND: &str = "not_found";
    pub const NOT_LEASE_HOLDER: &str = "not_lease_holder";
    pub const UNSUPPORTED: &str = "unsupported";
    /// Git is in the middle of something in that folder which can only be finished there.
    pub const UNFINISHED: &str = "unfinished";
    /// A chat is working there. Try again later.
    pub const BUSY: &str = "busy";
    /// Asked for in a way that can't work; the message is for the agent. Also what a dashboard's
    /// backend threw.
    pub const REJECTED: &str = "rejected";
    pub const INTERNAL: &str = "internal";
    /// Target node has no live connection to the Hub.
    pub const NODE_OFFLINE: &str = "node_offline";
    /// No response within the request deadline.
    pub const TIMEOUT: &str = "timeout";
}

pub type RpcResult<T> = Result<T, RpcError>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hello {
    pub protocol_version: u32,
    pub daemon_version: String,
    /// Known node id (persisted in the daemon's `local_cache.db`). `None` on first join.
    pub node_id: Option<NodeId>,
    /// One-time join token (first connection of a new node / child VM).
    pub join_token: Option<String>,
    pub name: String,
    pub isolation_tier: IsolationTier,
    pub capabilities: NodeCapabilities,
    /// Host node's local `git config --global user.name`, used by the Hub to auto-populate
    /// the user's sandbox Git identity when still undefined. Ignored for sandboxes.
    #[serde(default)]
    pub git_name: Option<String>,
    /// Host node's local `git config --global user.email`, used by the Hub to auto-populate
    /// the user's sandbox Git identity when still undefined. Ignored for sandboxes.
    #[serde(default)]
    pub git_email: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Welcome {
    pub node_id: NodeId,
    pub parent_node_id: Option<NodeId>,
    pub hub_version: String,
    /// Sandbox backend APIs this node routes to ([`StreamHeader::Forward`]).
    pub forward_targets: Vec<String>,
    /// When the node syncs its folders by itself ([`HubRequest::SetSyncMode`] on change).
    pub sync_mode: crate::sync::SyncMode,
}

#[allow(clippy::large_enum_variant)] // wire type; boxing buys nothing for postcard
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum DaemonToHub {
    Hello(Hello),
    Notify(DaemonEvent),
    Request {
        req_id: ReqId,
        body: DaemonRequest,
    },
    Response {
        req_id: ReqId,
        result: RpcResult<DaemonResponse>,
    },
}

#[allow(clippy::large_enum_variant)] // wire type; boxing buys nothing for postcard
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum HubToDaemon {
    Welcome(Welcome),
    Rejected {
        reason: String,
    },
    Request {
        req_id: ReqId,
        body: HubRequest,
    },
    Response {
        req_id: ReqId,
        result: RpcResult<HubResponse>,
    },
}

/// The message of the user that an agent was working on when something happened. Once the user has
/// gone back to before that message, the Hub ignores whatever still arrives about it. `None`: a
/// chat without any message.
pub type Turn = Option<SessionEventId>;

#[allow(clippy::large_enum_variant)] // wire type; boxing buys nothing for postcard
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum DaemonEvent {
    Heartbeat {
        active_blocks: Vec<BlockId>,
    },
    BlockStatus {
        block_id: BlockId,
        status: BlockStatus,
        detail: Option<String>,
        turn: Turn,
    },
    /// Daemon assigns `id` (UUIDv7) and `seq`; Hub dedupes by `id`.
    SessionEvent(Json<SessionEvent>),
    DiffStats {
        block_id: BlockId,
        files_changed: i64,
        lines_added: i64,
        lines_deleted: i64,
    },
    /// Whether the chat's agent takes messages into a running turn (`Work::can_steer`). Sent
    /// when each turn starts.
    Steering {
        block_id: BlockId,
        supported: bool,
    },
    /// The title the chat's agent gave its session (ACP `session_info_update`); queued like a session event.
    ChatTitle {
        block_id: BlockId,
        title: String,
    },
    /// What the chat's agent offers as slash commands (ACP `available_commands_update`), whole,
    /// whenever it changes ([`crate::commands`]). Never queued: the next session sends it again.
    Commands {
        harness: HarnessKind,
        commands: Vec<crate::commands::AgentCommand>,
    },
    /// A chat's browser opened, navigated, was taken over or closed (`state: None`). Never
    /// queued: the node resends all open ones when it connects.
    Browser {
        block_id: BlockId,
        state: Option<crate::browser::BrowserState>,
    },
    /// A chat's screen started, changed (size, windows, taken over) or closed (`state: None`).
    /// Never queued: the node resends all open ones when it connects.
    Desktop {
        block_id: BlockId,
        state: Option<crate::desktop::DesktopState>,
    },
    /// A chat's ports changed (block given, a port opened or closed). `None`: the chat has no
    /// block on this node any more and nothing of it listens. Never queued: the node resends all
    /// of them when it connects.
    Ports {
        block_id: BlockId,
        ports: Option<crate::ports::ChatPorts>,
    },
    /// A chat's ad-hoc background commands changed (started, exited, stopped, cleared). Never
    /// queued: the node resends all of them when it connects.
    BgCommands {
        block_id: BlockId,
        commands: Vec<crate::bg::BgCommand>,
    },
    /// The models the chat's agent offered in `session/new` ([`crate::models`]), whole, whenever a
    /// session starts. Never queued: the next session sends it again.
    Models {
        harness: HarnessKind,
        models: Vec<crate::models::AgentModel>,
    },
    /// A run of a command changed ([`crate::apps`]): started, running, ended. The node resends all
    /// its runs when it connects, so the Hub never has to ask. `ports` and `output_len` are left
    /// out: the ports come as [`DaemonEvent::Ports`] of the run's owner id ([`RunId::owner`]),
    /// the output as [`DaemonEvent::AppOutput`]. Never queued.
    App(crate::apps::AppRun),
    /// What a run wrote, from `offset` (UTF-16 units of all it wrote). Never queued.
    AppOutput {
        run_id: RunId,
        offset: u64,
        text: String,
    },
    /// The node forgot a finished run (the user cleared it, or it was one of too many).
    AppGone {
        run_id: RunId,
    },
    /// A terminal changed ([`crate::terminals`]): opened, running, ended. The node resends all its
    /// terminals when it connects. `ports` is left out: it comes as [`DaemonEvent::Ports`] of the
    /// terminal's owner id ([`crate::ids::TerminalId::owner`]). Never queued.
    Terminal(crate::terminals::Terminal),
    /// The node forgot a terminal (closed, its branch left, or an ended one of too many).
    TerminalGone {
        terminal_id: crate::ids::TerminalId,
    },
    /// Never queued: without a connection it is dropped, the finished event isn't.
    Live {
        chunk: LiveChunk,
        turn: Turn,
    },
    WorkspaceReady(Workspace),
    /// The chat is done with a branch it had opened ([`DaemonRequest::OpenBranch`]).
    BranchClosed {
        block_id: BlockId,
        branch: String,
    },
    /// `refs/remotes/origin/*` moved in a folder of this project (an agent pushed to or fetched
    /// from the real origin): the Hub fetches origin too.
    OriginMoved {
        project_id: ProjectId,
    },
    /// What of a branch folder the Hub does not have yet, and the sync in progress. Never
    /// queued: the node resends all of them when it connects.
    Sync(crate::sync::BranchSync),
    /// The check that a chat waited for after its turn did not run: the repo has none
    /// (`passed: false`), or it passed before and nothing changed since (`passed: true`).
    CheckSkipped {
        block_id: BlockId,
        passed: bool,
    },
    /// Executor role: lifecycle of a sandbox it runs.
    ChildNodeStatus {
        child_node_id: NodeId,
        status: NodeStatus,
        provider_instance: Option<String>,
    },
}

#[allow(clippy::large_enum_variant)] // wire type; boxing buys nothing for postcard
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum DaemonRequest {
    /// A chat posts to a dashboard ([`crate::dashboards`]). Answered with [`HubResponse::DashboardPosted`];
    /// `REJECTED` with what its backend threw, `BUSY` when it may work in a moment. The Hub runs each post
    /// id once, so a node that got no answer asks again.
    DashboardPost(crate::dashboards::DashboardPost),
    /// What a chat reads before it posts. Answered with [`HubResponse::DashboardInfo`].
    DashboardInfo { block_id: BlockId, name: String },
    /// Upload of all referenced blobs must be complete. Fenced by `lease_epoch`.
    CommitCasSnapshot {
        project_id: ProjectId,
        lease_epoch: i64,
        manifest: CasManifest,
    },
    LatestCasSnapshot {
        project_id: ProjectId,
        branch: String,
    },
    /// Returns the subset of `hashes` the Hub vault does not have yet.
    MissingBlobs { hashes: Vec<BlobHash> },
    /// The agent's setup and the credentials a chat starts with. `harness`: the agent about to
    /// start, which must be the chat's. Answered with [`HubResponse::ChatSetup`].
    ChatSetup {
        block_id: BlockId,
        harness: HarnessKind,
    },
    /// What the agent of a chat sees in `credentials()`. Answered with [`HubResponse::Offers`].
    Credentials { block_id: BlockId },
    /// The agent asks for a credential by name. Answered with [`HubResponse::Requested`].
    RequestCredential {
        block_id: BlockId,
        name: String,
        reason: String,
    },
    /// Offline-mode reconnect reconciliation (blueprint §6).
    ReconcileOffline {
        project_id: ProjectId,
        branch: String,
        base_epoch: i64,
        base_seq: i64,
        head_commit: String,
        manifest: Option<CasManifest>,
    },
    /// What has an agent's session missed of the conversation? Answered with
    /// [`HubResponse::CatchUp`].
    CatchUp {
        block_id: BlockId,
        harness: HarnessKind,
        /// Messages of the user the session has been given, oldest first. Empty: a new session.
        known: Vec<SessionEventId>,
        /// Those it gets right after this, so they are not part of the answer.
        next: Vec<SessionEventId>,
    },
    /// The agent of a running chat goes on with another branch, on this node. With `new_from` the
    /// branch is created from there. Answered with [`HubResponse::Switched`]; from then on this
    /// node holds that branch for the chat.
    SwitchBranch {
        block_id: BlockId,
        branch: String,
        new_from: Option<String>,
    },
    /// The agent of a running chat wants to use the folder of another branch for a while, on this
    /// node, and stay on its own. Nobody else starts there until [`DaemonEvent::BranchClosed`].
    /// Waits a little if the branch is in use. Answered with [`HubResponse::Switched`].
    OpenBranch {
        block_id: BlockId,
        branch: String,
        new_from: Option<String>,
    },
    /// The agent wants to go on on another node (by name). Answered once that is possible; the
    /// chat is moved right after.
    MoveToNode { block_id: BlockId, node: String },
    /// After a turn of `block_id`: the folder of `from` was renamed to `to` with `git branch -m`,
    /// and `from` is gone there. The branch is called `to` in Turnout from now on. Answered with
    /// `Ack`.
    RenameBranch {
        block_id: BlockId,
        from: String,
        to: String,
    },
    /// Branches, nodes and who works where, as text for the agent.
    Overview { block_id: BlockId },
    /// The agent calls one of Turnout's tools for working with other chats (`spawn`, `wait`,
    /// `message`, `read`, `chats`, `stop`, `report`). `call`: names this very call, so that a
    /// repeated one does not start another chat. May take up to a minute. Answered with
    /// [`HubResponse::Overview`] (the text for the agent).
    AgentTool {
        block_id: BlockId,
        tool: String,
        call: String,
        args: Json<serde_json::Value>,
    },
    /// The answers the user has given to these questions of a chat, e.g. while this node was
    /// offline. Answered with [`HubResponse::Answers`].
    Answers {
        block_id: BlockId,
        request_ids: Vec<String>,
    },
    /// The node keeps the project's artifacts folder from now on (until it disconnects): answered
    /// with [`HubResponse::Artifacts`]; later states come as [`HubRequest::ArtifactsUpdated`].
    FollowArtifacts { project_id: ProjectId },
    /// Files changed in the node's artifacts folder; blobs are uploaded. `block_id`: the chat that
    /// did it, if the node can tell (the only one of the project working there). Answered with
    /// [`HubResponse::Artifacts`], the state after it.
    ArtifactsChanged {
        project_id: ProjectId,
        block_id: Option<BlockId>,
        changes: Vec<ArtifactChange>,
    },
}

#[allow(clippy::large_enum_variant)] // wire type; boxing buys nothing for postcard
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum HubResponse {
    Ack,
    /// What the backend's `post` returned.
    DashboardPosted(Json<serde_json::Value>),
    DashboardInfo(crate::dashboards::DashboardInfo),
    CasCommitted {
        seq: i64,
    },
    CasSnapshot(Option<CasManifest>),
    MissingBlobs(Vec<BlobHash>),
    ChatSetup(Json<ChatSetup>),
    Offers(Vec<Offer>),
    Requested(RequestOutcome),
    Reconciled(ReconcileOutcome),
    /// Everything needed to set up the branch's workspace. The prompt in it is to be ignored.
    Switched(StartBlockSpec),
    Overview(String),
    CatchUp {
        /// How many of `known` are still part of the conversation. If not all, the user has gone
        /// back, and the session has to go back to before the first of the others.
        kept: u32,
        /// What to tell a session that knows just those.
        missed: Option<String>,
        /// The user cleared the chat after some of `known` (`/clear`): the session is not to be
        /// resumed or forked, the agent starts a new one.
        reset: bool,
    },
    /// `(request_id, answer)`: those that have one.
    Answers(Json<Vec<(String, Answer)>>),
    /// The whole artifacts folder of a project.
    Artifacts {
        version: i64,
        files: ArtifactFiles,
    },
}

/// A branch's folder on a node ([`HubRequest::MeasureFolders`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FolderInfo {
    pub branch: String,
    /// `None`: not measured yet.
    pub bytes: Option<u64>,
    /// Stashes made on the branch (`git stash list`), newest first.
    pub stashes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ReconcileOutcome {
    /// New offline branch pushed & merged cleanly.
    Merged,
    /// `base_epoch == current && base_seq == current` -> silent fast-forward.
    FastForwarded,
    /// Force Unlock happened: offline work moved to `<branch>-offline-<node>`, and an
    /// Agent-Managed Merge block was created.
    Quarantined {
        branch: String,
        /// `None`: the branch itself was deleted, so there is nothing to merge into.
        merge_block_id: Option<BlockId>,
    },
}

/// A message of the user on its way to the agent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UserMessage {
    pub event_id: SessionEventId,
    /// What the agent is given.
    pub text: String,
    /// The user's own words when `text` has more (a step's brief before them): what the node
    /// shows of the message while the Hub is away.
    pub said: Option<String>,
    /// Paths in the project's artifacts. The node has them in its folder before the agent gets
    /// the message, and passes them as the agent understands them (links, embedded text, images).
    pub attachments: Vec<String>,
}

/// Everything a runner needs to start/resume a block.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StartBlockSpec {
    pub block: Block,
    /// Other branches the chat still has open from an earlier turn ([`DaemonRequest::OpenBranch`]).
    pub open_branches: Vec<String>,
    pub project: Project,
    pub lease_epoch: i64,
    pub repo_config: RepoConfig,
    /// Hydrate this snapshot before starting (moving compute between nodes).
    pub restore_snapshot: Option<CasManifest>,
    /// What no agent has been given yet, oldest first. Empty: go on with what was interrupted.
    pub prompts: Vec<UserMessage>,
    /// `prompts` is the last message once more, because the user retries.
    pub again: bool,
    /// What the agent is working on from now on, see [`Turn`].
    pub turn: Turn,
    /// The step of what the agent is given now (the last message), or `reconcile` for a chat that
    /// is there to finish a merge, whatever its later messages are.
    pub step: Option<StepKind>,
    /// The merge this chat is there to finish. Started before the agent is, unless it already is
    /// or has been.
    pub merge: Option<StartMerge>,
    /// The dashboards this chat is told about, all of them, sorted by name.
    pub dashboards: Vec<crate::dashboards::DashboardNote>,
    /// Whether Turnout's Code Graph is enabled for this chat's project (gates MCP tools & prompt).
    #[serde(default)]
    pub codegraph_enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartMerge {
    /// Commit to merge into the branch, and the ref the Hub has it under.
    pub commit: String,
    pub git_ref: String,
    /// What to call it in conflict markers.
    pub name: String,
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InstanceOp {
    Start,
    Stop,
    Destroy,
    Status,
}

#[allow(clippy::large_enum_variant)] // wire type; boxing buys nothing for postcard
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum HubRequest {
    StartBlock(StartBlockSpec),
    /// Run a command of the branch's `.turnout.toml` in the background ([`crate::apps`]): make the
    /// folder ready, then start it. Answered with `App` (state `starting`); the rest comes as
    /// [`DaemonEvent::App`]. `NOT_FOUND`: no such command; `BUSY`: it is running already;
    /// `UNFINISHED`: git is in the middle of something in the folder.
    StartApp(Box<crate::apps::StartAppSpec>),
    /// Stop a run (its process group, `SIGTERM`, `SIGKILL` after 3 s) and answer when it is over.
    /// `forget`: also remove it from the node's list. `NOT_FOUND`: the node has no such run.
    StopApp {
        run_id: RunId,
        forget: bool,
    },
    /// The user takes the chat's screen over (`true`) or gives it back; `focus` a window too.
    /// Answered with [`DaemonResponse::Desktop`]. `NOT_FOUND`: the chat has no screen.
    DesktopTake {
        block_id: BlockId,
        taken: bool,
        focus: Option<i64>,
    },
    /// Stop whatever of this chat listens on `port` (its process group). `NOT_FOUND`: nothing does.
    /// Also for the port of a run: `block_id` is its [`RunId::owner`].
    StopPort {
        block_id: BlockId,
        port: u16,
    },
    /// Read the tail output of a chat's background command. Answered with [`DaemonResponse::BgOutput`].
    BgOutput {
        block_id: BlockId,
        id: String,
        lines: u32,
    },
    /// Stop one (`"bg-1"`) or `"all"` background commands of a chat. Answered with [`DaemonResponse::Ack`].
    BgStop {
        block_id: BlockId,
        id: String,
    },
    /// Answer a pending ACP `session/request_permission`.
    ResolvePermission {
        block_id: BlockId,
        request_id: String,
        choice: String,
    },
    /// Answer a question the agent is waiting on (`SessionPayload::Question`). `NOT_FOUND`: nobody
    /// waits for it (any more).
    AnswerQuestion {
        block_id: BlockId,
        request_id: String,
        answer: Json<Answer>,
    },
    CancelBlock {
        block_id: BlockId,
    },
    /// Send now: give the running agent these waiting messages in its turn (`_session/steering`),
    /// at its next tool boundary. `Ack`: it has them. An error says why not (the Hub keeps them
    /// waiting): the agent can't, or has no turn running.
    Steer {
        block_id: BlockId,
        messages: Vec<UserMessage>,
    },
    /// `session/cancel` for a subagent of the chat's agent. `NOT_FOUND`: no such agent process
    /// (any more).
    CancelSubagent {
        block_id: BlockId,
        session_id: String,
    },
    /// Run a Git + CAS snapshot now.
    Snapshot {
        project_id: ProjectId,
        branch: String,
    },
    /// Lease transfer: flush final Git + CAS snapshot, then stop using the branch.
    FlushAndRelease {
        project_id: ProjectId,
        branch: String,
        lease_epoch: i64,
    },
    /// Force Unlock fencing: the node's epoch is no longer valid.
    RevokeLease {
        project_id: ProjectId,
        branch: String,
        new_epoch: i64,
    },
    /// Idle & clean worktree: fast-forward to `commit` (fetched from `turnout`).
    FastForward {
        project_id: ProjectId,
        branch: String,
        commit: String,
    },
    PtyResize {
        terminal_id: crate::ids::TerminalId,
        cols: u16,
        rows: u16,
    },
    /// Open a terminal on a branch ([`crate::terminals`]): make the folder ready, then (in the
    /// background) its environment and the shell. Answered with `Terminal` (state `preparing`);
    /// the rest comes as [`DaemonEvent::Terminal`]. `BUSY`: too many; `UNFINISHED`: git is in the
    /// middle of something the folder can't be made ready through.
    OpenTerminal(Box<crate::terminals::OpenTerminalSpec>),
    /// End a terminal (its process group) and forget it. `NOT_FOUND`: the node has no such one.
    CloseTerminal {
        terminal_id: crate::ids::TerminalId,
    },
    /// Executor role: create a sandbox whose guest `turnoutd` joins with `guest` and nests
    /// under this node. Answered with `Provisioned`.
    ExecutorProvision {
        child_node_id: NodeId,
        kind: SandboxBackendKind,
        name: String,
        template: Option<String>,
        vm: bool,
        guest: GuestBootstrap,
        cpus: Option<u32>,
        mem_mib: Option<u32>,
        network: Option<String>,
        /// Optional explicit OCI runtime override (e.g. `"krun"`, `"kata"`).
        #[serde(default)]
        runtime: Option<String>,
    },
    /// Executor role: act on one of its sandboxes. `Status` answers `InstanceStatus`.
    ExecutorOp {
        child_node_id: NodeId,
        kind: SandboxBackendKind,
        instance: String,
        op: InstanceOp,
    },
    /// The sandbox backend APIs this node routes to (replaces the list it had).
    ForwardTargets {
        targets: Vec<String>,
    },
    /// The Hub setting changed: sync folders by themselves or only on request.
    SetSyncMode {
        mode: crate::sync::SyncMode,
    },
    /// Commit everything in the branch's (idle) worktree and push it to the Hub. No-op for a
    /// clean worktree. Concludes a merge whose conflicts are all resolved; refused
    /// ([`rpc_error_codes::UNFINISHED`]) for any other operation that isn't finished. Sent before
    /// merging.
    CommitBranch {
        project_id: ProjectId,
        branch: String,
        message: String,
    },
    /// A commit message for what is uncommitted in the branch's folder, from a one-shot session of
    /// `harness` (no tools; `model`, else its quickest), else made from the changed files. Answers
    /// within ~20 s.
    SuggestCommitMessage {
        project_id: ProjectId,
        branch: String,
        harness: Option<HarnessKind>,
        /// Only with `harness`; `None`: the quickest the agent offers.
        model: Option<String>,
        /// The nearest step the agent has; `None`: its least.
        effort: Option<Effort>,
        /// The agent's setup and login, as for a chat in this project here.
        setup: Option<Json<ChatSetup>>,
    },
    /// Run an installed compiler SCIP indexer (`rust-analyzer`, `scip-typescript`, `scip-go`,
    /// `scip-python`) in the branch's folder on this node and return the raw `.scip` payload.
    RunScipIndex {
        project_id: ProjectId,
        branch: String,
    },
    /// A short title for a chat, from a one-shot session of `harness` (no tools) that is given the
    /// chat's first message. Answered with `ChatTitle(None)` when the agent gave none. ~20 s.
    SuggestChatTitle {
        project_id: ProjectId,
        branch: String,
        harness: HarnessKind,
        /// `None`: the quickest the agent offers.
        model: Option<String>,
        /// The nearest step the agent has; `None`: its least.
        effort: Option<Effort>,
        /// The chat's first message.
        prompt: String,
        /// The agent's setup and login, as for a chat in this project here.
        setup: Json<ChatSetup>,
    },
    /// Change files in the branch's (idle) worktree by hand, all or nothing, and sync it. Without
    /// `edits`: only bring the worktree up to date and sync it. `NOT_FOUND`: there is none here.
    EditBranch {
        project_id: ProjectId,
        branch: String,
        lease_epoch: i64,
        edits: Json<Vec<FileEdit>>,
    },
    /// Put the branch's (idle) folder back to `manifest`: the branch at `manifest.base_commit`
    /// (the Hub has it already), with exactly that uncommitted work. What the folder had goes to
    /// the side like when a branch leaves; the Hub keeps it as an undo point. Answered with
    /// `Snapshotted` once the Hub has the new snapshot. `NOT_FOUND`: there is no folder here.
    ResetBranch {
        project_id: ProjectId,
        branch: String,
        lease_epoch: i64,
        manifest: CasManifest,
    },
    /// Known agent config files in this node's home directory (no contents).
    ScanAgentConfig,
    /// Contents of some of them, for storing in the Hub's encrypted profiles.
    ReadAgentConfig {
        harness: HarnessKind,
        paths: Vec<String>,
    },
    /// What the agent has on this node, as hashes keyed with `nonce`
    /// ([`crate::agent_setup`]).
    InspectAgentSetup {
        harness: HarnessKind,
        nonce: [u8; 32],
    },
    /// One of those entries, readable, with its secrets masked on the node.
    ReadAgentEntry {
        harness: HarnessKind,
        kind: AgentEntryKind,
        name: String,
    },
    /// Change how a live agent works, from its next turn on. Ignored if it is not `harness`.
    ConfigureBlock {
        block_id: BlockId,
        harness: HarnessKind,
        permission_mode: PermissionMode,
        model: Option<String>,
        effort: Option<Effort>,
        use_browser: bool,
        desktop_mode: crate::desktop::DesktopMode,
    },
    /// The chat leaves this node or branch, or goes back to an earlier message: end its agent
    /// without reporting an outcome and sync the branch. Answered when both are done.
    StopBlock {
        block_id: BlockId,
        project_id: ProjectId,
        branch: String,
    },
    /// What the folders of these branches take up. Answered within about `within_ms`, with the
    /// ones measured by then; the rest is ready the next time.
    MeasureFolders {
        project_id: ProjectId,
        branches: Vec<String>,
        within_ms: u64,
    },
    DeleteFolder(DeleteFolder),
    /// The artifacts of a project changed: the whole new state, to a node that follows it
    /// ([`DaemonRequest::FollowArtifacts`]). Answered with `Ack`.
    ArtifactsUpdated {
        project_id: ProjectId,
        version: i64,
        files: ArtifactFiles,
    },
    /// Credentials of a chat on this node changed: `give` puts them into its folder (new, or
    /// changed), `take` removes them. `answered`: the user answered the request with that id.
    /// Answered with `Ack`; a chat the node doesn't have is ignored.
    Credentials {
        block_id: BlockId,
        give: Vec<Delivered>,
        take: Vec<CredentialId>,
        answered: Option<(GrantId, bool)>,
    },
    /// *Use my login*: read the login of preset `tool` here. `path`: the file the user named, for
    /// presets that read one. With `masked` the values are masked on the node, for showing.
    ReadLogin {
        tool: String,
        path: Option<String>,
        masked: bool,
    },
    /// Run a credential's check with it, in a folder of its own. Answered with
    /// [`DaemonResponse::Checked`]; the output is masked.
    CheckCredential {
        check: String,
        credential: Delivered,
    },
    /// Read the node's effective configuration and `node.toml` ([`DaemonResponse::NodeConfig`]).
    GetNodeConfig,
    /// Update the node's `node.toml` from the Hub UI ([`DaemonResponse::NodeConfig`]).
    UpdateNodeConfig {
        req: Json<crate::api::UpdateNodeConfigRequest>,
    },
    /// Query subscription quota / rate limits / local usage for one coding agent harness on this node
    /// ([`DaemonResponse::HarnessUsage`]). Never returns raw tokens or credentials.
    GetHarnessUsage {
        harness: HarnessKind,
    },
}

/// Remove the folder of a branch, if there is one, and everything the node remembers about it.
/// Answered with [`DaemonResponse::FolderDeleted`] or [`DaemonResponse::FolderKept`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeleteFolder {
    pub project: Project,
    pub branch: String,
    /// The branch was deleted: remove it from the node's repository too.
    pub branch_too: bool,
    /// Make sure first that the Hub has all work in it. What the Hub doesn't take for this branch
    /// (it was deleted, or another node has it now) goes into a branch of its own.
    pub save: bool,
    /// Although there are files that Git ignores and that can't be made again.
    pub force: bool,
    /// Chats to forget.
    pub chats: Vec<BlockId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum DaemonResponse {
    Ack,
    /// A run, as the node has it now.
    App(crate::apps::AppRun),
    /// A terminal, as the node has it now.
    Terminal(crate::terminals::Terminal),
    /// A chat's screen, as the node has it now.
    Desktop(crate::desktop::DesktopState),
    BgOutput {
        output: String,
    },
    Snapshotted {
        seq: i64,
    },
    Provisioned {
        instance: String,
    },
    InstanceStatus {
        status: NodeStatus,
    },
    /// `commit`: branch tip after the commit (`""` on an unborn branch).
    Committed {
        commit: String,
    },
    /// `agent`: who wrote it; `None` = made from the changed files.
    CommitMessage(crate::api::CommitSuggestion),
    /// Result of [`HubRequest::RunScipIndex`]: empty `data` with `note` when no indexer ran.
    ScipIndex {
        tool_name: Option<String>,
        data: Vec<u8>,
        note: Option<String>,
    },
    /// A chat's title ([`HubRequest::SuggestChatTitle`]); `None`: the agent gave none.
    ChatTitle(Option<String>),
    /// `stale`: files that are not what the edits started from; then nothing was changed.
    Edited {
        stale: Vec<String>,
    },
    AgentConfig(Vec<AgentConfigItem>),
    AgentConfigFiles(SecretFiles),
    AgentSetup(AgentSetupScan),
    AgentEntry(AgentEntryContent),
    Folders(Vec<FolderInfo>),
    FolderDeleted {
        freed_bytes: u64,
        /// What the user should know, e.g. files that could not be removed.
        note: Option<String>,
    },
    /// Nothing was deleted, because this would be lost.
    FolderKept {
        why: String,
    },
    Login(LoginRead),
    Checked {
        ok: bool,
        output: String,
    },
    NodeConfig(Box<Json<crate::api::NodeConfigView>>),
    HarnessUsage(crate::usage::HarnessUsage),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentSetupScan {
    /// The agent's CLI is on `$PATH`.
    pub installed: bool,
    /// The node has a login of its own: a file, a variable or a keyring entry.
    pub signed_in: bool,
    pub entries: Vec<AgentSetupEntry>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentSetupEntry {
    pub kind: AgentEntryKind,
    pub name: String,
    /// `agent_setup::content_hash` / `mcp_hash`.
    pub hash: String,
}

/// `(path, contents)` of config files that may hold credentials; `Debug` hides them.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct SecretFiles(pub Vec<(String, String)>);

impl std::fmt::Debug for SecretFiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SecretFiles({} files, redacted)", self.0.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{HarnessProfileSecret, SessionEventType, SessionPayload};

    fn rt<T: Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug>(v: &T) {
        let bytes = postcard::to_stdvec(v).unwrap();
        let back: T = postcard::from_bytes(&bytes).unwrap();
        assert_eq!(&back, v);
    }

    #[test]
    fn postcard_roundtrips() {
        rt(&StreamHeader::Git {
            project_id: ProjectId::new(),
            service: GitService::UploadPack,
            advertise_refs: true,
        });
        let ev = SessionEvent {
            id: Default::default(),
            block_id: BlockId::new(),
            seq: 1,
            event_type: SessionEventType::ToolCall,
            payload: SessionPayload::ToolCall {
                tool_call_id: "t1".into(),
                title: "Edit".into(),
                status: "completed".into(),
                raw: serde_json::json!({"a": [1, 2]}),
            },
            turn: Some(SessionEventId::new()),
            created_at: 1,
        };
        rt(&DaemonToHub::Notify(DaemonEvent::SessionEvent(Json(ev))));
        rt(&HubToDaemon::Response {
            req_id: 7,
            result: Ok(HubResponse::ChatSetup(Json(ChatSetup {
                profile: Some(HarnessProfileSecret {
                    mcp_servers: serde_json::json!({"mcpServers": {}}),
                    ..Default::default()
                }),
                ..Default::default()
            }))),
        });
        rt(&HubToDaemon::Response {
            req_id: 8,
            result: Err(RpcError {
                code: rpc_error_codes::STALE_EPOCH.into(),
                message: "x".into(),
            }),
        });
        rt(&HubToDaemon::Request {
            req_id: 9,
            body: HubRequest::GetHarnessUsage {
                harness: HarnessKind::ClaudeCode,
            },
        });
        rt(&DaemonToHub::Response {
            req_id: 9,
            result: Ok(DaemonResponse::HarnessUsage(
                crate::usage::HarnessUsage::not_installed(HarnessKind::ClaudeCode),
            )),
        });
    }
}
