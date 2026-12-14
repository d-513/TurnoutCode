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
//! tagged enums. Such model types ([`SessionEvent`], [`HarnessProfileSecret`]) are
//! carried inside [`Json<T>`], which encodes them as a JSON string.

use crate::{
    api::{AgentConfigItem, AgentEntryContent, AgentEntryKind, ProviderDiagnostic},
    cas::{BlobHash, CasManifest},
    config::RepoConfig,
    events::LiveChunk,
    ids::{BlockId, HarnessProfileId, NodeId, ProjectId},
    model::{
        Block, BlockStatus, BranchLease, Effort, HarnessKind, HarnessProfileSecret, IsolationTier,
        NodeCapabilities, NodeStatus, Project, ProviderKind, SessionEvent, Workspace,
    },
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
    /// Interactive PTY for a block's workspace (hub -> daemon). Raw duplex bytes; resizes are
    /// sent on the control channel ([`HubRequest::PtyResize`]). On open, the daemon first
    /// replays its 64KB ring buffer.
    Pty {
        block_id: BlockId,
        session: u32,
        cols: u16,
        rows: u16,
    },
    /// VNC (RFB) byte stream from the workspace's headless WayVNC (hub -> daemon).
    Vnc { block_id: BlockId },
    /// Raw TCP forward to `127.0.0.1:<port>` on the node (hub -> daemon).
    /// Used for `turnout forward` and HTTP web previews.
    Tcp {
        project_id: ProjectId,
        branch: String,
        port: u16,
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
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Welcome {
    pub node_id: NodeId,
    pub parent_node_id: Option<NodeId>,
    pub hub_version: String,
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
    },
    /// Daemon assigns `id` (UUIDv7) and `seq`; Hub dedupes by `id`.
    SessionEvent(Json<SessionEvent>),
    DiffStats {
        block_id: BlockId,
        files_changed: i64,
        lines_added: i64,
        lines_deleted: i64,
    },
    /// Never queued: without a connection it is dropped, the finished event isn't.
    Live(LiveChunk),
    WorkspaceReady(Workspace),
    /// Provider role: lifecycle of a child node it manages.
    ChildNodeStatus {
        child_node_id: NodeId,
        status: NodeStatus,
        provider_instance: Option<String>,
    },
}

#[allow(clippy::large_enum_variant)] // wire type; boxing buys nothing for postcard
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum DaemonRequest {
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
    MissingBlobs {
        hashes: Vec<BlobHash>,
    },
    /// Increment `active_count` for a local parallel block on the current holder.
    AcquireLease {
        project_id: ProjectId,
        branch: String,
        block_id: BlockId,
    },
    ReleaseLease {
        project_id: ProjectId,
        branch: String,
        block_id: BlockId,
        lease_epoch: i64,
    },
    FetchHarnessProfile {
        profile_id: HarnessProfileId,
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
    /// The profile bound to an agent (handoff to another one). `not_found` if there is none.
    FetchHarnessProfileOf {
        harness: HarnessKind,
    },
    /// The agent of a running chat goes on with another branch, on this node. With `new_from` the
    /// branch is created from there. Answered with [`HubResponse::Switched`]; from then on this
    /// node holds that branch for the chat.
    SwitchBranch {
        block_id: BlockId,
        branch: String,
        new_from: Option<String>,
    },
    /// The agent wants to go on on another node (by name). Answered once that is possible; the
    /// chat is moved right after.
    MoveToNode {
        block_id: BlockId,
        node: String,
    },
    /// Branches, nodes and who works where, as text for the agent.
    Overview {
        block_id: BlockId,
    },
}

#[allow(clippy::large_enum_variant)] // wire type; boxing buys nothing for postcard
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum HubResponse {
    Ack,
    CasCommitted {
        seq: i64,
    },
    CasSnapshot(Option<CasManifest>),
    MissingBlobs(Vec<BlobHash>),
    Lease(BranchLease),
    HarnessProfile(Json<HarnessProfileSecret>),
    Reconciled(ReconcileOutcome),
    /// Everything needed to set up the branch's workspace. The prompt in it is to be ignored.
    Switched(StartBlockSpec),
    Overview(String),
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
        merge_block_id: BlockId,
    },
}

/// Everything a runner needs to start/resume a block.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StartBlockSpec {
    pub block: Block,
    pub project: Project,
    pub lease_epoch: i64,
    /// Workspace port slot (see [`crate::ports`]).
    pub slot_id: u16,
    pub repo_config: RepoConfig,
    /// Hydrate this snapshot before starting (moving compute between nodes).
    pub restore_snapshot: Option<CasManifest>,
    pub prompt: Option<String>,
    /// Cross-harness handoff context to inject into the new ACP session.
    pub handoff_context: Option<String>,
    pub harness_profile_id: Option<HarnessProfileId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProviderOp {
    Start,
    Stop,
    Destroy,
    Status,
}

#[allow(clippy::large_enum_variant)] // wire type; boxing buys nothing for postcard
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum HubRequest {
    StartBlock(StartBlockSpec),
    Prompt {
        block_id: BlockId,
        text: String,
    },
    /// Answer a pending ACP `session/request_permission`.
    ResolvePermission {
        block_id: BlockId,
        request_id: String,
        choice: String,
    },
    CancelBlock {
        block_id: BlockId,
    },
    SwitchHarness {
        block_id: BlockId,
        to: HarnessKind,
        context: String,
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
        block_id: BlockId,
        session: u32,
        cols: u16,
        rows: u16,
    },
    /// Provider role: create a child VM/container whose guest `turnoutd` joins with
    /// `join_token` and nests under this node.
    Provision {
        child_node_id: NodeId,
        provider: ProviderKind,
        name: String,
        template: Option<String>,
        join_token: String,
        hub_endpoint_id: String,
    },
    ProviderOp {
        child_node_id: NodeId,
        provider_instance: String,
        op: ProviderOp,
    },
    /// Commit everything in the branch's (idle) worktree and push it to the Hub. No-op for a
    /// clean worktree. Sent before merging.
    CommitBranch {
        project_id: ProjectId,
        branch: String,
        message: String,
    },
    /// Which compute providers work on this node, and why the others don't.
    ProviderDiagnostics,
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
    /// Change how a live agent works, from its next turn on.
    ConfigureBlock {
        block_id: BlockId,
        effort: Option<Effort>,
    },
    /// The chat leaves this node or branch: end its agent without reporting an outcome and sync
    /// the branch. Answered when both are done.
    StopBlock {
        block_id: BlockId,
        project_id: ProjectId,
        branch: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum DaemonResponse {
    Ack,
    Snapshotted {
        seq: i64,
    },
    Provisioned {
        provider_instance: String,
    },
    ProviderStatus {
        status: NodeStatus,
    },
    /// `commit`: branch tip after the commit (`""` on an unborn branch).
    Committed {
        commit: String,
    },
    ProviderDiagnostics(Vec<ProviderDiagnostic>),
    AgentConfig(Vec<AgentConfigItem>),
    AgentConfigFiles(SecretFiles),
    AgentSetup(AgentSetupScan),
    AgentEntry(AgentEntryContent),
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
    use crate::model::{SessionEventType, SessionPayload};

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
            created_at: 1,
        };
        rt(&DaemonToHub::Notify(DaemonEvent::SessionEvent(Json(ev))));
        rt(&HubToDaemon::Response {
            req_id: 7,
            result: Ok(HubResponse::HarnessProfile(Json(HarnessProfileSecret {
                mcp_servers: serde_json::json!({"mcpServers": {}}),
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
    }
}
