//! MCP tool catalogue and dispatch for the Hub MCP server.
//!
//! Every tool enforces:
//! 1. Strict per-user ownership (`auth.user.user_id`) on every project, chat, node, sandbox
//!    backend, app run, and terminal.
//! 2. OAuth scope checks (`mcp:read` permits read-only tools; `mcp:full` permits writes).
//! 3. Never exposes raw credential secrets, private keys, or another user's resources.

use crate::{
    api::projects as api_projects,
    apps, artifacts, branches, code, db,
    error::ApiErr,
    forge,
    oauth::McpAuth,
    scheduler::{NewBlock, Scheduler},
    state::AppState,
};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64_STD};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use turnout_protocol::{
    api::{
        AnswerQuestion, BlockDetail, CodeQuery, CodeVersion, CommitRequest, CreateProjectRequest,
        DeleteBranchesRequest, DeleteWhat, DependsOn, MergeBranchesRequest, MergePreviewRequest,
        MoveChat, Page, PullBranchRequest, RewindRequest, UpdateBlockRequest, UpdateProjectRequest,
    },
    apps::StartAppRequest,
    cas::BlobHash,
    codegraph::CodeGraphQueryRequest,
    collab::BringIn,
    desktop::DesktopMode,
    ids::{BlockId, NodeId, ProjectId, RunId, SessionEventId, UserId},
    model::{
        Block, Effort, HarnessKind, PermissionMode, Project, StepInput, StepKind, TitleSource,
    },
    questions::Answer,
    tasks::TaskSpec,
};

#[derive(Debug)]
pub enum ToolCallError {
    UnknownTool(String),
    Execution(String),
}

impl From<ApiErr> for ToolCallError {
    fn from(e: ApiErr) -> Self {
        Self::Execution(e.to_string())
    }
}

impl From<sqlx::Error> for ToolCallError {
    fn from(e: sqlx::Error) -> Self {
        Self::Execution(e.to_string())
    }
}

impl From<anyhow::Error> for ToolCallError {
    fn from(e: anyhow::Error) -> Self {
        Self::Execution(e.to_string())
    }
}

impl From<serde_json::Error> for ToolCallError {
    fn from(e: serde_json::Error) -> Self {
        Self::Execution(format!("invalid tool arguments: {e}"))
    }
}

fn require_write(auth: &McpAuth, tool: &str) -> Result<(), ToolCallError> {
    if auth.can_write() {
        Ok(())
    } else {
        Err(ToolCallError::Execution(format!(
            "tool {tool:?} requires the mcp:full scope (current token scope: {:?})",
            auth.scope
        )))
    }
}

fn parse_args<T: for<'de> Deserialize<'de>>(args: Value) -> Result<T, ToolCallError> {
    serde_json::from_value(args).map_err(ToolCallError::from)
}

fn to_val<T: serde::Serialize>(v: T) -> Result<Value, ToolCallError> {
    serde_json::to_value(v).map_err(|e| ToolCallError::Execution(e.to_string()))
}

async fn owned_project(
    state: &AppState,
    owner: UserId,
    project_id: ProjectId,
) -> Result<Project, ToolCallError> {
    let mut p = db::projects::get_owned(&state.db, project_id, owner)
        .await?
        .ok_or_else(|| ToolCallError::Execution(format!("project {project_id} not found")))?;
    forge::annotate(state, owner, std::slice::from_mut(&mut p)).await?;
    Ok(p)
}

async fn owned_block(
    state: &AppState,
    owner: UserId,
    chat_id: BlockId,
) -> Result<Block, ToolCallError> {
    db::blocks::get_owned(&state.db, chat_id, owner)
        .await?
        .ok_or_else(|| ToolCallError::Execution(format!("chat {chat_id} not found")))
}

async fn ensure_node_owned(
    state: &AppState,
    owner: UserId,
    node_id: NodeId,
) -> Result<(), ToolCallError> {
    if db::nodes::get_owned(&state.db, node_id, owner)
        .await?
        .is_none()
    {
        return Err(ToolCallError::Execution(format!(
            "node {node_id} not found"
        )));
    }
    Ok(())
}

fn tool(name: &str, description: &str, read_only: bool, schema: Value) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": schema,
        "annotations": {
            "readOnlyHint": read_only,
        }
    })
}

/// Complete list of MCP tools served by the Hub.
pub fn tool_definitions() -> Vec<Value> {
    let harnesses: Vec<&str> = HarnessKind::ALL.iter().map(HarnessKind::as_str).collect();
    let permission_modes: Vec<&str> = PermissionMode::ALL
        .iter()
        .map(PermissionMode::as_str)
        .collect();
    let efforts: Vec<&str> = Effort::ALL.iter().map(Effort::as_str).collect();
    let steps: Vec<&str> = StepKind::ALL.iter().map(StepKind::as_str).collect();

    vec![
        // ---- Projects ----
        tool(
            "list_projects",
            "List all Turnout projects belonging to the authenticated user.",
            true,
            json!({ "type": "object", "properties": {} }),
        ),
        tool(
            "get_project",
            "Get details for a single Turnout project by ID.",
            true,
            json!({
                "type": "object",
                "properties": { "project_id": { "type": "string", "description": "Project UUID" } },
                "required": ["project_id"]
            }),
        ),
        tool(
            "create_project",
            "Create a new Turnout project (empty mirror or cloned from an origin URL / local repo path).",
            false,
            json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "origin_url": { "type": "string", "description": "Optional Git remote URL or local repo path" },
                    "default_branch": { "type": "string" },
                    "default_use_browser": { "type": "boolean" },
                    "default_desktop_mode": { "type": "string", "enum": ["off", "isolated", "host"] }
                },
                "required": ["name"]
            }),
        ),
        tool(
            "update_project",
            "Rename a project, update its origin URL, default browser/desktop capabilities, or toggle Code Graph.",
            false,
            json!({
                "type": "object",
                "properties": {
                    "project_id": { "type": "string" },
                    "name": { "type": "string" },
                    "origin_url": { "type": ["string", "null"] },
                    "default_use_browser": { "type": "boolean" },
                    "default_desktop_mode": { "type": "string", "enum": ["off", "isolated", "host"] },
                    "codegraph_enabled": { "type": "boolean" }
                },
                "required": ["project_id"]
            }),
        ),
        // ---- Branches & Git ----
        tool(
            "list_branches",
            "List all branches (branch graph) of a project including ahead/behind counts, leases, uncommitted status, and chats.",
            true,
            json!({
                "type": "object",
                "properties": { "project_id": { "type": "string" } },
                "required": ["project_id"]
            }),
        ),
        tool(
            "get_commits",
            "List commits on a project branch (newest first).",
            true,
            json!({
                "type": "object",
                "properties": {
                    "project_id": { "type": "string" },
                    "branch": { "type": "string" },
                    "version": { "type": "string", "enum": ["local", "origin"] },
                    "skip": { "type": "integer", "minimum": 0 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200 }
                },
                "required": ["project_id"]
            }),
        ),
        tool(
            "create_branch",
            "Create a new Git branch in a project from an existing branch without starting a chat.",
            false,
            json!({
                "type": "object",
                "properties": {
                    "project_id": { "type": "string" },
                    "name": { "type": "string", "description": "New branch name" },
                    "from": { "type": "string", "description": "Base branch to fork from" }
                },
                "required": ["project_id", "name", "from"]
            }),
        ),
        tool(
            "get_code_tree",
            "List files in a project branch (including synced uncommitted changes). Never exposes env file contents.",
            true,
            json!({
                "type": "object",
                "properties": {
                    "project_id": { "type": "string" },
                    "branch": { "type": "string" },
                    "version": { "type": "string", "enum": ["local", "origin"] },
                    "commit": { "type": "string", "description": "Optional specific commit SHA" }
                },
                "required": ["project_id"]
            }),
        ),
        tool(
            "read_file",
            "Read a single file from a project branch or commit (withholds .env/secret files automatically).",
            true,
            json!({
                "type": "object",
                "properties": {
                    "project_id": { "type": "string" },
                    "path": { "type": "string", "description": "Repo-relative file path" },
                    "branch": { "type": "string" },
                    "version": { "type": "string", "enum": ["local", "origin"] },
                    "commit": { "type": "string" }
                },
                "required": ["project_id", "path"]
            }),
        ),
        tool(
            "get_diff",
            "Get unified diff for uncommitted changes on a branch or for a specific commit.",
            true,
            json!({
                "type": "object",
                "properties": {
                    "project_id": { "type": "string" },
                    "branch": { "type": "string" },
                    "commit": { "type": "string" },
                    "path": { "type": "string" }
                },
                "required": ["project_id"]
            }),
        ),
        tool(
            "commit_changes",
            "Commit uncommitted changes on a branch (or queue the commit if an agent turn is currently running there).",
            false,
            json!({
                "type": "object",
                "properties": {
                    "project_id": { "type": "string" },
                    "branch": { "type": "string" },
                    "message": { "type": "string" },
                    "push": { "type": "boolean", "description": "Also push to origin after committing" }
                },
                "required": ["project_id", "branch", "message"]
            }),
        ),
        tool(
            "push_branch",
            "Push a project branch to its configured Git origin.",
            false,
            json!({
                "type": "object",
                "properties": {
                    "project_id": { "type": "string" },
                    "branch": { "type": "string" }
                },
                "required": ["project_id", "branch"]
            }),
        ),
        tool(
            "pull_branch",
            "Bring origin/<branch> into a project branch (fast-forward, rebase, or merge).",
            false,
            json!({
                "type": "object",
                "properties": {
                    "project_id": { "type": "string" },
                    "branch": { "type": "string" },
                    "way": { "type": "string", "enum": ["rebase", "merge"] }
                },
                "required": ["project_id", "branch"]
            }),
        ),
        tool(
            "merge_preview",
            "Preview merging one or more source branches into a target base branch, reporting conflicts and file changes.",
            true,
            json!({
                "type": "object",
                "properties": {
                    "project_id": { "type": "string" },
                    "heads": { "type": "array", "items": { "type": "string" }, "description": "Branches to merge in" },
                    "base": { "type": "string", "description": "Target branch to merge into" }
                },
                "required": ["project_id", "heads", "base"]
            }),
        ),
        tool(
            "merge_branches",
            "Merge one or more source branches into a target base branch.",
            false,
            json!({
                "type": "object",
                "properties": {
                    "project_id": { "type": "string" },
                    "heads": { "type": "array", "items": { "type": "string" } },
                    "base": { "type": "string" },
                    "message": { "type": "string" },
                    "archive": { "type": "boolean", "description": "Archive merged source branches afterward" }
                },
                "required": ["project_id", "heads", "base"]
            }),
        ),
        tool(
            "archive_branch",
            "Archive or unarchive one or more branches in a project.",
            false,
            json!({
                "type": "object",
                "properties": {
                    "project_id": { "type": "string" },
                    "branches": { "type": "array", "items": { "type": "string" } },
                    "archived": { "type": "boolean", "default": true }
                },
                "required": ["project_id", "branches"]
            }),
        ),
        tool(
            "delete_branch",
            "Delete one or more branches (or just their node folders) in a project.",
            false,
            json!({
                "type": "object",
                "properties": {
                    "project_id": { "type": "string" },
                    "branches": { "type": "array", "items": { "type": "string" } },
                    "what": { "type": "string", "enum": ["branch", "folders"], "default": "branch" },
                    "origin": { "type": "boolean", "default": false },
                    "chats": { "type": "boolean", "default": false },
                    "force": { "type": "boolean", "default": false }
                },
                "required": ["project_id", "branches"]
            }),
        ),
        // ---- Chats & Tasks ----
        tool(
            "list_chats",
            "List chats (blocks) in a project, optionally filtered by branch.",
            true,
            json!({
                "type": "object",
                "properties": {
                    "project_id": { "type": "string" },
                    "branch": { "type": "string" },
                    "cursor": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200 }
                },
                "required": ["project_id"]
            }),
        ),
        tool(
            "get_chat",
            "Get full status and metadata of a chat (block), including lease, workspace, PR, live stream state, ports, and background commands.",
            true,
            json!({
                "type": "object",
                "properties": { "chat_id": { "type": "string", "description": "Chat/Block UUID" } },
                "required": ["chat_id"]
            }),
        ),
        tool(
            "get_chat_events",
            "Read conversation events (prompts, agent messages, tool calls, approvals, questions) for a chat.",
            true,
            json!({
                "type": "object",
                "properties": {
                    "chat_id": { "type": "string" },
                    "after_seq": { "type": "integer", "minimum": 0 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 1000 }
                },
                "required": ["chat_id"]
            }),
        ),
        tool(
            "create_chat",
            "Start a new agent chat or automated task on a branch in a Turnout project.",
            false,
            json!({
                "type": "object",
                "properties": {
                    "project_id": { "type": "string" },
                    "title": { "type": "string" },
                    "branch": { "type": "string" },
                    "parent_branch": { "type": "string" },
                    "prompt": { "type": "string" },
                    "harness": {
                        "type": "string",
                        "enum": harnesses,
                        "default": HarnessKind::ClaudeCode.as_str()
                    },
                    "permission_mode": { "type": "string", "enum": permission_modes },
                    "model": { "type": "string" },
                    "effort": { "type": "string", "enum": efforts },
                    "step": { "type": "string", "enum": steps },
                    "step_input": { "type": "object" },
                    "task": {
                        "type": "object",
                        "description": "Make this chat an automated check/review loop task",
                        "properties": {
                            "goal": { "type": "string" },
                            "review": { "type": "boolean", "default": false },
                            "limit": { "type": "integer", "minimum": 1, "maximum": 10, "default": 3 }
                        },
                        "required": ["goal"]
                    },
                    "target_node_id": { "type": "string" },
                    "sandbox_backend_id": { "type": "string" },
                    "use_browser": { "type": "boolean" },
                    "desktop_mode": { "type": "string", "enum": ["off", "isolated", "host"] },
                    "attachments": { "type": "array", "items": { "type": "string" } },
                    "depends_on": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "block_id": { "type": "string" },
                                "require_approval": { "type": "boolean" }
                            },
                            "required": ["block_id", "require_approval"]
                        }
                    }
                },
                "required": ["project_id", "title", "branch"]
            }),
        ),
        tool(
            "send_message",
            "Send a follow-up prompt/message to an existing chat (resumes it if completed).",
            false,
            json!({
                "type": "object",
                "properties": {
                    "chat_id": { "type": "string" },
                    "text": { "type": "string" },
                    "attachments": { "type": "array", "items": { "type": "string" } },
                    "step": { "type": "string", "enum": steps },
                    "step_input": { "type": "object" }
                },
                "required": ["chat_id", "text"]
            }),
        ),
        tool(
            "stop_chat",
            "Cancel/stop a running or queued chat.",
            false,
            json!({
                "type": "object",
                "properties": { "chat_id": { "type": "string" } },
                "required": ["chat_id"]
            }),
        ),
        tool(
            "retry_chat",
            "Run or retry a planned, failed, or canceled chat.",
            false,
            json!({
                "type": "object",
                "properties": { "chat_id": { "type": "string" } },
                "required": ["chat_id"]
            }),
        ),
        tool(
            "approve_or_reject",
            "Approve or reject a pending permission/approval request on a chat.",
            false,
            json!({
                "type": "object",
                "properties": {
                    "chat_id": { "type": "string" },
                    "approve": { "type": "boolean" },
                    "request_id": { "type": "string" },
                    "choice": { "type": "string" }
                },
                "required": ["chat_id", "approve"]
            }),
        ),
        tool(
            "answer_question",
            "Answer a pending agent question card on a chat.",
            false,
            json!({
                "type": "object",
                "properties": {
                    "chat_id": { "type": "string" },
                    "request_id": { "type": "string" },
                    "answer": {
                        "type": "object",
                        "properties": {
                            "action": { "type": "string", "enum": ["accept", "decline", "cancel"] },
                            "values": { "type": "object" }
                        },
                        "required": ["action"]
                    }
                },
                "required": ["chat_id", "request_id", "answer"]
            }),
        ),
        tool(
            "move_chat",
            "Move a chat to another branch, node, or sandbox provider.",
            false,
            json!({
                "type": "object",
                "properties": {
                    "chat_id": { "type": "string" },
                    "branch": { "type": "string" },
                    "new_from": { "type": "string" },
                    "with_changes": { "type": "boolean", "default": false },
                    "node_id": { "type": "string" },
                    "sandbox_backend_id": { "type": "string" }
                },
                "required": ["chat_id"]
            }),
        ),
        tool(
            "rewind_chat",
            "Rewind a chat back to an earlier user message (optionally replacing its text and/or restoring files).",
            false,
            json!({
                "type": "object",
                "properties": {
                    "chat_id": { "type": "string" },
                    "event_id": { "type": "string" },
                    "text": { "type": "string" },
                    "restore_files": { "type": "boolean", "default": false }
                },
                "required": ["chat_id", "event_id"]
            }),
        ),
        tool(
            "rename_chat",
            "Rename a chat or update its pinned status.",
            false,
            json!({
                "type": "object",
                "properties": {
                    "chat_id": { "type": "string" },
                    "title": { "type": "string" },
                    "pinned": { "type": "boolean" }
                },
                "required": ["chat_id"]
            }),
        ),
        // ---- Nodes & Sandboxes ----
        tool(
            "list_nodes",
            "List all Turnout compute nodes (computers and sandboxes) owned by the authenticated user.",
            true,
            json!({ "type": "object", "properties": {} }),
        ),
        tool(
            "list_sandbox_backends",
            "List all sandbox backends (Incus, Docker/Podman, Tart) available to the authenticated user.",
            true,
            json!({ "type": "object", "properties": {} }),
        ),
        tool(
            "start_sandbox",
            "Start a stopped sandbox node.",
            false,
            json!({
                "type": "object",
                "properties": { "node_id": { "type": "string" } },
                "required": ["node_id"]
            }),
        ),
        tool(
            "stop_sandbox",
            "Stop a running sandbox node.",
            false,
            json!({
                "type": "object",
                "properties": { "node_id": { "type": "string" } },
                "required": ["node_id"]
            }),
        ),
        // ---- Artifacts, Apps, Terminals, Code Graph ----
        tool(
            "list_artifacts",
            "List all shared artifacts in a project.",
            true,
            json!({
                "type": "object",
                "properties": { "project_id": { "type": "string" } },
                "required": ["project_id"]
            }),
        ),
        tool(
            "read_artifact",
            "Read a project artifact by path (returns UTF-8 text or base64 for binary files).",
            true,
            json!({
                "type": "object",
                "properties": {
                    "project_id": { "type": "string" },
                    "path": { "type": "string" }
                },
                "required": ["project_id", "path"]
            }),
        ),
        tool(
            "write_artifact",
            "Create or update a UTF-8 text artifact in a project.",
            false,
            json!({
                "type": "object",
                "properties": {
                    "project_id": { "type": "string" },
                    "path": { "type": "string" },
                    "content": { "type": "string" },
                    "base": { "type": "string", "description": "Optional optimistic-lock BLAKE3 hash" }
                },
                "required": ["project_id", "path", "content"]
            }),
        ),
        tool(
            "list_apps",
            "List configured `.turnout.toml` commands, running app instances, and open ports for a project.",
            true,
            json!({
                "type": "object",
                "properties": {
                    "project_id": { "type": "string" },
                    "branches": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["project_id"]
            }),
        ),
        tool(
            "start_app",
            "Start a named command from `.turnout.toml` on a project branch.",
            false,
            json!({
                "type": "object",
                "properties": {
                    "project_id": { "type": "string" },
                    "branch": { "type": "string" },
                    "command": { "type": "string" },
                    "node_id": { "type": "string" },
                    "move_branch": { "type": "boolean", "default": false }
                },
                "required": ["project_id", "branch", "command"]
            }),
        ),
        tool(
            "stop_app",
            "Stop (and optionally forget) a running app instance by run ID.",
            false,
            json!({
                "type": "object",
                "properties": {
                    "run_id": { "type": "string" },
                    "forget": { "type": "boolean", "default": false }
                },
                "required": ["run_id"]
            }),
        ),
        tool(
            "get_app_logs",
            "Fetch recent stdout/stderr output of an app run.",
            true,
            json!({
                "type": "object",
                "properties": { "run_id": { "type": "string" } },
                "required": ["run_id"]
            }),
        ),
        tool(
            "list_terminals",
            "List open terminals on a project branch.",
            true,
            json!({
                "type": "object",
                "properties": {
                    "project_id": { "type": "string" },
                    "branch": { "type": "string" }
                },
                "required": ["project_id", "branch"]
            }),
        ),
        tool(
            "codegraph_query",
            "Query a project's native Code Graph (explore, impact, callers, callees, path, search, symbol) when Code Graph is enabled.",
            true,
            json!({
                "type": "object",
                "properties": {
                    "project_id": { "type": "string" },
                    "kind": { "type": "string", "enum": ["explore", "impact", "callers", "callees", "path", "search", "symbol"] },
                    "query": { "type": "string" },
                    "target": { "type": "string" },
                    "branch": { "type": "string" },
                    "symbol_kind": { "type": "string" },
                    "max_depth": { "type": "integer", "minimum": 1, "maximum": 8 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100 },
                    "budget_chars": { "type": "integer", "minimum": 500 },
                    "include_uncommitted": { "type": "boolean", "default": true }
                },
                "required": ["project_id", "kind", "query"]
            }),
        ),
    ]
}

// ---------------------------------------------------------------------------------------
// Argument structs
// ---------------------------------------------------------------------------------------

#[derive(Deserialize)]
struct ProjectIdArg {
    project_id: ProjectId,
}

#[derive(Deserialize)]
struct UpdateProjectArg {
    project_id: ProjectId,
    #[serde(flatten)]
    req: UpdateProjectRequest,
}

#[derive(Deserialize)]
struct CommitsArg {
    project_id: ProjectId,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    version: CodeVersion,
    #[serde(default)]
    skip: Option<u32>,
    #[serde(default)]
    limit: Option<u32>,
}

#[derive(Deserialize)]
struct CreateBranchArg {
    project_id: ProjectId,
    name: String,
    from: String,
}

#[derive(Deserialize)]
struct CodeTreeArg {
    project_id: ProjectId,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    version: CodeVersion,
    #[serde(default)]
    commit: Option<String>,
}

#[derive(Deserialize)]
struct ReadFileArg {
    project_id: ProjectId,
    path: String,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    version: CodeVersion,
    #[serde(default)]
    commit: Option<String>,
}

#[derive(Deserialize)]
struct DiffArg {
    project_id: ProjectId,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    commit: Option<String>,
    #[serde(default)]
    path: Option<String>,
}

#[derive(Deserialize)]
struct CommitArg {
    project_id: ProjectId,
    branch: String,
    message: String,
    #[serde(default)]
    push: bool,
}

#[derive(Deserialize)]
struct PushBranchArg {
    project_id: ProjectId,
    branch: String,
}

#[derive(Deserialize)]
struct PullBranchArg {
    project_id: ProjectId,
    branch: String,
    #[serde(default)]
    way: Option<BringIn>,
}

#[derive(Deserialize)]
struct MergePreviewArg {
    project_id: ProjectId,
    heads: Vec<String>,
    base: String,
}

#[derive(Deserialize)]
struct MergeBranchesArg {
    project_id: ProjectId,
    heads: Vec<String>,
    base: String,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    archive: bool,
}

#[derive(Deserialize)]
struct ArchiveBranchArg {
    project_id: ProjectId,
    branches: Vec<String>,
    #[serde(default = "default_true")]
    archived: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
struct DeleteBranchArg {
    project_id: ProjectId,
    branches: Vec<String>,
    #[serde(default = "default_delete_what")]
    what: DeleteWhat,
    #[serde(default)]
    origin: bool,
    #[serde(default)]
    chats: bool,
    #[serde(default)]
    force: bool,
}

fn default_delete_what() -> DeleteWhat {
    DeleteWhat::Branch
}

#[derive(Deserialize)]
struct ListChatsArg {
    project_id: ProjectId,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    cursor: Option<BlockId>,
    #[serde(default)]
    limit: Option<i64>,
}

#[derive(Deserialize)]
struct ChatIdArg {
    chat_id: BlockId,
}

#[derive(Deserialize)]
struct ChatEventsArg {
    chat_id: BlockId,
    #[serde(default)]
    after_seq: Option<i64>,
    #[serde(default)]
    limit: Option<i64>,
}

#[derive(Deserialize)]
struct TaskArg {
    goal: String,
    #[serde(default)]
    review: bool,
    #[serde(default = "default_task_limit")]
    limit: u32,
}

fn default_task_limit() -> u32 {
    turnout_protocol::tasks::DEFAULT_LIMIT
}

fn default_harness() -> HarnessKind {
    HarnessKind::ClaudeCode
}

#[derive(Deserialize)]
struct CreateChatArg {
    project_id: ProjectId,
    title: String,
    branch: String,
    #[serde(default)]
    parent_branch: Option<String>,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default = "default_harness")]
    harness: HarnessKind,
    #[serde(default)]
    permission_mode: Option<PermissionMode>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<Effort>,
    #[serde(default)]
    step: Option<StepKind>,
    #[serde(default)]
    step_input: Option<StepInput>,
    #[serde(default)]
    task: Option<TaskArg>,
    #[serde(default)]
    target_node_id: Option<NodeId>,
    #[serde(default)]
    sandbox_backend_id: Option<String>,
    #[serde(default)]
    use_browser: Option<bool>,
    #[serde(default)]
    desktop_mode: Option<DesktopMode>,
    #[serde(default)]
    attachments: Vec<String>,
    #[serde(default)]
    depends_on: Vec<DependsOn>,
}

#[derive(Deserialize)]
struct SendMessageArg {
    chat_id: BlockId,
    text: String,
    #[serde(default)]
    attachments: Vec<String>,
    #[serde(default)]
    step: Option<StepKind>,
    #[serde(default)]
    step_input: Option<StepInput>,
}

#[derive(Deserialize)]
struct ApproveRejectArg {
    chat_id: BlockId,
    approve: bool,
    #[serde(default)]
    request_id: Option<String>,
    #[serde(default)]
    choice: Option<String>,
}

#[derive(Deserialize)]
struct AnswerQuestionArg {
    chat_id: BlockId,
    request_id: String,
    answer: Answer,
}

#[derive(Deserialize)]
struct MoveChatArg {
    chat_id: BlockId,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    new_from: Option<String>,
    #[serde(default)]
    with_changes: bool,
    #[serde(default)]
    node_id: Option<NodeId>,
    #[serde(default)]
    sandbox_backend_id: Option<String>,
}

#[derive(Deserialize)]
struct RewindChatArg {
    chat_id: BlockId,
    event_id: SessionEventId,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    restore_files: bool,
}

#[derive(Deserialize)]
struct RenameChatArg {
    chat_id: BlockId,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    pinned: Option<bool>,
}

#[derive(Deserialize)]
struct NodeIdArg {
    node_id: NodeId,
}

#[derive(Deserialize)]
struct ReadArtifactArg {
    project_id: ProjectId,
    path: String,
}

#[derive(Deserialize)]
struct WriteArtifactArg {
    project_id: ProjectId,
    path: String,
    content: String,
    #[serde(default)]
    base: Option<String>,
}

#[derive(Deserialize)]
struct ListAppsArg {
    project_id: ProjectId,
    #[serde(default)]
    branches: Vec<String>,
}

#[derive(Deserialize)]
struct StartAppArg {
    project_id: ProjectId,
    branch: String,
    command: String,
    #[serde(default)]
    node_id: Option<NodeId>,
    #[serde(default)]
    move_branch: bool,
}

#[derive(Deserialize)]
struct StopAppArg {
    run_id: RunId,
    #[serde(default)]
    forget: bool,
}

#[derive(Deserialize)]
struct RunIdArg {
    run_id: RunId,
}

#[derive(Deserialize)]
struct ListTerminalsArg {
    project_id: ProjectId,
    branch: String,
}

#[derive(Deserialize)]
struct CodeGraphQueryArg {
    project_id: ProjectId,
    #[serde(flatten)]
    req: CodeGraphQueryRequest,
}

// ---------------------------------------------------------------------------------------
// Dispatcher
// ---------------------------------------------------------------------------------------

pub async fn call_tool(
    state: &AppState,
    sched: &Arc<Scheduler>,
    auth: &McpAuth,
    name: &str,
    args: Value,
) -> Result<Value, ToolCallError> {
    let uid = auth.user.user_id;

    match name {
        // ---- Projects ----
        "list_projects" => {
            let mut all = db::projects::list_for_user(&state.db, uid).await?;
            forge::annotate(state, uid, &mut all).await?;
            to_val(all)
        }
        "get_project" => {
            let a: ProjectIdArg = parse_args(args)?;
            let p = owned_project(state, uid, a.project_id).await?;
            to_val(p)
        }
        "create_project" => {
            require_write(auth, name)?;
            let req: CreateProjectRequest = parse_args(args)?;
            let p =
                api_projects::create_inner(state, sched, uid, auth.user.is_admin(), req).await?;
            to_val(p)
        }
        "update_project" => {
            require_write(auth, name)?;
            let a: UpdateProjectArg = parse_args(args)?;
            let p = api_projects::update_inner(
                state,
                uid,
                auth.user.is_admin(),
                &a.project_id.to_string(),
                a.req,
            )
            .await?;
            to_val(p)
        }

        // ---- Branches & Git ----
        "list_branches" => {
            let a: ProjectIdArg = parse_args(args)?;
            let p = owned_project(state, uid, a.project_id).await?;
            let g = branches::graph(state, &p).await?;
            to_val(g)
        }
        "get_commits" => {
            let a: CommitsArg = parse_args(args)?;
            let p = owned_project(state, uid, a.project_id).await?;
            let q = CodeQuery {
                branch: a.branch,
                version: a.version,
                skip: a.skip,
                limit: a.limit,
                ..Default::default()
            };
            to_val(code::commits(state, p.id, &q).await?)
        }
        "create_branch" => {
            require_write(auth, name)?;
            let a: CreateBranchArg = parse_args(args)?;
            let p = owned_project(state, uid, a.project_id).await?;
            sched.create_branch(&p, &a.name, &a.from).await?;
            let lanes = branches::graph(state, &p).await?.lanes;
            let lane = lanes
                .into_iter()
                .find(|l| l.branch == a.name.trim())
                .ok_or_else(|| ToolCallError::Execution(format!("branch {} not found", a.name)))?;
            to_val(lane)
        }
        "get_code_tree" => {
            let a: CodeTreeArg = parse_args(args)?;
            let p = owned_project(state, uid, a.project_id).await?;
            let q = CodeQuery {
                branch: a.branch,
                version: a.version,
                commit: a.commit,
                ..Default::default()
            };
            to_val(code::tree(state, p.id, &q).await?)
        }
        "read_file" => {
            let a: ReadFileArg = parse_args(args)?;
            let p = owned_project(state, uid, a.project_id).await?;
            let q = CodeQuery {
                branch: a.branch,
                version: a.version,
                commit: a.commit,
                path: Some(a.path),
                ..Default::default()
            };
            to_val(code::file(state, p.id, &q).await?)
        }
        "get_diff" => {
            let a: DiffArg = parse_args(args)?;
            let p = owned_project(state, uid, a.project_id).await?;
            let q = CodeQuery {
                branch: a.branch,
                commit: a.commit,
                path: a.path,
                ..Default::default()
            };
            to_val(code::diff(state, p.id, &q).await?)
        }
        "commit_changes" => {
            require_write(auth, name)?;
            let a: CommitArg = parse_args(args)?;
            let p = owned_project(state, uid, a.project_id).await?;
            let req = CommitRequest {
                branch: a.branch,
                message: a.message,
                push: a.push,
            };
            to_val(sched.commit_code(p.id, req).await?)
        }
        "push_branch" => {
            require_write(auth, name)?;
            let a: PushBranchArg = parse_args(args)?;
            let p = owned_project(state, uid, a.project_id).await?;
            to_val(api_projects::push_branch(state, p.id, &a.branch).await?)
        }
        "pull_branch" => {
            require_write(auth, name)?;
            let a: PullBranchArg = parse_args(args)?;
            let p = owned_project(state, uid, a.project_id).await?;
            let req = PullBranchRequest {
                branch: a.branch,
                way: a.way,
                reconcile: None,
            };
            to_val(sched.pull_branch(p.id, req).await?)
        }
        "merge_preview" => {
            let a: MergePreviewArg = parse_args(args)?;
            let p = owned_project(state, uid, a.project_id).await?;
            let req = MergePreviewRequest {
                heads: a.heads,
                base: a.base,
            };
            to_val(sched.merge_preview(p.id, req).await?)
        }
        "merge_branches" => {
            require_write(auth, name)?;
            let a: MergeBranchesArg = parse_args(args)?;
            let p = owned_project(state, uid, a.project_id).await?;
            let req = MergeBranchesRequest {
                heads: a.heads,
                base: a.base,
                message: a.message,
                reconcile: None,
                archive: a.archive,
            };
            to_val(sched.merge_branches(p.id, req).await?)
        }
        "archive_branch" => {
            require_write(auth, name)?;
            let a: ArchiveBranchArg = parse_args(args)?;
            let p = owned_project(state, uid, a.project_id).await?;
            sched
                .archive_branches(p.id, &a.branches, a.archived)
                .await?;
            Ok(json!({ "ok": true, "branches": a.branches, "archived": a.archived }))
        }
        "delete_branch" => {
            require_write(auth, name)?;
            let a: DeleteBranchArg = parse_args(args)?;
            let p = owned_project(state, uid, a.project_id).await?;
            let req = DeleteBranchesRequest {
                branches: a.branches,
                what: a.what,
                origin: a.origin,
                chats: a.chats,
                force: a.force,
            };
            to_val(sched.delete_branches(&p, req).await?)
        }

        // ---- Chats & Tasks ----
        "list_chats" => {
            let a: ListChatsArg = parse_args(args)?;
            let p = owned_project(state, uid, a.project_id).await?;
            if let Some(branch) = a.branch.as_deref().map(str::trim).filter(|b| !b.is_empty()) {
                let items = db::blocks::list_for_branch(&state.db, p.id, branch).await?;
                to_val(Page {
                    items,
                    next_cursor: None,
                })
            } else {
                let limit = a.limit.unwrap_or(50).clamp(1, 200);
                let mut items = db::blocks::list_page(&state.db, p.id, a.cursor, limit + 1).await?;
                let next_cursor = if items.len() as i64 > limit {
                    items.truncate(limit as usize);
                    items.last().map(|b| b.id.to_string())
                } else {
                    None
                };
                to_val(Page { items, next_cursor })
            }
        }
        "get_chat" => {
            let a: ChatIdArg = parse_args(args)?;
            let b = owned_block(state, uid, a.chat_id).await?;
            let db = &state.db;
            let dependencies = db::blocks::deps_touching(db, b.id).await?;
            let lease = db::leases::get(db, b.project_id, &b.branch).await?;
            let workspace = match b.target_node_id {
                Some(n) => db::workspaces::get(db, n, b.project_id, &b.branch).await?,
                None => db::workspaces::latest_for_branch(db, b.project_id, &b.branch).await?,
            };
            let pr = db::prs::for_branch(db, b.project_id, &b.branch).await?;
            to_val(BlockDetail {
                live: state.live.of(b.id),
                browser: state.browsers.of(b.id),
                desktop: state.desktops.of(b.id),
                ports: state.ports.of(b.id),
                bg_commands: state.bg.of(b.id),
                pins: db::pins::list(db, b.id).await?,
                block: b,
                dependencies,
                lease,
                workspace,
                pr,
            })
        }
        "get_chat_events" => {
            let a: ChatEventsArg = parse_args(args)?;
            let b = owned_block(state, uid, a.chat_id).await?;
            let limit = a.limit.unwrap_or(200).clamp(1, 1000);
            to_val(db::events::list(&state.db, b.id, a.after_seq.unwrap_or(0), limit).await?)
        }
        "create_chat" => {
            require_write(auth, name)?;
            let a: CreateChatArg = parse_args(args)?;
            let p = owned_project(state, uid, a.project_id).await?;
            if let Some(nid) = a.target_node_id {
                ensure_node_owned(state, uid, nid).await?;
            }
            if let Some(ref bid) = a.sandbox_backend_id {
                sched.ensure_backend_owned(uid, bid).await?;
            }
            let task = a.task.map(|t| TaskSpec {
                goal: t.goal,
                review: t.review,
                limit: t.limit.clamp(1, turnout_protocol::tasks::MAX_LIMIT),
            });
            let step_input =
                (a.step.is_some() || task.is_some()).then(|| a.step_input.unwrap_or_default());
            let b = sched
                .create_block(NewBlock {
                    project_id: p.id,
                    title: a.title,
                    branch: a.branch.trim().to_owned(),
                    parent_branch: a
                        .parent_branch
                        .map(|b| b.trim().to_owned())
                        .filter(|b| !b.is_empty()),
                    harness: a.harness,
                    permission_mode: a.permission_mode,
                    model: a.model,
                    effort: a.effort,
                    use_browser: a.use_browser,
                    desktop_mode: a.desktop_mode,
                    target_node_id: a.target_node_id,
                    sandbox_backend_id: a.sandbox_backend_id,
                    prompt: a.prompt,
                    attachments: a.attachments,
                    step: a.step,
                    step_input,
                    task,
                    reviews: None,
                    depends_on: a.depends_on,
                    title_source: TitleSource::Prompt,
                    submit: true,
                })
                .await?;
            to_val(b)
        }
        "send_message" => {
            require_write(auth, name)?;
            let a: SendMessageArg = parse_args(args)?;
            let b = owned_block(state, uid, a.chat_id).await?;
            let step_input = a.step.map(|_| a.step_input.unwrap_or_default());
            to_val(
                sched
                    .prompt_step(b.id, a.text, a.attachments, a.step, step_input)
                    .await?,
            )
        }
        "stop_chat" => {
            require_write(auth, name)?;
            let a: ChatIdArg = parse_args(args)?;
            let b = owned_block(state, uid, a.chat_id).await?;
            to_val(sched.cancel(b.id).await?)
        }
        "retry_chat" => {
            require_write(auth, name)?;
            let a: ChatIdArg = parse_args(args)?;
            let b = owned_block(state, uid, a.chat_id).await?;
            to_val(sched.run(b.id).await?)
        }
        "approve_or_reject" => {
            require_write(auth, name)?;
            let a: ApproveRejectArg = parse_args(args)?;
            let b = owned_block(state, uid, a.chat_id).await?;
            let out = if a.approve {
                sched.approve(b.id, a.request_id, a.choice).await?
            } else {
                sched.reject(b.id, a.request_id).await?
            };
            to_val(out)
        }
        "answer_question" => {
            require_write(auth, name)?;
            let a: AnswerQuestionArg = parse_args(args)?;
            let b = owned_block(state, uid, a.chat_id).await?;
            to_val(
                sched
                    .answer(
                        b.id,
                        AnswerQuestion {
                            request_id: a.request_id,
                            answer: a.answer,
                        },
                    )
                    .await?,
            )
        }
        "move_chat" => {
            require_write(auth, name)?;
            let a: MoveChatArg = parse_args(args)?;
            let b = owned_block(state, uid, a.chat_id).await?;
            if let Some(nid) = a.node_id {
                ensure_node_owned(state, uid, nid).await?;
            }
            if let Some(ref bid) = a.sandbox_backend_id {
                sched.ensure_backend_owned(uid, bid).await?;
            }
            to_val(
                sched
                    .move_chat(
                        b.id,
                        MoveChat {
                            branch: a.branch,
                            new_from: a.new_from,
                            with_changes: a.with_changes,
                            node_id: a.node_id,
                            sandbox_backend_id: a.sandbox_backend_id,
                        },
                    )
                    .await?,
            )
        }
        "rewind_chat" => {
            require_write(auth, name)?;
            let a: RewindChatArg = parse_args(args)?;
            let b = owned_block(state, uid, a.chat_id).await?;
            let req = RewindRequest {
                event_id: a.event_id,
                text: a.text,
                attachments: vec![],
                step: None,
                step_input: None,
                restore_files: a.restore_files,
            };
            to_val(sched.rewind(b.id, req).await?)
        }
        "rename_chat" => {
            require_write(auth, name)?;
            let a: RenameChatArg = parse_args(args)?;
            let b = owned_block(state, uid, a.chat_id).await?;
            let req = UpdateBlockRequest {
                title: a.title,
                pinned: a.pinned,
                ..Default::default()
            };
            to_val(sched.update(b.id, req).await?)
        }

        // ---- Nodes & Sandboxes ----
        "list_nodes" => to_val(db::nodes::list_for_user(&state.db, uid).await?),
        "list_sandbox_backends" => to_val(sched.sandbox_backends_for(uid).await?),
        "start_sandbox" => {
            require_write(auth, name)?;
            let a: NodeIdArg = parse_args(args)?;
            ensure_node_owned(state, uid, a.node_id).await?;
            to_val(sched.start_sandbox(a.node_id).await?)
        }
        "stop_sandbox" => {
            require_write(auth, name)?;
            let a: NodeIdArg = parse_args(args)?;
            ensure_node_owned(state, uid, a.node_id).await?;
            to_val(sched.stop_sandbox(a.node_id).await?)
        }

        // ---- Artifacts, Apps, Terminals, Code Graph ----
        "list_artifacts" => {
            let a: ProjectIdArg = parse_args(args)?;
            let p = owned_project(state, uid, a.project_id).await?;
            to_val(artifacts::list(state, p.id).await?)
        }
        "read_artifact" => {
            let a: ReadArtifactArg = parse_args(args)?;
            let p = owned_project(state, uid, a.project_id).await?;
            let (art, bytes) = artifacts::read(state, p.id, &a.path).await?;
            match String::from_utf8(bytes) {
                Ok(text) => Ok(json!({ "artifact": art, "text": text })),
                Err(e) => Ok(json!({
                    "artifact": art,
                    "encoding": "base64",
                    "data_base64": B64_STD.encode(e.into_bytes()),
                })),
            }
        }
        "write_artifact" => {
            require_write(auth, name)?;
            let a: WriteArtifactArg = parse_args(args)?;
            let p = owned_project(state, uid, a.project_id).await?;
            let base: Option<BlobHash> = a
                .base
                .filter(|b| !b.is_empty())
                .map(|b| b.parse())
                .transpose()
                .map_err(|_| ToolCallError::Execution("base is not a valid BLAKE3 hash".into()))?;
            to_val(
                sched
                    .put_artifact(p.id, &a.path, base, a.content.as_bytes())
                    .await?,
            )
        }
        "list_apps" => {
            let a: ListAppsArg = parse_args(args)?;
            let p = owned_project(state, uid, a.project_id).await?;
            to_val(apps::project_apps(state, p.id, &p.default_branch, &a.branches).await?)
        }
        "start_app" => {
            require_write(auth, name)?;
            let a: StartAppArg = parse_args(args)?;
            let p = owned_project(state, uid, a.project_id).await?;
            if let Some(nid) = a.node_id {
                ensure_node_owned(state, uid, nid).await?;
            }
            let req = StartAppRequest {
                branch: a.branch,
                command: a.command,
                node_id: a.node_id,
                move_branch: a.move_branch,
            };
            to_val(sched.start_app(p.id, req).await?)
        }
        "stop_app" => {
            require_write(auth, name)?;
            let a: StopAppArg = parse_args(args)?;
            let run = state.apps.get(a.run_id).ok_or_else(|| {
                ToolCallError::Execution(format!("app run {} not found", a.run_id))
            })?;
            if !db::projects::is_owned(&state.db, run.project_id, uid).await? {
                return Err(ToolCallError::Execution(format!(
                    "app run {} not found",
                    a.run_id
                )));
            }
            to_val(sched.stop_app(a.run_id, a.forget).await?)
        }
        "get_app_logs" => {
            let a: RunIdArg = parse_args(args)?;
            let run = state.apps.get(a.run_id).ok_or_else(|| {
                ToolCallError::Execution(format!("app run {} not found", a.run_id))
            })?;
            if !db::projects::is_owned(&state.db, run.project_id, uid).await? {
                return Err(ToolCallError::Execution(format!(
                    "app run {} not found",
                    a.run_id
                )));
            }
            let out = state.apps.output_of(a.run_id).ok_or_else(|| {
                ToolCallError::Execution(format!("app run {} not found", a.run_id))
            })?;
            to_val(out)
        }
        "list_terminals" => {
            let a: ListTerminalsArg = parse_args(args)?;
            let p = owned_project(state, uid, a.project_id).await?;
            to_val(sched.branch_terminals(p.id, a.branch.trim()).await?)
        }
        "codegraph_query" => {
            let a: CodeGraphQueryArg = parse_args(args)?;
            let p = owned_project(state, uid, a.project_id).await?;
            to_val(state.codegraph.query_project(state, p.id, &a.req).await?)
        }

        other => Err(ToolCallError::UnknownTool(other.to_owned())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use turnout_protocol::{codegraph::CodeGraphQueryKind, questions::AnswerAction};

    #[test]
    fn advertised_schema_enums_parse_cleanly() {
        let defs = tool_definitions();
        let find_prop = |tool_name: &str, prop: &str| -> Vec<String> {
            let tool = defs
                .iter()
                .find(|t| t["name"].as_str() == Some(tool_name))
                .unwrap_or_else(|| panic!("missing tool {tool_name}"));
            tool["inputSchema"]["properties"][prop]["enum"]
                .as_array()
                .unwrap_or_else(|| panic!("missing enum for {tool_name}.{prop}"))
                .iter()
                .map(|v| v.as_str().unwrap().to_owned())
                .collect()
        };

        let harnesses = find_prop("create_chat", "harness");
        assert_eq!(harnesses.len(), HarnessKind::ALL.len());
        for h in &harnesses {
            let parsed: HarnessKind = serde_json::from_value(json!(h))
                .unwrap_or_else(|e| panic!("harness {h:?} failed to parse: {e}"));
            assert_eq!(parsed.as_str(), h);
        }

        let perms = find_prop("create_chat", "permission_mode");
        assert_eq!(perms.len(), PermissionMode::ALL.len());
        for p in &perms {
            let parsed: PermissionMode = serde_json::from_value(json!(p))
                .unwrap_or_else(|e| panic!("permission_mode {p:?} failed to parse: {e}"));
            assert_eq!(parsed.as_str(), p);
        }

        let efforts = find_prop("create_chat", "effort");
        assert_eq!(efforts.len(), Effort::ALL.len());
        for ef in &efforts {
            let parsed: Effort = serde_json::from_value(json!(ef))
                .unwrap_or_else(|e| panic!("effort {ef:?} failed to parse: {e}"));
            assert_eq!(parsed.as_str(), ef);
        }

        for tool_name in ["create_chat", "send_message"] {
            let steps = find_prop(tool_name, "step");
            assert_eq!(steps.len(), StepKind::ALL.len());
            for s in &steps {
                let parsed: StepKind = serde_json::from_value(json!(s))
                    .unwrap_or_else(|e| panic!("step {s:?} in {tool_name} failed to parse: {e}"));
                assert_eq!(parsed.as_str(), s);
            }
        }

        for v in find_prop("get_code_tree", "version") {
            let _: CodeVersion = serde_json::from_value(json!(v)).unwrap();
        }
        for w in find_prop("pull_branch", "way") {
            let _: BringIn = serde_json::from_value(json!(w)).unwrap();
        }
        for w in find_prop("delete_branch", "what") {
            let _: DeleteWhat = serde_json::from_value(json!(w)).unwrap();
        }
        for k in find_prop("codegraph_query", "kind") {
            let _: CodeGraphQueryKind = serde_json::from_value(json!(k)).unwrap();
        }
        let ans_tool = defs
            .iter()
            .find(|t| t["name"].as_str() == Some("answer_question"))
            .unwrap();
        for a in ans_tool["inputSchema"]["properties"]["answer"]["properties"]["action"]["enum"]
            .as_array()
            .unwrap()
        {
            let _: AnswerAction = serde_json::from_value(a.clone()).unwrap();
        }
    }
}
