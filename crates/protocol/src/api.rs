//! Hub HTTP/JSON API contract (axum <-> web UI / desktop / `turnout` CLI).
//!
//! * Base path: [`API_PREFIX`] (`/api/v1`). JSON bodies, `snake_case` fields.
//! * Auth: `Authorization: Bearer <token>` where token is either a session token from
//!   `POST /api/v1/auth/login` or the static `TURNOUT_API_TOKEN` (dev/CLI).
//!   Only `GET /health` and `POST /auth/login` are unauthenticated.
//! * WebSocket: `GET /api/v1/ws?token=<token>` streams [`crate::events::ServerEvent`] JSON frames.
//! * Errors: non-2xx responses carry [`ApiError`].
//!
//! Route table (method, path constant, request -> response):
//!
//! | Method | Path                                   | Request              | Response                |
//! |--------|----------------------------------------|----------------------|-------------------------|
//! | GET    | `/health`                              | –                    | `HealthResponse`        |
//! | POST   | `/auth/login`                          | `LoginRequest`       | `LoginResponse`         |
//! | GET    | `/projects`                            | –                    | `Vec<Project>`          |
//! | POST   | `/projects`                            | `CreateProjectRequest` | `Project`             |
//! | GET    | `/projects/{project_id}`               | –                    | `Project`               |
//! | DELETE | `/projects/{project_id}`               | –                    | `Project` (deleted; 409 while a chat is running) |
//! | POST   | `/projects/{project_id}/sync`          | –                    | `ProjectSyncResponse` (GitHub PR sync + `git fetch origin` now) |
//! | PATCH  | `/projects/{project_id}`               | `UpdateProjectRequest` | `Project` (rename)    |
//! | GET    | `/projects/{project_id}/branches/compare` | `?head&base`      | `BranchCompare` (merge preview) |
//! | POST   | `/projects/{project_id}/branches/merge` | `MergeBranchesRequest` | `MergeBranchesResponse` |
//! | GET    | `/projects/{project_id}/code/files`   | `?branch&version\|commit` | `CodeTree` (every file + uncommitted work) |
//! | GET    | `/projects/{project_id}/code/file`    | `… &path`            | `CodeFile`            |
//! | GET    | `/projects/{project_id}/code/commits` | `?branch&version&skip&limit` | `Vec<CommitInfo>` (newest first) |
//! | GET    | `/projects/{project_id}/code/diff`    | `?branch` (uncommitted) or `?commit` | `CodeDiff` |
//! | POST   | `/projects/{project_id}/code/refresh` | `RefreshCodeRequest` | `CodeTree` (asks the node to sync first) |
//! | POST   | `/projects/{project_id}/branches/push` | `PushBranchRequest`  | `PushBranchResponse` (to `origin`) |
//! | GET    | `/projects/{project_id}/graph`         | –                    | `BranchGraph`           |
//! | GET    | `/projects/{project_id}/blocks`        | `?cursor&limit`      | `Page<Block>`           |
//! | POST   | `/projects/{project_id}/blocks`        | `CreateBlockRequest` | `Block`                 |
//! | GET    | `/projects/{project_id}/prs`           | –                    | `Vec<GithubPr>`         |
//! | POST   | `/projects/{project_id}/prs/action`    | `PrActionRequest`    | `Block`                 |
//! | POST   | `/projects/{project_id}/leases/force-unlock` | `ForceUnlockRequest` | `BranchLease`    |
//! | GET    | `/blocks/{block_id}`                   | –                    | `BlockDetail`           |
//! | PATCH  | `/blocks/{block_id}`                   | `UpdateBlockRequest` | `Block`                 |
//! | POST   | `/blocks/{block_id}/actions`           | `BlockActionRequest` | `Block`                 |
//! | POST   | `/blocks/{block_id}/prompt`            | `PromptRequest`      | `SessionEvent`          |
//! | GET    | `/blocks/{block_id}/events`            | `?after_seq`         | `Vec<SessionEvent>`     |
//! | GET    | `/nodes`                               | –                    | `Vec<Node>`             |
//! | POST   | `/nodes/join-tokens`                   | `CreateJoinTokenRequest` | `JoinTokenResponse` |
//! | POST   | `/nodes/{node_id}/provision`           | `ProvisionRequest`   | `Node` (child, provisioning) |
//! | POST   | `/nodes/{node_id}/destroy`             | –                    | `Node`                  |
//! | POST   | `/nodes/{node_id}/drain`               | –                    | `Node` (status `draining`: no new placements) |
//! | GET    | `/nodes/{node_id}/providers`           | –                    | `Vec<ProviderDiagnostic>` (why VMs are (un)available) |
//! | GET    | `/nodes/{node_id}/agent-config`        | –                    | `Vec<AgentConfigItem>` (known config files on that node) |
//! | POST   | `/nodes/{node_id}/agent-config/import` | `ImportAgentConfigRequest` | `AgentAccess`     |
//! | GET    | `/agent-access`                        | –                    | `Vec<AgentAccess>` (names only, never values) |
//! | PATCH  | `/agent-access/{harness}`              | `UpdateAgentAccessRequest` | `AgentAccess`     |
//! | GET    | `/agent-access/{harness}/sync`         | –                    | `AgentSyncReport`       |
//! | GET    | `/agent-access/{harness}/entry`        | `?kind=&name=&node_id=` | `AgentEntryContent` (secrets masked) |
//! | POST   | `/projects/{project_id}/branches`      | `CreateBranchRequest` | `BranchLane`           |
//! | POST   | `/projects/{project_id}/branches/pull` | `PullBranchRequest`  | `MergeBranchesResponse` |
//! | GET    | `/harness-profiles`                    | –                    | `Vec<HarnessProfileMeta>` |
//! | POST   | `/harness-profiles`                    | `UpsertHarnessProfileRequest` | `HarnessProfileMeta` |
//! | DELETE | `/harness-profiles/{profile_id}`       | –                    | `HarnessProfileMeta` (deleted; bindings cascade) |
//! | GET    | `/settings`                            | –                    | `HubSettings`           |
//! | PATCH  | `/settings`                            | `UpdateHubSettingsRequest` | `HubSettings`     |
//! | GET    | `/ws`                                  | `?token`             | WS of `ServerEvent`     |
//!
//! Terminal / VNC / TCP streams are WebSockets under `/api/v1/blocks/{block_id}/pty`,
//! `/api/v1/blocks/{block_id}/vnc` and `/api/v1/blocks/{block_id}/tcp/{port}` (binary
//! frames, raw bytes; auth via `?token=`). Web previews are served by host
//! `<branch>.<project>.turnout.local` (Hub reverse proxy, outside `/api/v1`).

use crate::{
    events::LiveItem,
    ids::{BlockId, NodeId, ProjectId},
    model::{
        Block, BlockDependency, BlockKind, BranchLease, Effort, GithubPr, HarnessKind,
        HarnessProfileSecret, Node, PermissionMode, ProviderKind, SessionEvent, Workspace,
    },
};
use serde::{Deserialize, Serialize};

pub const API_PREFIX: &str = "/api/v1";

/// Route path templates (axum 0.8 `{param}` syntax), relative to [`API_PREFIX`].
pub mod routes {
    pub const HEALTH: &str = "/health";
    pub const LOGIN: &str = "/auth/login";
    pub const PROJECTS: &str = "/projects";
    pub const PROJECT: &str = "/projects/{project_id}";
    pub const PROJECT_GRAPH: &str = "/projects/{project_id}/graph";
    pub const PROJECT_BLOCKS: &str = "/projects/{project_id}/blocks";
    pub const PROJECT_PRS: &str = "/projects/{project_id}/prs";
    pub const PROJECT_PR_ACTION: &str = "/projects/{project_id}/prs/action";
    pub const PROJECT_FORCE_UNLOCK: &str = "/projects/{project_id}/leases/force-unlock";
    pub const BLOCK: &str = "/blocks/{block_id}";
    pub const BLOCK_ACTIONS: &str = "/blocks/{block_id}/actions";
    pub const BLOCK_PROMPT: &str = "/blocks/{block_id}/prompt";
    pub const BLOCK_EVENTS: &str = "/blocks/{block_id}/events";
    pub const BLOCK_PTY: &str = "/blocks/{block_id}/pty";
    pub const BLOCK_VNC: &str = "/blocks/{block_id}/vnc";
    /// Raw TCP forward WebSocket to a port inside the block's workspace.
    pub const BLOCK_TCP: &str = "/blocks/{block_id}/tcp/{port}";
    /// `POST`: run a GitHub sync + `git fetch origin` for one project now.
    pub const PROJECT_SYNC: &str = "/projects/{project_id}/sync";
    /// `POST`: stop placing new blocks on a node (running blocks finish).
    pub const NODE_DRAIN: &str = "/nodes/{node_id}/drain";
    pub const NODES: &str = "/nodes";
    pub const NODE_JOIN_TOKENS: &str = "/nodes/join-tokens";
    pub const NODE_PROVISION: &str = "/nodes/{node_id}/provision";
    pub const NODE_DESTROY: &str = "/nodes/{node_id}/destroy";
    pub const HARNESS_PROFILES: &str = "/harness-profiles";
    /// `DELETE`: remove one harness profile (its harness bindings cascade).
    pub const HARNESS_PROFILE: &str = "/harness-profiles/{profile_id}";
    /// `GET` / `PATCH`: global Hub settings ([`super::HubSettings`]).
    pub const SETTINGS: &str = "/settings";
    /// `GET ?head=&base=`: preview of merging `head` into `base`.
    pub const PROJECT_COMPARE: &str = "/projects/{project_id}/branches/compare";
    pub const PROJECT_MERGE: &str = "/projects/{project_id}/branches/merge";
    /// `POST`: create a branch without starting a chat.
    pub const PROJECT_BRANCHES: &str = "/projects/{project_id}/branches";
    /// `POST`: bring `origin/<branch>` into the branch.
    pub const PROJECT_PULL: &str = "/projects/{project_id}/branches/pull";
    pub const AGENT_ACCESS_SYNC: &str = "/agent-access/{harness}/sync";
    pub const AGENT_ACCESS_ENTRY: &str = "/agent-access/{harness}/entry";
    /// `POST`: push one branch to `origin`.
    pub const PROJECT_CODE_FILES: &str = "/projects/{project_id}/code/files";
    pub const PROJECT_CODE_FILE: &str = "/projects/{project_id}/code/file";
    pub const PROJECT_CODE_COMMITS: &str = "/projects/{project_id}/code/commits";
    pub const PROJECT_CODE_DIFF: &str = "/projects/{project_id}/code/diff";
    pub const PROJECT_CODE_REFRESH: &str = "/projects/{project_id}/code/refresh";
    pub const PROJECT_PUSH: &str = "/projects/{project_id}/branches/push";
    /// `GET`: every compute provider and why it can('t) be used on this node.
    pub const NODE_PROVIDERS: &str = "/nodes/{node_id}/providers";
    /// `GET`: known agent config files found on a node (paths and sizes only).
    pub const NODE_AGENT_CONFIG: &str = "/nodes/{node_id}/agent-config";
    pub const NODE_AGENT_CONFIG_IMPORT: &str = "/nodes/{node_id}/agent-config/import";
    /// What each agent gets injected (keys, files, MCP servers), by name.
    pub const AGENT_ACCESS: &str = "/agent-access";
    /// `PATCH`: add/remove single entries of one agent's access.
    pub const AGENT_ACCESS_HARNESS: &str = "/agent-access/{harness}";
    pub const WS: &str = "/ws";
}

/// Machine-readable error codes in [`ApiError::code`].
pub mod error_codes {
    pub const UNAUTHORIZED: &str = "unauthorized";
    pub const NOT_FOUND: &str = "not_found";
    pub const BAD_REQUEST: &str = "bad_request";
    pub const CONFLICT: &str = "conflict";
    pub const NODE_OFFLINE: &str = "node_offline";
    pub const INTERNAL: &str = "internal";
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct ApiError {
    pub code: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct HealthResponse {
    pub ok: bool,
    pub version: String,
    /// Hub iroh `EndpointId` daemons should dial.
    pub endpoint_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct LoginResponse {
    pub token: String,
    #[specta(type = specta_typescript::Number)]
    pub expires_at: i64,
}

/// Cursor pagination. `next_cursor` is opaque; `None` = end.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct CreateProjectRequest {
    pub name: String,
    /// GitHub/Git origin to mirror into the Hub bare repo. `None` = empty local repo.
    pub origin_url: Option<String>,
    pub default_branch: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct CreateBlockRequest {
    pub title: String,
    pub kind: BlockKind,
    pub branch: String,
    /// Branch to fork `branch` from if it does not exist yet (default: project default branch).
    pub parent_branch: Option<String>,
    pub harness: HarnessKind,
    /// Default derived from the target node's isolation tier.
    pub permission_mode: Option<PermissionMode>,
    /// `None` = the agent's default.
    pub effort: Option<Effort>,
    /// `None` = let the scheduler pick.
    pub target_node_id: Option<NodeId>,
    pub plan_mode: bool,
    /// Initial user prompt (becomes `session_events` seq 1).
    pub prompt: Option<String>,
    /// DAG parents (`block_dependencies`).
    pub depends_on: Vec<DependsOn>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct DependsOn {
    pub block_id: BlockId,
    pub require_approval: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct UpdateBlockRequest {
    pub title: Option<String>,
    pub harness: Option<HarnessKind>,
    pub permission_mode: Option<PermissionMode>,
    pub target_node_id: Option<NodeId>,
    /// Outer `None` (absent) = unchanged, `null` = back to the agent's default. Also while the
    /// agent works: it applies from its next turn.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[specta(optional, type = Option<Effort>)]
    pub effort: Option<Option<Effort>>,
}

/// Tells `"field": null` (`Some(None)`) from a missing field (`None`, by `default`).
fn present<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

/// Where a chat goes on. Both parts are optional, but one has to change something.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct MoveChat {
    /// `None` = stay on the branch.
    pub branch: Option<String>,
    /// Create `branch`, starting here.
    pub new_from: Option<String>,
    /// With `new_from` = the chat's branch: the new branch starts with a copy of the uncommitted
    /// changes. They also stay where they are.
    pub with_changes: bool,
    /// `None` = where `branch` already is, else the chat's node.
    pub node_id: Option<NodeId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum BlockAction {
    /// Move `planned` -> scheduling (DAG + lease).
    Run,
    Cancel,
    /// Resolve a `needs_approval` gate / pending ACP permission request.
    Approve {
        request_id: Option<String>,
        choice: Option<String>,
    },
    Reject {
        request_id: Option<String>,
    },
    /// Plan Mode: execute the checklist in this block.
    RunHere,
    /// Plan Mode: create linked `planned`/`blocked` blocks from the checklist.
    ExplodeToGraph,
    /// Switch harness mid-block (cross-harness ACP handoff).
    Handoff {
        to: HarnessKind,
    },
    /// Force a Git + CAS snapshot on the running node.
    Snapshot,
    /// Create an Agent-Managed Rebase block onto `origin/<default>`.
    Rebase,
    /// Go on with the chat on another branch and/or node. A working agent is stopped and
    /// continues there.
    Move(MoveChat),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct BlockActionRequest {
    #[serde(flatten)]
    pub action: BlockAction,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct PromptRequest {
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct BlockDetail {
    pub block: Block,
    pub dependencies: Vec<BlockDependency>,
    pub lease: Option<BranchLease>,
    pub workspace: Option<Workspace>,
    pub pr: Option<GithubPr>,
    /// What the agent is in the middle of, oldest first.
    pub live: Vec<LiveItem>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct CreateJoinTokenRequest {
    pub name: String,
    /// Set when minting for a provider-spawned child (then tier = sandboxed).
    pub parent_node_id: Option<NodeId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct JoinTokenResponse {
    pub node_id: NodeId,
    /// One-time secret; pass to `turnoutd --join-token`.
    pub token: String,
    pub hub_endpoint_id: String,
    #[specta(type = specta_typescript::Number)]
    pub expires_at: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct ProvisionRequest {
    pub provider: ProviderKind,
    pub name: String,
    /// Provider-specific template / image (Incus image, Proxmox template VMID, rootfs path).
    pub template: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct ForceUnlockRequest {
    pub branch: String,
    /// Node to grant the new epoch to (`None` = next in `lease_queue`).
    pub grant_to: Option<NodeId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum PrAction {
    /// Push branch to `origin` and open a PR drafted from the block summary/diff.
    PushAndOpen { block_id: BlockId, draft: bool },
    /// New block pre-loaded with unresolved inline review comments.
    AddressReviews {
        #[specta(type = specta_typescript::Number)]
        pr_number: i64,
    },
    /// New block pre-loaded with failing GitHub Actions logs.
    FixCi {
        #[specta(type = specta_typescript::Number)]
        pr_number: i64,
    },
    /// Pull a teammate's PR into a workspace on `target_node_id`.
    Checkout {
        #[specta(type = specta_typescript::Number)]
        pr_number: i64,
        target_node_id: Option<NodeId>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct PrActionRequest {
    pub action: PrAction,
}

/// Everything the Branch Graph DAG view needs in one call.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct BranchGraph {
    pub project_id: ProjectId,
    pub lanes: Vec<BranchLane>,
    pub dependencies: Vec<BlockDependency>,
    /// Every branch in the project's repository, including ones without a lane.
    #[serde(default)]
    pub branches: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct BranchLane {
    pub branch: String,
    pub parent_branch: Option<String>,
    pub blocks: Vec<Block>,
    pub lease: Option<BranchLease>,
    pub pr: Option<GithubPr>,
    /// Commits behind `origin/<branch>` (drives the "behind origin" badge).
    #[specta(type = specta_typescript::Number)]
    pub behind_origin: i64,
    #[specta(type = specta_typescript::Number)]
    pub ahead_origin: i64,
    /// Set once the branch was merged and has no new commits since.
    #[serde(default)]
    pub merged_into: Option<BranchMerge>,
    /// `origin/<branch>` exists (if not, pushing publishes the branch).
    #[serde(default)]
    pub on_origin: bool,
    /// The Hub has the branch itself. `false` (with `on_origin`): only `origin` has it; the
    /// Hub's copy is created when something starts on it.
    #[serde(default)]
    pub on_hub: bool,
    /// Latest commit (of the Hub's copy, else origin's).
    #[serde(default)]
    pub tip: Option<CommitInfo>,
    /// Work on a node that is not committed yet. `None` = clean or never checked out.
    #[serde(default)]
    pub dirty: Option<UncommittedInfo>,
    /// When the branch was created in Turnout (`None`: it came from origin).
    #[serde(default)]
    #[specta(type = Option<specta_typescript::Number>)]
    pub created_at: Option<i64>,
    /// Newest of: tip commit, chat activity, synced uncommitted work, creation.
    #[serde(default)]
    #[specta(type = specta_typescript::Number)]
    pub last_activity_at: i64,
}

/// `POST /projects/{project_id}/branches`: a branch without a chat.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct CreateBranchRequest {
    pub name: String,
    /// Branch to start from (the Hub's copy, else origin's); also its parent.
    pub from: String,
}

/// `POST /projects/{project_id}/branches/pull`: bring `origin/<branch>` into the branch.
/// Fast-forwards, or merges if both moved; conflicts are handled like a branch merge.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct PullBranchRequest {
    pub branch: String,
    #[serde(default)]
    pub resolve_with_agent: bool,
    #[serde(default)]
    pub harness: Option<HarnessKind>,
    #[serde(default)]
    pub auto_finish: bool,
}

/// A merge performed by the Hub (`POST …/branches/merge`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct BranchMerge {
    pub head: String,
    pub base: String,
    /// Commit `base` points at after the merge.
    pub commit: String,
    #[specta(type = specta_typescript::Number)]
    pub merged_at: i64,
}

/// `PATCH /projects/{project_id}`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct UpdateProjectRequest {
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum MergeStatus {
    /// `head` has no commits that `base` lacks.
    UpToDate,
    /// `base` can simply move forward to `head`.
    FastForward,
    /// Needs a merge commit; no conflicts.
    Clean,
    Conflicts,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct FileChange {
    pub path: String,
    /// `None` for binary files.
    #[specta(type = Option<specta_typescript::Number>)]
    pub added: Option<i64>,
    #[specta(type = Option<specta_typescript::Number>)]
    pub deleted: Option<i64>,
}

/// Work in a branch's worktree that is not committed yet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct UncommittedWork {
    pub branch: String,
    pub files: Vec<String>,
    pub node_id: Option<NodeId>,
    pub node_name: Option<String>,
    pub node_online: bool,
}

/// `GET /projects/{project_id}/branches/compare?head=&base=`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct BranchCompare {
    pub head: String,
    pub base: String,
    pub status: MergeStatus,
    /// Commits on `head` that `base` lacks, newest first (subjects).
    pub commits: Vec<String>,
    /// Commits on `base` that `head` lacks.
    #[specta(type = specta_typescript::Number)]
    pub behind: i64,
    pub files: Vec<FileChange>,
    pub conflicts: Vec<String>,
    /// Committed automatically before merging.
    pub uncommitted: Vec<UncommittedWork>,
    /// Why merging is impossible right now (running chat, node offline), if it is.
    pub blocked: Option<String>,
}

/// `POST /projects/{project_id}/branches/merge`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct MergeBranchesRequest {
    pub head: String,
    pub base: String,
    /// Merge commit message (default `Merge <head> into <base>`).
    #[serde(default)]
    pub message: Option<String>,
    /// On conflicts: start a chat on `head` that resolves them. Approving it merges.
    #[serde(default)]
    pub resolve_with_agent: bool,
    /// Agent for that chat (default: the one last used on `head`).
    #[serde(default)]
    pub harness: Option<HarnessKind>,
    /// Finish the merge by itself once the agent resolved everything, without approval.
    #[serde(default)]
    pub auto_finish: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum MergeOutcome {
    Merged,
    UpToDate,
    Conflicts,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct MergeBranchesResponse {
    pub outcome: MergeOutcome,
    /// New tip of `base` (`merged`).
    pub commit: Option<String>,
    pub conflicts: Vec<String>,
    /// The chat resolving the conflicts (`conflicts` + `resolve_with_agent`).
    pub chat: Option<Block>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct PushBranchRequest {
    pub branch: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct PushBranchResponse {
    pub branch: String,
    pub commit: String,
}

/// `GET /nodes/{node_id}/providers`: one entry per provider kind. Also an RPC payload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct ProviderDiagnostic {
    pub kind: ProviderKind,
    pub available: bool,
    /// Can create virtual machines (own kernel), not just containers.
    pub vms: bool,
    /// Where it was found, or why it can't be used.
    pub detail: String,
    /// What to do about it.
    pub hint: Option<String>,
}

/// What one agent gets in every chat. Values are never returned, only names.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct AgentAccess {
    pub harness: HarnessKind,
    /// Profile the entries live in (`None`: nothing configured yet).
    pub profile_name: Option<String>,
    /// Other agents using the same profile; editing affects them too.
    pub shared_with: Vec<HarnessKind>,
    /// Environment variables (API keys, tokens). Injected on every node.
    pub env: Vec<String>,
    /// Config files, relative to the home directory. Written on sandboxed nodes only.
    pub files: Vec<String>,
    pub mcp_servers: Vec<String>,
    pub instructions: Option<String>,
    #[specta(type = Option<specta_typescript::Number>)]
    pub updated_at: Option<i64>,
}

/// `PATCH /agent-access/{harness}`: `null` removes an entry, a value sets it, absent = keep.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct UpdateAgentAccessRequest {
    #[serde(default)]
    pub env: std::collections::BTreeMap<String, Option<String>>,
    #[serde(default)]
    pub files: std::collections::BTreeMap<String, Option<String>>,
    /// Server name -> its JSON definition.
    #[serde(default)]
    #[specta(type = std::collections::BTreeMap<String, specta_typescript::Unknown>)]
    pub mcp_servers: std::collections::BTreeMap<String, serde_json::Value>,
    /// `""` clears the instructions.
    #[serde(default)]
    pub instructions: Option<String>,
}

/// Where an entry of an agent's setup lives on one node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum AgentSyncState {
    /// The node has what Turnout has.
    InSync,
    /// Both have it, with different contents.
    Differs,
    /// Turnout has it, the node doesn't (yet): chats there don't get it.
    OnlyTurnout,
    /// The node has it, Turnout doesn't: chats elsewhere don't get it.
    OnlyNode,
    /// Handed to the agent when a chat starts; nothing to compare on the node.
    PerChat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum AgentEntryKind {
    Login,
    Variable,
    File,
    McpServer,
    Instructions,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct AgentSyncEntry {
    pub kind: AgentEntryKind,
    /// Variable name, path relative to the home directory, MCP server name.
    pub name: String,
    pub state: AgentSyncState,
}

/// One agent on one node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct AgentNodeSync {
    pub node_id: NodeId,
    pub node_name: String,
    pub sandbox: bool,
    /// `false`: `entries` is empty, nothing could be checked.
    pub reachable: bool,
    /// The agent's CLI is available there.
    pub installed: bool,
    /// A login for the agent exists (from Turnout or on the node itself).
    pub signed_in: bool,
    pub entries: Vec<AgentSyncEntry>,
}

/// `GET /agent-access/{harness}/sync`: what each runner has compared to Turnout.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct AgentSyncReport {
    pub harness: HarnessKind,
    pub nodes: Vec<AgentNodeSync>,
}

/// `GET /agent-access/{harness}/entry?kind=&name=[&node_id=]`: one entry, readable. From
/// Turnout, or from a node. Secret values (logins, tokens, keys, env and header values) are
/// replaced by `•••`; `Login` and `Variable` entries have no content at all.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct AgentEntryContent {
    pub kind: AgentEntryKind,
    pub name: String,
    pub content: Option<String>,
    /// Something in `content` was masked.
    pub masked: bool,
}

/// A config file an agent uses, found on a node. Also an RPC payload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct AgentConfigItem {
    pub harness: HarnessKind,
    /// Relative to the home directory, e.g. `.claude/settings.json`.
    pub path: String,
    /// What it is, in a few words.
    pub label: String,
    #[specta(type = specta_typescript::Number)]
    pub size: u64,
    /// Contains login credentials.
    pub secret: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct ImportAgentConfigRequest {
    pub harness: HarnessKind,
    /// `AgentConfigItem::path`s to copy (node -> Hub, stored encrypted).
    pub paths: Vec<String>,
}

/// `POST /projects/{project_id}/sync` result.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct ProjectSyncResponse {
    /// `false` when no `GITHUB_TOKEN` / GitHub origin (only `git fetch origin` ran).
    pub github_synced: bool,
    /// PR rows that changed during this sync.
    pub updated_prs: Vec<GithubPr>,
    /// Branches whose `origin/<branch>` moved (`git fetch origin`).
    pub updated_branches: Vec<String>,
}

/// `POST /harness-profiles`: create or replace (by `name`) an encrypted harness profile and
/// optionally bind it as the default for some harnesses. Exported to TypeScript so the
/// Settings UI can create/replace profiles (write-only: secrets are never returned).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct UpsertHarnessProfileRequest {
    pub name: String,
    #[specta(type = HarnessProfileSecretInput)]
    pub secret: HarnessProfileSecret,
    #[serde(default)]
    pub bind_harnesses: Vec<HarnessKind>,
}

/// TypeScript shape of [`HarnessProfileSecret`] (the model type is serde-only because of
/// its `serde_json::Value` field). Only used for specta export; keep fields in sync.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct HarnessProfileSecretInput {
    /// Env vars to inject (API keys, OAuth tokens), e.g. `ANTHROPIC_API_KEY`.
    pub env: std::collections::BTreeMap<String, String>,
    /// Files to materialize relative to the tmpfs config dir (e.g. `.claude/.credentials.json`).
    pub files: std::collections::BTreeMap<String, String>,
    /// Structured MCP server JSON (`{"mcpServers": {...}}`).
    #[specta(type = specta_typescript::Unknown)]
    pub mcp_servers: serde_json::Value,
    pub global_instructions: Option<String>,
}

/// `GET /settings`: global Hub configuration + status. Mutable fields (`preview_domain`,
/// `github_poll_secs`, `default_branch`) are overridden via `PATCH /settings` (persisted in
/// the Hub DB, table `hub_settings`); the rest is read-only. Never contains secrets.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct HubSettings {
    pub hub_data_dir: String,
    /// Web preview host suffix: `<branch>.<project>.<preview_domain>`.
    pub preview_domain: String,
    /// GitHub/origin sync period (seconds, min 10).
    #[specta(type = specta_typescript::Number)]
    pub github_poll_secs: u64,
    /// Whether a `GITHUB_TOKEN` is configured (the token itself is never exposed).
    pub github_configured: bool,
    /// Default branch for new projects without an explicit / detectable one.
    pub default_branch: String,
    /// Hub iroh `EndpointId`.
    pub endpoint_id: String,
}

/// `PATCH /settings`: `None` fields are left unchanged.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct UpdateHubSettingsRequest {
    #[serde(default)]
    pub preview_domain: Option<String>,
    #[serde(default)]
    #[specta(type = Option<specta_typescript::Number>)]
    pub github_poll_secs: Option<u64>,
    #[serde(default)]
    pub default_branch: Option<String>,
}

/// Convenience: event list response alias.
pub type EventsResponse = Vec<SessionEvent>;
/// Convenience: nodes list response alias.
pub type NodesResponse = Vec<Node>;

// ---------------------------------------------------------------------------------------
// Code browser: files, commits and diffs of a branch
// ---------------------------------------------------------------------------------------

/// Which version of a branch to show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum CodeVersion {
    /// What the agents have: the Hub's branch tip plus the last synced uncommitted work.
    #[default]
    Local,
    /// What `origin` (e.g. GitHub) had at the last fetch or push.
    Origin,
}

/// Query of the `code/*` GET routes. `commit` (a full or abbreviated SHA) wins over
/// `branch` + `version` and shows exactly that commit.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CodeQuery {
    pub branch: Option<String>,
    pub version: CodeVersion,
    pub commit: Option<String>,
    pub path: Option<String>,
    pub skip: Option<u32>,
    pub limit: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum FileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    /// Gitignored but synced between nodes (`.env.local`, `include_ignored`). Never has contents.
    Env,
}

/// One file. Directories are implied by `/` in `path`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct CodeEntry {
    pub path: String,
    /// Bytes; `None` for submodules.
    #[specta(type = Option<specta_typescript::Number>)]
    pub size: Option<i64>,
    /// Uncommitted change compared to the commit. `None`: as committed. Deleted files are listed.
    pub change: Option<FileStatus>,
}

/// Uncommitted work included in a `local` version.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct UncommittedInfo {
    /// Changed files (without `env` ones).
    pub files: u32,
    /// Node it was synced from.
    pub node_name: Option<String>,
    pub node_online: bool,
    #[specta(type = specta_typescript::Number)]
    pub synced_at: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct CommitInfo {
    pub sha: String,
    /// First line of the message.
    pub subject: String,
    /// The rest of it (may be empty).
    pub body: String,
    pub author: String,
    /// Unix ms.
    #[specta(type = specta_typescript::Number)]
    pub committed_at: i64,
    pub parents: Vec<String>,
    /// Reachable from this branch on `origin` (always true for the `origin` version).
    pub on_origin: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct CodeTree {
    /// Commit the files are from. `None`: the branch has no such version (never pushed).
    pub commit: Option<CommitInfo>,
    /// Sorted by path.
    pub entries: Vec<CodeEntry>,
    /// `entries` was cut off.
    pub truncated: bool,
    /// Only for `local`, when there is any.
    pub uncommitted: Option<UncommittedInfo>,
    /// The branch exists on `origin`.
    pub has_origin: bool,
    /// Commits here that `origin` lacks, and the other way round.
    pub ahead: u32,
    pub behind: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct CodeFile {
    pub path: String,
    #[specta(type = specta_typescript::Number)]
    pub size: i64,
    /// `None` when binary, too large, or withheld (`env`).
    pub text: Option<String>,
    pub binary: bool,
    pub too_large: bool,
    pub change: Option<FileStatus>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct FileDiff {
    pub path: String,
    /// For renames.
    pub old_path: Option<String>,
    pub status: FileStatus,
    pub added: u32,
    pub deleted: u32,
    pub binary: bool,
    /// Unified diff hunks, starting at the first `@@`. `None`: binary or too large.
    pub patch: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct CodeDiff {
    /// The commit shown; `None` for uncommitted work.
    pub commit: Option<CommitInfo>,
    pub files: Vec<FileDiff>,
    /// `files` was cut off.
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct RefreshCodeRequest {
    pub branch: String,
}
