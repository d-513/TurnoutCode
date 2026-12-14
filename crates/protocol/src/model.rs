//! Domain model. Row structs mirror `migrations/hub/0001_init.sql` 1:1 (column names = field
//! names). Enums are stored in SQLite as their `snake_case` string (`as_str()` / `FromStr`).
//! All `*_at` fields are Unix epoch **milliseconds**.

use crate::ids::{BlockId, HarnessProfileId, NodeId, ProjectId, SessionEventId};
use serde::{Deserialize, Serialize};

/// Error returned when parsing a DB/string value into a model enum fails.
#[derive(Debug, Clone, thiserror::Error)]
#[error("invalid {kind} value: {value:?}")]
pub struct ParseEnumError {
    pub kind: &'static str,
    pub value: String,
}

macro_rules! string_enum {
    ($(#[$m:meta])* $name:ident { $($variant:ident = $s:literal),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($variant),+ }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];
            /// Canonical DB / wire string.
            pub fn as_str(&self) -> &'static str {
                match self { $($name::$variant => $s),+ }
            }
        }
        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }
        impl std::str::FromStr for $name {
            type Err = ParseEnumError;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                match s {
                    $($s => Ok($name::$variant),)+
                    _ => Err(ParseEnumError { kind: stringify!($name), value: s.to_owned() }),
                }
            }
        }
    };
}

string_enum!(
    /// `nodes.isolation_tier`. Root nodes are `host`; provider-spawned children are `sandboxed`.
    IsolationTier { Host = "host", Sandboxed = "sandboxed" }
);
string_enum!(
    /// `nodes.status`. `draining` = connected, but receives no new block placements.
    NodeStatus { Provisioning = "provisioning", Online = "online", Offline = "offline", Destroying = "destroying", Draining = "draining" }
);
string_enum!(
    /// `blocks.kind`
    BlockKind { Chat = "chat", Task = "task", Plan = "plan", Merge = "merge" }
);
string_enum!(
    /// `blocks.status`
    BlockStatus {
        Planned = "planned",
        Blocked = "blocked",
        QueuedForLease = "queued_for_lease",
        Running = "running",
        NeedsApproval = "needs_approval",
        Completed = "completed",
        Failed = "failed",
        Merged = "merged",
    }
);
string_enum!(
    /// `blocks.permission_mode`. Defaults: `sandboxed` -> `bypass`, `host` -> `auto`.
    PermissionMode { Auto = "auto", Bypass = "bypass", Ask = "ask" }
);
string_enum!(
    /// `blocks.harness` — external ACP CLI coding agent.
    HarnessKind {
        ClaudeCode = "claude_code",
        Codex = "codex",
        Gemini = "gemini",
        Ollama = "ollama",
        LlamaCpp = "llama_cpp",
        LmStudio = "lm_studio",
        Antigravity = "antigravity",
    }
);
string_enum!(
    /// `blocks.effort`: how hard the agent thinks, weakest first. Agents call it effort, reasoning
    /// effort or thinking level; not all of them know every step.
    Effort { Low = "low", Medium = "medium", High = "high", Xhigh = "xhigh", Max = "max" }
);
string_enum!(
    /// `session_events.event_type`
    SessionEventType {
        UserPrompt = "user_prompt",
        AgentMsg = "agent_msg",
        ToolCall = "tool_call",
        Diff = "diff",
        Handoff = "handoff",
        Moved = "moved",
        ApprovalReq = "approval_req",
        ApprovalRes = "approval_res",
    }
);
string_enum!(
    /// `github_prs.state`
    PrState { Draft = "draft", Open = "open", Merged = "merged", Closed = "closed" }
);
string_enum!(
    /// `github_prs.ci_status`
    CiStatus { Pending = "pending", Success = "success", Failure = "failure" }
);
string_enum!(
    /// `workspaces.kind`: sibling worktree on persistent hosts, plain clone on ephemeral VMs.
    WorkspaceKind { Worktree = "worktree", Clone = "clone" }
);
string_enum!(
    /// Compute provider backends implemented by `turnoutd`'s `provider` role.
    ProviderKind { Incus = "incus", Proxmox = "proxmox", Firecracker = "firecracker" }
);
string_enum!(
    /// Branch Graph rendering weight (derived, not stored).
    VisualWeight { MicroDot = "micro_dot", Pill = "pill", Card = "card" }
);

impl IsolationTier {
    /// Opinionated default permission profile (blueprint §7).
    pub fn default_permission_mode(self) -> PermissionMode {
        match self {
            IsolationTier::Host => PermissionMode::Auto,
            IsolationTier::Sandboxed => PermissionMode::Bypass,
        }
    }
}

impl BlockStatus {
    /// Terminal states never transition again (except `completed` -> `merged`).
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            BlockStatus::Completed | BlockStatus::Failed | BlockStatus::Merged
        )
    }
}

// ---------------------------------------------------------------------------
// Row structs
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    pub bare_repo_path: String,
    pub origin_url: Option<String>,
    pub github_owner: Option<String>,
    pub github_repo: Option<String>,
    pub default_branch: String,
    #[specta(type = specta_typescript::Number)]
    pub created_at: i64,
}

/// Stored as `nodes.capabilities_json`. Advertised by `turnoutd` on handshake.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct NodeCapabilities {
    /// `None` when started with `--no-runner`.
    pub runner: Option<RunnerCapabilities>,
    /// Empty when started with `--no-provider` (or nothing detected).
    pub providers: Vec<ProviderCapability>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct RunnerCapabilities {
    pub os: String,
    pub arch: String,
    /// Harness CLIs detected on `$PATH`.
    pub harnesses: Vec<HarnessKind>,
    pub git_version: Option<String>,
    /// Headless GUI stack (Xvfb/Weston + WayVNC) available.
    pub gui: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct ProviderCapability {
    pub kind: ProviderKind,
    /// e.g. Incus socket path, Proxmox API URL, Firecracker binary path.
    pub detail: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct Node {
    pub id: NodeId,
    pub parent_node_id: Option<NodeId>,
    pub name: String,
    /// iroh `EndpointId` (z-base32 / hex string). `None` while provisioning.
    pub endpoint_id: Option<String>,
    pub isolation_tier: IsolationTier,
    pub capabilities: NodeCapabilities,
    pub provider_instance: Option<String>,
    pub status: NodeStatus,
    #[specta(type = specta_typescript::Number)]
    pub last_seen_at: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct BranchLease {
    pub project_id: ProjectId,
    pub branch: String,
    pub holder_node_id: Option<NodeId>,
    /// Fencing token; incremented on Force Unlock.
    #[specta(type = specta_typescript::Number)]
    pub lease_epoch: i64,
    /// Parallel local blocks on `holder_node_id`.
    #[specta(type = specta_typescript::Number)]
    pub active_count: i64,
    #[specta(type = specta_typescript::Number)]
    pub latest_seq: i64,
    pub base_commit: Option<String>,
    #[specta(type = specta_typescript::Number)]
    pub updated_at: i64,
}

/// `cas_snapshots` row without the manifest body.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct CasSnapshotMeta {
    pub project_id: ProjectId,
    pub branch: String,
    #[specta(type = specta_typescript::Number)]
    pub seq: i64,
    #[specta(type = specta_typescript::Number)]
    pub lease_epoch: i64,
    pub base_commit: String,
    pub created_by_node: Option<NodeId>,
    #[specta(type = specta_typescript::Number)]
    pub created_at: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct Block {
    pub id: BlockId,
    pub project_id: ProjectId,
    pub branch: String,
    pub parent_branch: Option<String>,
    pub title: String,
    pub kind: BlockKind,
    pub status: BlockStatus,
    pub harness: HarnessKind,
    pub permission_mode: PermissionMode,
    pub target_node_id: Option<NodeId>,
    pub plan_mode: bool,
    /// `None` = the agent's default.
    pub effort: Option<Effort>,
    #[specta(type = specta_typescript::Number)]
    pub files_changed: i64,
    #[specta(type = specta_typescript::Number)]
    pub lines_added: i64,
    #[specta(type = specta_typescript::Number)]
    pub lines_deleted: i64,
    #[specta(type = specta_typescript::Number)]
    pub created_at: i64,
    #[specta(type = specta_typescript::Number)]
    pub updated_at: i64,
}

impl Block {
    /// Blueprint §6: 0 files -> micro-dot; small diff / plan -> pill; major diff -> card.
    /// (Dependency parents / approval gates are promoted to `Card` by the graph builder.)
    pub fn visual_weight(&self) -> VisualWeight {
        const MAJOR_FILES: i64 = 5;
        const MAJOR_LINES: i64 = 200;
        if self.files_changed == 0 && self.kind != BlockKind::Plan {
            VisualWeight::MicroDot
        } else if self.files_changed >= MAJOR_FILES
            || self.lines_added + self.lines_deleted >= MAJOR_LINES
        {
            VisualWeight::Card
        } else {
            VisualWeight::Pill
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct BlockDependency {
    pub parent_block_id: BlockId,
    pub child_block_id: BlockId,
    pub require_approval: bool,
}

/// Typed body of `session_events.payload_json` (internally tagged by `type`,
/// whose value always equals `event_type`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SessionPayload {
    UserPrompt {
        text: String,
    },
    AgentMsg {
        text: String,
        harness: HarnessKind,
    },
    ToolCall {
        tool_call_id: String,
        title: String,
        /// ACP tool-call status: `pending` | `in_progress` | `completed` | `failed`.
        status: String,
        #[specta(type = specta_typescript::Unknown)]
        raw: serde_json::Value,
    },
    Diff {
        #[specta(type = specta_typescript::Number)]
        files_changed: i64,
        #[specta(type = specta_typescript::Number)]
        lines_added: i64,
        #[specta(type = specta_typescript::Number)]
        lines_deleted: i64,
        /// `git diff --stat` output.
        stat: String,
        /// Optional unified diff (may be truncated).
        patch: Option<String>,
    },
    Handoff {
        from: HarnessKind,
        to: HarnessKind,
        /// Synthesized Handoff Context Block (goal, decisions, diff stat, recent turns).
        context: String,
    },
    /// The chat went on to another branch and/or node. Nodes by name: they may be gone later.
    Moved {
        from_branch: String,
        to_branch: String,
        from_node: Option<String>,
        to_node: Option<String>,
        /// What the user should know, e.g. that the old node was offline.
        note: Option<String>,
        /// The conversation so far, for the new agent session. Empty if there was none.
        context: String,
    },
    ApprovalReq {
        request_id: String,
        title: String,
        options: Vec<String>,
    },
    ApprovalRes {
        request_id: String,
        choice: String,
    },
}

impl SessionPayload {
    pub fn event_type(&self) -> SessionEventType {
        match self {
            SessionPayload::UserPrompt { .. } => SessionEventType::UserPrompt,
            SessionPayload::AgentMsg { .. } => SessionEventType::AgentMsg,
            SessionPayload::ToolCall { .. } => SessionEventType::ToolCall,
            SessionPayload::Diff { .. } => SessionEventType::Diff,
            SessionPayload::Handoff { .. } => SessionEventType::Handoff,
            SessionPayload::Moved { .. } => SessionEventType::Moved,
            SessionPayload::ApprovalReq { .. } => SessionEventType::ApprovalReq,
            SessionPayload::ApprovalRes { .. } => SessionEventType::ApprovalRes,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct SessionEvent {
    pub id: SessionEventId,
    pub block_id: BlockId,
    /// Monotonic per block, starting at 1.
    #[specta(type = specta_typescript::Number)]
    pub seq: i64,
    pub event_type: SessionEventType,
    pub payload: SessionPayload,
    #[specta(type = specta_typescript::Number)]
    pub created_at: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct GithubPr {
    pub project_id: ProjectId,
    #[specta(type = specta_typescript::Number)]
    pub pr_number: i64,
    pub branch: String,
    pub title: String,
    pub state: PrState,
    pub ci_status: Option<CiStatus>,
    #[specta(type = specta_typescript::Number)]
    pub unresolved_cnt: i64,
    #[specta(type = specta_typescript::Number)]
    pub updated_at: i64,
}

/// `harness_profiles` row without the encrypted blob (never sent to the UI).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct HarnessProfileMeta {
    pub id: HarnessProfileId,
    pub name: String,
    #[specta(type = specta_typescript::Number)]
    pub updated_at: i64,
}

/// Decrypted harness profile body. Only ever travels Hub -> Node over iroh.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HarnessProfileSecret {
    /// Env vars to inject (API keys, OAuth tokens), e.g. `ANTHROPIC_API_KEY`.
    pub env: std::collections::BTreeMap<String, String>,
    /// Files to materialize relative to the tmpfs config dir (e.g. `.claude/.credentials.json`).
    pub files: std::collections::BTreeMap<String, String>,
    /// Structured MCP server JSON (`{"mcpServers": {...}}`).
    pub mcp_servers: serde_json::Value,
    pub global_instructions: Option<String>,
}

/// `workspaces` row (see `migrations/hub/0002_foundation_aux.sql`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct Workspace {
    pub node_id: NodeId,
    pub project_id: ProjectId,
    pub branch: String,
    pub path: String,
    #[specta(type = specta_typescript::Number)]
    pub slot_id: i64,
    pub kind: WorkspaceKind,
    #[specta(type = specta_typescript::Number)]
    pub updated_at: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enum_strings_roundtrip() {
        for s in BlockStatus::ALL {
            assert_eq!(s.as_str().parse::<BlockStatus>().unwrap(), *s);
            assert_eq!(
                serde_json::to_string(s).unwrap(),
                format!("\"{}\"", s.as_str())
            );
        }
        assert!("nope".parse::<BlockKind>().is_err());
    }

    #[test]
    fn payload_tag_matches_event_type() {
        let p = SessionPayload::UserPrompt { text: "hi".into() };
        let v = serde_json::to_value(&p).unwrap();
        assert_eq!(v["type"], p.event_type().as_str());
    }
}
