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
//! | DELETE | `/projects/{project_id}`               | –                    | `Project` (deleted; 409 while a lease is held / block running) |
//! | POST   | `/projects/{project_id}/sync`          | –                    | `ProjectSyncResponse` (GitHub PR sync + `git fetch origin` now) |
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
    ids::{BlockId, NodeId, ProjectId},
    model::{
        Block, BlockDependency, BlockKind, BranchLease, GithubPr, HarnessKind,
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
