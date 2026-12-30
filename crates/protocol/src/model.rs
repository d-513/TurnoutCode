//! Domain model. Row structs mirror `migrations/hub/0001_init.sql` 1:1 (column names = field
//! names). Enums are stored in SQLite as their `snake_case` string (`as_str()` / `FromStr`).
//! All `*_at` fields are Unix epoch **milliseconds**.

use crate::ids::{
    BlockId, CredentialId, GrantId, HarnessProfileId, NodeId, ProjectId, SessionEventId,
};
use crate::questions::{Answer, QuestionField};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Error returned when parsing a DB/string value into a model enum fails.
#[derive(Debug, Clone, thiserror::Error)]
#[error("invalid {kind} value: {value:?}")]
pub struct ParseEnumError {
    pub kind: &'static str,
    pub value: String,
}

macro_rules! string_enum {
    ($(#[$m:meta])* $name:ident { $($(#[$vm:meta])* $variant:ident = $s:literal),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($(#[$vm])* $variant),+ }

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
    /// `undo_points.reason`: what moved a branch other than forward.
    UndoReason {
        /// A node replaced it: a rebase, an amend or a reset in its folder.
        Rewritten = "rewritten",
        /// "Go back to…"
        WentBack = "went_back",
        /// Going back to an earlier message, with its files.
        Rewound = "rewound",
        Deleted = "deleted",
        /// origin's branch was rewritten, and what it had before was nowhere else.
        RewrittenOnOrigin = "rewritten_on_origin",
        /// "Take theirs" after origin was rewritten.
        TookTheirs = "took_theirs",
        /// "Take theirs, put my commits on top".
        Replayed = "replayed",
        /// A push with lease replaced these commits on origin.
        ReplacedOnOrigin = "replaced_on_origin",
        /// Commits brought in by a rebase, or the branch restacked onto where its parent went.
        Rebased = "rebased",
    }
);
string_enum!(
    /// `nodes.isolation_tier`. Root nodes are `host`; provider-spawned children are `sandboxed`.
    IsolationTier { Host = "host", Sandboxed = "sandboxed" }
);
string_enum!(
    /// `nodes.status`. `draining` = connected, but receives no new block placements.
    NodeStatus { Provisioning = "provisioning", Online = "online", Offline = "offline", Destroying = "destroying", Draining = "draining" }
);
string_enum!(
    /// What a message asks of the agent beyond a plain answer: a step of the chat, for this message
    /// only (`UserPrompt::step`). A plain chat has none.
    ///
    /// * `plan`: read-only, may ask the user and wait; ends with a plan in the artifacts' `plans/`.
    /// * `build`: carries out a plan and ticks its points; never waits for the user.
    /// * `review`: judges the changes, changes nothing; answers with Turnout's `verdict` tool.
    /// * `orchestrator`: delegates heavy work to subagents and returns quickly for user queries.
    /// * `reconcile`: finishes a merge of the Hub ([`crate::rpc::StartMerge`]); a chat with such a
    ///   message stays on its branch and waits for the user after each turn.
    StepKind { Plan = "plan", Build = "build", Review = "review", Orchestrator = "orchestrator", Reconcile = "reconcile" }
);

/// What a step the user chose works from ([`SessionPayload::StepBrief`]). The Hub turns step and
/// input into the step's brief, so the user's text is only their own words.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct StepInput {
    /// Build, Review: the plan, a path in the project's artifacts. It goes with the message.
    #[serde(default)]
    pub plan: Option<String>,
    /// Review: the branch the changes are compared with. `None`: where the chat's branch started,
    /// else the project's default branch.
    #[serde(default)]
    pub base: Option<String>,
    /// Build: problems of a review to fix, word for word (the user's "Fix").
    #[serde(default)]
    pub problems: Vec<String>,
}
string_enum!(
    /// `blocks.title_source`: where a chat's title came from. What may replace it: the user's own
    /// name never; the agent's `session_info_update` anything but that and Turnout's; the helper's
    /// one-shot name only the cut-down message (`prompt`). `turnout` = named by Turnout or by the
    /// agent that started the chat (subagents, task rounds, reviewers): never replaced by anything
    /// automatic.
    TitleSource { Prompt = "prompt", Helper = "helper", Agent = "agent", User = "user", Turnout = "turnout" }
);
string_enum!(
    /// `blocks.status`. `stopped` = by the user.
    BlockStatus {
        Planned = "planned",
        Blocked = "blocked",
        QueuedForLease = "queued_for_lease",
        Running = "running",
        NeedsApproval = "needs_approval",
        Completed = "completed",
        Failed = "failed",
        Stopped = "stopped",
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
        Antigravity = "antigravity",
        Opencode = "opencode",
        Kimi = "kimi",
        Copilot = "copilot",
        Grok = "grok",
        Qwen = "qwen",
    }
);
string_enum!(
    /// `blocks.effort`: how hard the agent thinks, weakest first. Agents call it effort, reasoning
    /// effort or thinking level; not all of them know every step.
    Effort { Low = "low", Medium = "medium", High = "high", Xhigh = "xhigh", Max = "max" }
);

impl HarnessKind {
    /// Effort levels this agent supports over ACP, weakest first (empty when none).
    pub const fn efforts(self) -> &'static [Effort] {
        match self {
            Self::ClaudeCode => &[
                Effort::Low,
                Effort::Medium,
                Effort::High,
                Effort::Xhigh,
                Effort::Max,
            ],
            Self::Codex | Self::Antigravity | Self::Grok => {
                &[Effort::Low, Effort::Medium, Effort::High, Effort::Xhigh]
            }
            Self::Opencode => &[Effort::Low, Effort::Medium, Effort::High, Effort::Max],
            Self::Kimi | Self::Copilot | Self::Qwen => &[],
        }
    }
}

impl Effort {
    /// Default explicit effort for new chats (Turnout never delegates effort to a harness "default").
    pub const DEFAULT: Self = Self::High;

    /// Nearest supported effort in `allowed`: exact match, else nearest below, else nearest above.
    /// Returns `self` unchanged when `allowed` is empty.
    pub fn nearest_in(self, allowed: &[Self]) -> Self {
        if allowed.is_empty() || allowed.contains(&self) {
            return self;
        }
        let at = Self::ALL.iter().position(|e| *e == self).unwrap_or(0);
        let (below, above) = Self::ALL.split_at(at + 1);
        below
            .iter()
            .rev()
            .chain(above)
            .copied()
            .find(|e| allowed.contains(e))
            .unwrap_or(Self::DEFAULT)
    }

    pub fn nearest_for(self, harness: HarnessKind) -> Self {
        self.nearest_in(harness.efforts())
    }
}

impl Default for Effort {
    fn default() -> Self {
        Self::DEFAULT
    }
}
string_enum!(
    /// What an answer to an agent's request means, whatever the agent calls it (ACP `PermissionOptionKind`).
    ApprovalKind {
        AllowOnce = "allow_once",
        AllowAlways = "allow_always",
        RejectOnce = "reject_once",
        RejectAlways = "reject_always",
    }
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
        Question = "question",
        Answer = "answer",
        Artifact = "artifact",
        Verdict = "verdict",
        Check = "check",
        CredentialReq = "credential_req",
        CredentialRes = "credential_res",
        Media = "media",
        Subagent = "subagent",
        SubagentMsg = "subagent_msg",
        SubagentTool = "subagent_tool",
        AgentMessage = "agent_message",
        Plan = "plan",
        Cleared = "cleared",
        StepBrief = "step_brief",
    }
);
string_enum!(
    /// What an [`SessionPayload::AgentMessage`] is: words one chat wrote to another, what Turnout
    /// tells a chat when a chat it started has finished, or a note about the same.
    AgentMessageKind {
        Message = "message",
        Report = "report",
        Notice = "notice",
    }
);
string_enum!(
    /// What one of the agent's own subagents (an ACP child session) is doing, as it reports itself.
    /// `idle` is not the end: the agent may give it more work. See [`SessionPayload::Subagent`].
    SubagentState {
        Running = "running",
        RequiresAction = "requires_action",
        Idle = "idle",
        Unknown = "unknown",
    }
);
string_enum!(
    /// `credentials.policy`: *auto* credentials are handed out without asking, and are there from
    /// the start of a chat.
    CredentialPolicy { Ask = "ask", Auto = "auto" }
);
string_enum!(
    /// `credential_grants.state`: a credential and one chat. `asked`: the user hasn't answered
    /// yet; `removed`: taken back with *Remove everywhere*, asking again starts over.
    GrantState { Asked = "asked", Given = "given", Denied = "denied", Removed = "removed" }
);
string_enum!(
    /// How a run of the repo's `check_cmd` went. `stopped`: work began again on the branch, it
    /// left the node, or the node restarted.
    CheckState { Running = "running", Passed = "passed", Failed = "failed", TimedOut = "timed_out", Stopped = "stopped" }
);
string_enum!(
    /// `pull_requests.state`
    PrState { Draft = "draft", Open = "open", Merged = "merged", Closed = "closed" }
);
string_enum!(
    /// `pull_requests.ci_status`
    CiStatus { Pending = "pending", Success = "success", Failure = "failure" }
);
string_enum!(
    /// Which kind of Git host a project's origin is on (`git_hosts.kind`). GitLab says "merge
    /// request" where the others say "pull request". `gitea` covers Forgejo and Codeberg too.
    ForgeKind { Github = "github", Gitlab = "gitlab", Gitea = "gitea" }
);
string_enum!(
    /// `workspaces.kind`: sibling worktree on persistent hosts, plain clone on ephemeral VMs.
    WorkspaceKind { Worktree = "worktree", Clone = "clone" }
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
    /// Terminal states never transition again. (A branch being merged is a fact about the branch,
    /// not a state of its chats: they stay `completed` and can be written to.)
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            BlockStatus::Completed | BlockStatus::Failed | BlockStatus::Stopped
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
    /// The Git host of a remote origin, if Turnout knows how to talk to it (pull requests, CI).
    /// Not stored: follows from `origin_url` and the configured Git hosts.
    pub forge: Option<ForgeKind>,
    /// Path of the repository on its host (`group/sub/repo`); `None` for a folder origin.
    pub repo: Option<String>,
    pub default_branch: String,
    /// Default for new chats: allow Turnout's built-in headless browser (`browser_*`).
    #[serde(default = "default_true")]
    pub default_use_browser: bool,
    /// Default for new chats: desktop CUA mode (`off`, `isolated`, or `host`).
    /// Opt-in (`off`) by default.
    #[serde(default)]
    pub default_desktop_mode: crate::desktop::DesktopMode,
    #[specta(type = specta_typescript::Number)]
    pub created_at: i64,
}

/// Stored as `nodes.capabilities_json`. Advertised by `turnoutd` on handshake.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct NodeCapabilities {
    /// `None` when `run_chats` is off.
    pub runner: Option<RunnerCapabilities>,
    /// Built-in sandbox types this computer knows (Firecracker, OCI), available or not. Empty
    /// when `host_sandboxes` is off and on sandboxes.
    pub built_in: Vec<crate::sandboxes::BuiltInCapability>,
    /// The daemon's build (`turnout_daemon::BUILD`, version + commit), shown on the Nodes page.
    #[serde(default)]
    pub build: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct RunnerCapabilities {
    pub os: String,
    pub arch: String,
    /// Harness CLIs detected on `$PATH`.
    pub harnesses: Vec<HarnessKind>,
    pub git_version: Option<String>,
    /// Isolated headless GUI stack (Sway + WayVNC) available.
    pub gui: bool,
    /// Host / user-session CUA available (Linux X11/Wayland or macOS Aqua with permissions).
    #[serde(default)]
    pub host_gui: bool,
    /// Host CUA backend identifier (`"macos"`, `"linux_wayland"`, `"linux_x11"`), when available
    /// or partially detected.
    #[serde(default)]
    pub host_gui_backend: Option<String>,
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
    /// Sandboxes: the backend that made it (`SandboxBackend.id`).
    pub sandbox_backend: Option<String>,
    /// Sandboxes: the backend's name for the instance (Incus name, container name, …).
    pub provider_instance: Option<String>,
    /// Sandboxes: the project this sandbox belongs to (`None` for computers or unscoped sandboxes).
    #[serde(default)]
    pub project_id: Option<ProjectId>,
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

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct Block {
    pub id: BlockId,
    pub project_id: ProjectId,
    pub branch: String,
    pub parent_branch: Option<String>,
    pub title: String,
    pub status: BlockStatus,
    pub harness: HarnessKind,
    pub permission_mode: PermissionMode,
    pub target_node_id: Option<NodeId>,
    /// `None` = the agent's default.
    #[serde(default)]
    pub model: Option<String>,
    /// How hard the agent thinks. Always explicit; defaults to [`Effort::DEFAULT`].
    #[serde(default)]
    pub effort: Effort,
    /// Allow this chat's agent to use Turnout's built-in browser (`browser_*`).
    #[serde(default = "default_true")]
    pub use_browser: bool,
    /// Desktop CUA mode for this chat (`off`, `isolated`, or `host`).
    #[serde(default)]
    pub desktop_mode: crate::desktop::DesktopMode,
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
    /// When the user pinned this chat (Unix ms); `None` = not pinned.
    #[serde(default)]
    #[specta(optional, type = Option<specta_typescript::Number>)]
    pub pinned_at: Option<i64>,
    /// `None`: no agent is at work.
    pub work: Option<Work>,
    /// A Reconcile step of the chat is not finished: its branch is in the middle of a merge that
    /// the chat finishes. It stays on its branch until then.
    pub reconciling: bool,
    /// The chat is a task ([`crate::tasks`]).
    pub task: Option<crate::tasks::Task>,
    /// Turnout started it to review a task or compare the attempts of a Try: not one of the
    /// user's chats, so not listed with them.
    pub reviewer: bool,
    /// Another chat started it ([`crate::agents`]). `None`: the user did.
    pub started_by: Option<StartedBy>,
    /// The chat belongs to a family of chats that agents started and that is paused: it has
    /// started 200 turns (the limit in the settings) since the user last wrote in it. It needs the
    /// user: `POST /blocks/{id}/family/continue`.
    pub family_paused: bool,
    /// How far the chat's own task list is ([`SessionPayload::Plan`]); `None`: it has none.
    pub plan: Option<crate::plans::PlanSummary>,
}

/// Who started a chat, if it wasn't the user ([`crate::agents`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct StartedBy {
    pub chat: BlockId,
    /// A chat of its own: listed with the user's chats, its first message is the one the other
    /// chat wrote. `false`: a subagent, shown under the chat that started it.
    pub detached: bool,
    /// It stays a chat that can be written to after its task (always for detached chats).
    /// `false`: a one-shot subagent, finished once it is no longer working or waiting
    /// (completed, failed, stopped, merged); its branch, if one was made for it, is deleted when
    /// nothing on it would be lost ([`crate::api::BranchGraph::cleaned_up`]).
    #[serde(default)]
    pub persistent: bool,
}

/// What an agent is doing in a chat right now. Messages of the user after `turn` wait until it is
/// done.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct Work {
    /// The last message it has been given.
    pub turn: SessionEventId,
    /// Not necessarily `Block::harness`, which is the one for the next message.
    pub harness: HarnessKind,
    #[specta(type = specta_typescript::Number)]
    pub since: i64,
    /// Its agent takes a message into the turn that is running (`_session/steering`), which makes
    /// Send now possible. `None`: its node has not said yet.
    pub can_steer: Option<bool>,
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
        /// Paths in the project's artifacts ([`crate::artifacts`]).
        attachments: Vec<String>,
        /// The step this message starts; `None`: a plain message.
        step: Option<StepKind>,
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
    },
    /// The chat went on to another branch and/or node. Nodes by name: they may be gone later.
    Moved {
        from_branch: String,
        to_branch: String,
        from_node: Option<String>,
        to_node: Option<String>,
        /// What the user should know, e.g. that the old node was offline.
        note: Option<String>,
        /// What the agent is told about it: which files came along. Empty if there was nothing to
        /// tell, e.g. because it moved itself.
        context: String,
    },
    ApprovalReq {
        request_id: String,
        title: String,
        options: Vec<ApprovalOption>,
    },
    ApprovalRes {
        request_id: String,
        /// `ApprovalOption::id`, or `allow` / `reject` when the agent offered nothing of that kind.
        choice: String,
    },
    /// The agent asks the user something ([`crate::questions`]). Open until there is an
    /// `Answer` with its `request_id`; meanwhile the chat needs the user.
    Question {
        request_id: String,
        /// The agent's own words.
        message: String,
        fields: Vec<QuestionField>,
        /// Instead of fields: a page for the user to open, e.g. an MCP server's login.
        url: Option<String>,
        /// Asked with Turnout's `ask`: still answered after the agent stopped waiting, and then
        /// the answer goes to it as the next message.
        answer_later: bool,
    },
    Answer {
        request_id: String,
        answer: Answer,
        /// Closed without the user, or what became of the answer.
        note: Option<String>,
    },
    /// The agent wrote or deleted a file of the project's artifacts during this turn (once per
    /// turn and path, recorded by the Hub).
    Artifact {
        path: String,
        deleted: bool,
    },
    /// The result of a review step: the agent called Turnout's `verdict` tool.
    Verdict {
        ok: bool,
        /// Each one specific enough to fix. Empty when `ok`.
        problems: Vec<String>,
    },
    /// The node ran the repo's `check_cmd` (`.turnout.toml`) in the branch's folder after a turn.
    /// Reported when it starts (`running`) and again, with the same `check_id`, when it ends.
    /// While it runs, its output comes as live text (`LivePart::Check`, id = `check_id`).
    Check {
        check_id: String,
        command: String,
        state: CheckState,
        exit_code: Option<i32>,
        #[specta(type = specta_typescript::Number)]
        duration_ms: i64,
        /// The end of what it printed (stdout and stderr in one), without terminal colours.
        output: String,
        /// The commit it ran on, and the snapshot of the uncommitted work on top (`None`: none).
        commit: String,
        #[specta(type = Option<specta_typescript::Number>)]
        snapshot: Option<i64>,
    },
    /// The agent asks for a credential whose policy is *ask* (recorded by the Hub). Answered with
    /// `POST /blocks/{id}/credential-requests/{request_id}`.
    CredentialReq {
        request_id: GrantId,
        credential_id: CredentialId,
        /// The credential's name and tool when it was asked for.
        name: String,
        tool: String,
        /// What the agent said it needs it for.
        reason: String,
    },
    CredentialRes {
        request_id: GrantId,
        allowed: bool,
    },
    /// Something the agent shows the user: an image or another file ([`crate::media`]).
    Media {
        /// The bytes as shown, in the Hub's vault: `GET /blocks/{id}/media/{hash}`. `None`: only
        /// a reference to `source`, e.g. a page of the artifacts or a file too big to keep.
        hash: Option<crate::cas::BlobHash>,
        mime: String,
        /// File name, or what the agent called it.
        name: String,
        #[specta(type = Option<specta_typescript::Number>)]
        bytes: Option<i64>,
        source: crate::media::MediaSource,
        /// The agent's words about it.
        caption: Option<String>,
        /// Came with the result of this tool call.
        tool_call_id: Option<String>,
    },
    /// One of the agent's own subagents (Claude's Agent/Task tool, Codex's spawned threads: an ACP
    /// child session). Reported again, in full, whenever something about it changes; the latest
    /// row with the same `session_id` is how it is now. What the subagent says and does comes as
    /// `SubagentMsg` / `SubagentTool` with its `session_id`: these are not the chat's own
    /// messages, so the Hub never takes them for the answer to a prompt.
    Subagent {
        session_id: String,
        /// The subagent that started this one, `None`: the chat's agent.
        parent: Option<String>,
        /// The agent's own name for it; may be empty.
        title: String,
        description: Option<String>,
        state: SubagentState,
        /// Why a subagent that went `idle` stopped: `end_turn`, `cancelled`, `error`, ...
        stop_reason: Option<String>,
        error: Option<String>,
        /// What the agent told it to do.
        prompt: Option<String>,
        /// What it told the agent when it was done, if the agent shares that.
        result: Option<String>,
        /// The agent lets the user stop it ([`crate::api::BlockAction::StopSubagent`]).
        can_cancel: bool,
        harness: HarnessKind,
    },
    /// A message a subagent wrote.
    SubagentMsg {
        session_id: String,
        text: String,
        harness: HarnessKind,
    },
    /// A tool call of a subagent; like `ToolCall`, reported again while it goes on.
    SubagentTool {
        session_id: String,
        tool_call_id: String,
        title: String,
        status: String,
        #[specta(type = specta_typescript::Unknown)]
        raw: serde_json::Value,
    },
    /// A message from one chat to another, recorded in both. In the chat it is for (`to`) it is a
    /// message like the user's: it waits for the end of the running turn unless `steered`, and
    /// starts a turn if the chat is idle. The chat that wrote it (`from`) has it as a record.
    /// Never the user's consent: it answers no approval, question or credential request.
    AgentMessage {
        from: BlockId,
        to: BlockId,
        /// Titles when it was written; chats are renamed and deleted.
        from_title: String,
        to_title: String,
        text: String,
        kind: AgentMessageKind,
        /// It went into the turn that was running instead of waiting for its end.
        steered: bool,
    },
    /// The agent's task list ([`crate::plans`]), whole, each time it changed. The latest event of
    /// a `plan_id` (and `session_id`) is how the list is now; no `entries`: it was removed.
    Plan {
        /// The agent's id for the list; a chat may have several (a subagent's has its own).
        plan_id: String,
        /// The subagent (ACP child session) whose list it is; `None`: the chat's agent.
        session_id: Option<String>,
        entries: Vec<crate::plans::PlanEntry>,
    },
    /// The user cleared the chat (`/clear`): what came before stays visible, but no agent is told
    /// of it any more; the next message starts a new session.
    Cleared {},
    /// The step a message of the user starts, as the Hub told it to the agent: right after that
    /// message, in its turn. The message's `text` stays the user's own words; the agent is given
    /// `brief` before them. Only for steps the user chose (Turnout's own messages for task rounds,
    /// reviewers and merges say everything in their text).
    StepBrief {
        /// What the user chose the step to work from.
        input: StepInput,
        /// What the agent was told before the user's text.
        brief: String,
    },
}

/// One answer an agent offers with a request.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct ApprovalOption {
    pub id: String,
    /// The agent's own wording.
    pub name: String,
    pub kind: ApprovalKind,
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
            SessionPayload::Question { .. } => SessionEventType::Question,
            SessionPayload::Answer { .. } => SessionEventType::Answer,
            SessionPayload::Artifact { .. } => SessionEventType::Artifact,
            SessionPayload::Verdict { .. } => SessionEventType::Verdict,
            SessionPayload::CredentialReq { .. } => SessionEventType::CredentialReq,
            SessionPayload::CredentialRes { .. } => SessionEventType::CredentialRes,
            SessionPayload::Check { .. } => SessionEventType::Check,
            SessionPayload::Media { .. } => SessionEventType::Media,
            SessionPayload::Subagent { .. } => SessionEventType::Subagent,
            SessionPayload::SubagentMsg { .. } => SessionEventType::SubagentMsg,
            SessionPayload::SubagentTool { .. } => SessionEventType::SubagentTool,
            SessionPayload::AgentMessage { .. } => SessionEventType::AgentMessage,
            SessionPayload::Plan { .. } => SessionEventType::Plan,
            SessionPayload::Cleared { .. } => SessionEventType::Cleared,
            SessionPayload::StepBrief { .. } => SessionEventType::StepBrief,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct SessionEvent {
    pub id: SessionEventId,
    pub block_id: BlockId,
    /// In the order of arrival, which is not that of the conversation ([`in_order`]). Monotonic per
    /// block, starting at 1. Never used again for another event, also not after the user went back.
    #[specta(type = specta_typescript::Number)]
    pub seq: i64,
    pub event_type: SessionEventType,
    pub payload: SessionPayload,
    /// The message of the user that it belongs to; its own id for such a message. `None`: from
    /// before any was given to an agent.
    pub turn: Option<SessionEventId>,
    #[specta(type = specta_typescript::Number)]
    pub created_at: i64,
}

/// The order of the conversation: turn by turn. What the agent still has to say about a message
/// comes before one that was written meanwhile. Mirrored in `apps/web/src/lib/timeline.ts`.
pub fn in_order(mut events: Vec<SessionEvent>) -> Vec<SessionEvent> {
    let seqs: HashMap<_, _> = events.iter().map(|e| (e.id, e.seq)).collect();
    events.sort_by_key(|e| {
        let turn = e.turn.map_or(0, |t| *seqs.get(&t).unwrap_or(&e.seq));
        (turn, e.seq)
    });
    events
}

/// A pull request (merge request on GitLab) on the project's origin.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct PullRequest {
    pub project_id: ProjectId,
    pub forge: ForgeKind,
    #[specta(type = specta_typescript::Number)]
    pub number: i64,
    pub branch: String,
    pub title: String,
    /// Its page on the Git host.
    pub url: String,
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
        assert!("nope".parse::<StepKind>().is_err());
    }

    #[test]
    fn payload_tag_matches_event_type() {
        let p = SessionPayload::UserPrompt {
            text: "hi".into(),
            attachments: vec![],
            step: Some(StepKind::Plan),
        };
        let v = serde_json::to_value(&p).unwrap();
        assert_eq!(v["type"], p.event_type().as_str());
    }
}
