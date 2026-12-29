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
//! | POST   | `/projects/{project_id}/sync`          | –                    | `ProjectSyncResponse` (pull request sync + `git fetch origin` now) |
//! | PATCH  | `/projects/{project_id}`               | `UpdateProjectRequest` | `Project` (rename, change or remove origin) |
//! | POST   | `/projects/{project_id}/branches/merge/preview` | `MergePreviewRequest` | `Vec<BranchCompare>` (in the order they would go) |
//! | POST   | `/projects/{project_id}/branches/merge` | `MergeBranchesRequest` | `MergeBranchesResponse` (one or several branches into one) |
//! | PUT    | `/projects/{project_id}/branches/archive` | `ArchiveBranchesRequest` | – (204; archive or unarchive branches) |
//! | PUT    | `/projects/{project_id}/branches/follow` | `FollowBaseRequest` | – (204; keep a branch up to date with another) |
//! | GET    | `/projects/{project_id}/code/files`   | `?branch&version\|commit` | `CodeTree` (every file + uncommitted work) |
//! | GET    | `/projects/{project_id}/code/file`    | `… &path`            | `CodeFile`            |
//! | GET    | `/projects/{project_id}/code/commits` | `?branch&version&skip&limit` | `Vec<CommitInfo>` (newest first) |
//! | GET    | `/projects/{project_id}/code/diff`    | `?branch` (uncommitted) or `?commit` | `CodeDiff` |
//! | POST   | `/projects/{project_id}/code/refresh` | `RefreshCodeRequest` | `CodeTree` (asks the node to sync first) |
//! | POST   | `/projects/{project_id}/branches/push` | `PushBranchRequest`  | `PushBranchResponse` (to `origin`; with lease after a rewrite here) |
//! | GET    | `/projects/{project_id}/branches/undo` | `?branch`            | `Vec<UndoPoint>` (newest first) |
//! | POST   | `/projects/{project_id}/branches/undo` | `GoBackRequest`      | `Vec<UndoPoint>` (going back is an undo point too) |
//! | POST   | `/projects/{project_id}/branches/rewritten` | `ResolveRewriteRequest` | `ResolveRewriteResponse` |
//! | GET    | `/projects/{project_id}/graph`         | –                    | `BranchGraph`           |
//! | POST   | `/projects/{project_id}/graph/commits` | `GraphCommitsRequest` | `Vec<LaneCommits>` (commits per lane, newest first) |
//! | GET    | `/projects/{project_id}/blocks`        | `?cursor&limit`      | `Page<Block>`           |
//! | POST   | `/projects/{project_id}/blocks`        | `CreateBlockRequest` | `Block`                 |
//! | GET    | `/projects/{project_id}/prs`           | –                    | `Vec<PullRequest>`      |
//! | POST   | `/projects/{project_id}/prs/action`    | `PrActionRequest`    | `Block`                 |
//! | POST   | `/projects/{project_id}/leases/force-unlock` | `ForceUnlockRequest` | `BranchLease`    |
//! | GET    | `/blocks/{block_id}`                   | –                    | `BlockDetail`           |
//! | PATCH  | `/blocks/{block_id}`                   | `UpdateBlockRequest` | `Block`                 |
//! | POST   | `/blocks/{block_id}/actions`           | `BlockActionRequest` | `Block` (also answers the agent's questions) |
//! | POST   | `/blocks/{block_id}/prompt`            | `PromptRequest`      | `SessionEvent`          |
//! | GET    | `/blocks/{block_id}/events`            | `?after_seq`         | `Vec<SessionEvent>`     |
//! | POST   | `/blocks/{block_id}/rewind`            | `RewindRequest`      | `Block` (edit or delete from an earlier message on) |
//! | GET    | `/blocks/{block_id}/rewind`            | `?event_id`          | `RewindPreview` (what putting the files back undoes) |
//! | POST   | `/blocks/{block_id}/messages/{event_id}/steer` | –            | `SteerResponse` (Send now: into the running turn, or why not) |
//! | PUT/DELETE | `/blocks/{block_id}/pins/{event_id}` | –                  | `Vec<SessionEventId>` (all pins of the chat) |
//! | GET    | `/blocks/{block_id}/media/{hash}`      | –                    | bytes of a file the agent showed (images/audio/video inline, sandboxed; else a download) |
//! | POST   | `/projects/{project_id}/code/edit`     | `OpenEditRequest`    | `EditSession` (409 while a chat works there) |
//! | POST   | `/projects/{project_id}/code/edit/{session_id}` | `SaveFilesRequest` | `SaveFilesResponse` (no changes = keep it open) |
//! | DELETE | `/projects/{project_id}/code/edit/{session_id}` | –           | – (204)                 |
//! | POST   | `/projects/{project_id}/code/commit`   | `CommitRequest`      | `CommitOutcome` (queued while an agent works there) |
//! | DELETE | `/projects/{project_id}/code/commit`   | `?branch`            | – (204; cancels the queued commit) |
//! | POST   | `/projects/{project_id}/code/commit/suggest` | `SuggestCommitRequest` | `CommitSuggestion` |
//! | GET    | `/projects/{project_id}/branches/usage` | –                   | `Vec<BranchUsage>` (disk space, what deleting would lose) |
//! | POST   | `/projects/{project_id}/branches/delete` | `DeleteBranchesRequest` | `DeleteBranchesResponse` |
//! | GET    | `/projects/{project_id}/artifacts`     | –                    | `ArtifactList`          |
//! | GET    | `/projects/{project_id}/artifacts/file` | `?path`             | raw bytes (`ETag` = hash; never runs: `Content-Security-Policy: sandbox`) |
//! | PUT    | `/projects/{project_id}/artifacts/file` | `?path&base` + raw body | `Artifact` (409 `stale` if `base` is not the current hash; no `base` = create or overwrite) |
//! | DELETE | `/projects/{project_id}/artifacts/file` | `?path` (a file, or a folder and all in it) | – (204) |
//! | POST   | `/projects/{project_id}/artifacts/move` | `MoveArtifactRequest` | `ArtifactList`        |
//! | POST   | `/projects/{project_id}/artifacts/view` | –                   | `ArtifactViewUrl`       |
//! | GET    | `/artifacts/view/{token}/{*path}`      | – (no login: the token) | raw bytes, sandboxed, for frames and new tabs |
//! | GET    | `/projects/{project_id}/dashboards`    | –                    | `Vec<Dashboard>` ([`crate::dashboards`]) |
//! | PATCH  | `/projects/{project_id}/dashboards/{name}` | `UpdateDashboardRequest` | `Dashboard` (409 `stale` if what is allowed is not what the user was shown) |
//! | POST   | `/projects/{project_id}/dashboards/{name}/call` | `CallDashboardRequest` | `DashboardResult` (422: what the backend threw) |
//! | POST   | `/projects/{project_id}/dashboards/{name}/view` | –           | `DashboardViewUrl`      |
//! | GET    | `/projects/{project_id}/dashboards/{name}/log` | –            | `Vec<DashboardLogLine>` |
//! | DELETE | `/projects/{project_id}/dashboards/{name}/data` | –           | – (204; its data, not its files) |
//! | GET    | `/dashboards/view/{token}/{*path}`     | – (no login: the token) | the shell (empty path) and the files of `web/`, sandboxed |
//! | GET    | `/projects/{project_id}/apps`          | `?branches=a,b` (more than the usual) | `ProjectApps` (default branch + where something runs or listens: commands, runs, ports) |
//! | POST   | `/projects/{project_id}/apps/runs`     | `StartAppRequest`    | `AppRun` (409 `branch_elsewhere`: it is on another node and `move_branch` is not set) |
//! | POST   | `/apps/runs/{run_id}/stop`             | –                    | `AppRun`                |
//! | POST   | `/apps/runs/{run_id}/restart`          | –                    | `AppRun` (where it runs, as it was started) |
//! | DELETE | `/apps/runs/{run_id}`                  | –                    | – (204; stops it first, then forgets it) |
//! | GET    | `/apps/runs/{run_id}/output`           | –                    | `AppOutput` (the end of what it wrote) |
//! | POST   | `/apps/runs/{run_id}/ports/{port}/stop` | –                   | `AppRun` (what listens there) |
//! | GET    | `/apps/runs/{run_id}/screen`           | `?token`             | WS (`binary`): RFB of a GUI run's Sway screen, for noVNC |
//! | POST   | `/apps/runs/{run_id}/desktop/take`     | `DesktopTakeRequest` | `DesktopState` (interactive control or window focus of a GUI run's screen) |
//! | GET    | `/projects/{project_id}/terminals`     | `?branch`            | `BranchTerminals` (its terminals, the node that has it) |
//! | POST   | `/projects/{project_id}/terminals`     | `OpenTerminalRequest` | `Terminal` (409 `branch_elsewhere`: it is on another node and `move_branch` is not set) |
//! | DELETE | `/terminals/{terminal_id}`             | –                    | – (204; ends its shell and what it started) |
//! | POST   | `/terminals/{terminal_id}/ports/{port}/stop` | –              | `Terminal` (what listens there) |
//! | GET    | `/terminals/{terminal_id}/pty`         | `?cols&rows&token`   | WS: the terminal (binary frames both ways, ring replayed first; text `{"type":"resize",cols,rows}`) |
//! | GET    | `/nodes`                               | –                    | `Vec<Node>`             |
//! | POST   | `/nodes/join-tokens`                   | `CreateJoinTokenRequest` | `JoinTokenResponse` |
//! | GET    | `/nodes/links`                         | –                    | `Vec<NodeLink>` (connected nodes: direct or relayed, rtt) |
//! | POST   | `/nodes/{node_id}/destroy`             | –                    | `Node`                  |
//! | POST   | `/nodes/{node_id}/drain`               | –                    | `Node` (status `draining`: no new placements) |
//! | *      | `/sandbox-backends…`, `/guest/turnoutd` | see [`crate::sandboxes`] | sandbox backends (built-in, connected)       |
//! | GET    | `/nodes/{node_id}/agent-config`        | –                    | `Vec<AgentConfigItem>` (known config files on that node) |
//! | POST   | `/nodes/{node_id}/agent-config/import` | `ImportAgentConfigRequest` | `AgentAccess`     |
//! | GET    | `/agent-access`                        | –                    | `Vec<AgentAccess>` (names only, never values) |
//! | PATCH  | `/agent-access/{harness}`              | `UpdateAgentAccessRequest` | `AgentAccess`     |
//! | GET    | `/agent-access/{harness}/sync`         | –                    | `AgentSyncReport`       |
//! | GET    | `/agent-access/{harness}/entry`        | `?kind=&name=&node_id=` | `AgentEntryContent` (secrets masked) |
//! | GET    | `/usage`                               | `?refresh=1`         | `UsageResponse` ([`crate::usage`]) |
//! | POST   | `/projects/{project_id}/branches`      | `CreateBranchRequest` | `BranchLane`           |
//! | POST   | `/projects/{project_id}/branches/pull` | `PullBranchRequest`  | `MergeBranchesResponse` (rebase or merge) |
//! | POST   | `/projects/{project_id}/branches/restack` | `RestackRequest`  | `MergeBranchesResponse` (onto where its parent went) |
//! | GET    | `/harness-profiles`                    | –                    | `Vec<HarnessProfileMeta>` |
//! | POST   | `/harness-profiles`                    | `UpsertHarnessProfileRequest` | `HarnessProfileMeta` |
//! | DELETE | `/harness-profiles/{profile_id}`       | –                    | `HarnessProfileMeta` (deleted; bindings cascade) |
//! | GET    | `/projects/{id}/branch-sync`           | –                    | `BranchSyncView[]`      |
//! | GET    | `/settings`                            | –                    | `HubSettings`           |
//! | PATCH  | `/settings`                            | `UpdateHubSettingsRequest` | `HubSettings`     |
//! | GET    | `/git-hosts`                           | –                    | `Vec<GitHost>` (tokens never, only whether one is set) |
//! | POST   | `/git-hosts`                           | `UpsertGitHostRequest` | `GitHost` (new, or replaces the one of that host) |
//! | DELETE | `/git-hosts/{host_id}`                 | –                    | `GitHost` (deleted)     |
//! | POST   | `/git-hosts/{host_id}/check`           | –                    | `GitHostCheck` (who the token belongs to) |
//! | GET    | `/git-ssh-key`                         | –                    | `GitSshKey \| null` (public half only) |
//! | PUT    | `/git-ssh-key`                         | `SetGitSshKeyRequest` | `GitSshKey` (pasted, or a new ed25519 key) |
//! | DELETE | `/git-ssh-key`                         | –                    | 204                     |
//! | GET    | `/credentials`                         | –                    | `Vec<Credential>` (names, never values; where each is) |
//! | POST   | `/credentials`                         | `SaveCredentialRequest` | `Credential`         |
//! | PUT    | `/credentials/{credential_id}`         | `SaveCredentialRequest` | `Credential` (rewritten everywhere it is) |
//! | DELETE | `/credentials/{credential_id}`         | –                    | `Credential` (removed everywhere first) |
//! | GET    | `/credentials/presets`                 | –                    | `Vec<CredentialPreset>` |
//! | GET    | `/credentials/presets/{tool}/login`    | `?node_id&path`      | `LoginPreview` (*Use my login*, masked) |
//! | POST   | `/credentials/{credential_id}/check`   | `CheckCredentialRequest` | `CredentialCheck` |
//! | POST   | `/credentials/{credential_id}/remove-everywhere` | –          | `Credential`            |
//! | POST   | `/blocks/{block_id}/credential-requests/{request_id}` | `AnswerCredentialRequest` | `Block` |
//! | POST   | `/blocks/{block_id}/task`              | `TaskAction`         | `Block` (a task that needs the user) |
//! | POST   | `/blocks/{block_id}/family/continue`   | –                    | `Block` (a paused family of agent-started chats goes on) |
//! | POST   | `/blocks/{block_id}/desktop/take`      | `DesktopTakeRequest` | `DesktopState` (the chat's screen; `desktop`) |
//! | GET    | `/projects/{project_id}/codegraph`     | –                    | `CodeGraphStatus` ([`crate::codegraph`]) |
//! | PATCH  | `/projects/{project_id}/codegraph`     | `UpdateCodeGraphConfigRequest` | `CodeGraphStatus` |
//! | DELETE | `/projects/{project_id}/codegraph`     | –                    | `CodeGraphStatus` (deletes index DB) |
//! | POST   | `/projects/{project_id}/codegraph/index` | `TriggerCodeGraphIndexRequest` | `CodeGraphStatus` |
//! | POST   | `/projects/{project_id}/codegraph/query` | `CodeGraphQueryRequest` | `CodeGraphQueryResponse` |
//! | GET    | `/ws`                                  | `?token`             | WS of `ServerEvent`     |
//! | GET    | `/projects/{project_id}/lsp`           | `?branch&server&token` | WS of JSON text messages: LSP to and from a language server in the branch's folder on its node (`lsp`) |
//!
//! VNC / TCP streams are WebSockets under `/api/v1/blocks/{block_id}/vnc` and
//! `/api/v1/blocks/{block_id}/tcp/{port}` (binary
//! frames, raw bytes; auth via `?token=`). Web previews are served by host
//! `<branch>.<project>.turnout.local` (Hub reverse proxy, outside `/api/v1`).

use crate::{
    cas::BlobHash,
    events::LiveItem,
    ids::{BlockId, NodeId, ProjectId, SessionEventId},
    model::{
        Block, BlockDependency, BranchLease, CheckState, Effort, ForgeKind, HarnessKind,
        HarnessProfileSecret, Node, PermissionMode, PullRequest, SessionEvent, StepInput, StepKind,
        UndoReason, Workspace,
    },
    questions::Answer,
};
use serde::{Deserialize, Serialize};

pub const API_PREFIX: &str = "/api/v1";

/// Route path templates (axum 0.8 `{param}` syntax), relative to [`API_PREFIX`].
pub mod routes {
    pub const HEALTH: &str = "/health";
    pub const LOGIN: &str = "/auth/login";
    pub const AUTH_LOGOUT: &str = "/auth/logout";
    pub const AUTH_METHODS: &str = "/auth/methods";
    pub const AUTH_ME: &str = "/auth/me";
    pub const AUTH_PASSWORD: &str = "/auth/password";
    pub const AUTH_TOKENS: &str = "/auth/tokens";
    pub const AUTH_TOKEN: &str = "/auth/tokens/{token_id}";
    pub const AUTH_OIDC_START: &str = "/auth/oidc/start";
    pub const AUTH_OIDC_CALLBACK: &str = "/auth/oidc/callback";
    pub const USERS: &str = "/users";
    pub const USER: &str = "/users/{user_id}";
    pub const PROJECTS: &str = "/projects";
    pub const PROJECT: &str = "/projects/{project_id}";
    pub const PROJECT_GRAPH: &str = "/projects/{project_id}/graph";
    /// `POST`: the commits of some lanes, for the timeline.
    pub const PROJECT_GRAPH_COMMITS: &str = "/projects/{project_id}/graph/commits";
    pub const PROJECT_BLOCKS: &str = "/projects/{project_id}/blocks";
    pub const PROJECT_PRS: &str = "/projects/{project_id}/prs";
    pub const PROJECT_PR_ACTION: &str = "/projects/{project_id}/prs/action";
    pub const PROJECT_FORCE_UNLOCK: &str = "/projects/{project_id}/leases/force-unlock";
    pub const BLOCK: &str = "/blocks/{block_id}";
    pub const BLOCK_ACTIONS: &str = "/blocks/{block_id}/actions";
    pub const BLOCK_PROMPT: &str = "/blocks/{block_id}/prompt";
    pub const BLOCK_EVENTS: &str = "/blocks/{block_id}/events";
    /// WebSocket (subprotocol `binary`): RFB of the chat's screen, for noVNC ([`crate::desktop`]).
    pub const BLOCK_VNC: &str = "/blocks/{block_id}/vnc";
    /// `POST` [`crate::desktop::DesktopTakeRequest`]: take the chat's screen over or give it back.
    pub const BLOCK_DESKTOP_TAKE: &str = "/blocks/{block_id}/desktop/take";
    /// Raw TCP forward WebSocket to a port inside the block's workspace.
    pub const BLOCK_TCP: &str = "/blocks/{block_id}/tcp/{port}";
    /// WebSocket: a language server for a branch's folder, `?branch=&server=` ([`crate::lsp`]).
    pub const PROJECT_LSP: &str = "/projects/{project_id}/lsp";
    /// WebSocket: the chat's browser (`crate::browser`).
    pub const BLOCK_BROWSER: &str = "/blocks/{block_id}/browser";
    /// POST: stop what listens on a port of the chat (`HubRequest::StopPort`).
    pub const BLOCK_PORT_STOP: &str = "/blocks/{block_id}/ports/{port}/stop";
    /// GET: tail output of a chat's background command (`?lines=200`).
    pub const BLOCK_BG_OUTPUT: &str = "/blocks/{block_id}/bg/{bg_id}/output";
    /// POST: stop a chat's background command (`bg_id` or `"all"`).
    pub const BLOCK_BG_STOP: &str = "/blocks/{block_id}/bg/{bg_id}/stop";
    /// `GET`: the Application page of a project ([`crate::apps::ProjectApps`]).
    pub const PROJECT_APPS: &str = "/projects/{project_id}/apps";
    /// `POST`: start a command ([`crate::apps::StartAppRequest`]).
    pub const PROJECT_APP_RUNS: &str = "/projects/{project_id}/apps/runs";
    /// `DELETE`: stop and forget a run.
    pub const APP_RUN: &str = "/apps/runs/{run_id}";
    pub const APP_RUN_STOP: &str = "/apps/runs/{run_id}/stop";
    pub const APP_RUN_RESTART: &str = "/apps/runs/{run_id}/restart";
    /// `GET`: the end of the run's output ([`crate::apps::AppOutput`]).
    pub const APP_RUN_OUTPUT: &str = "/apps/runs/{run_id}/output";
    pub const APP_RUN_PORT_STOP: &str = "/apps/runs/{run_id}/ports/{port}/stop";
    /// WebSocket (subprotocol `binary`): RFB of a GUI app run's Sway screen, for noVNC.
    pub const APP_RUN_SCREEN: &str = "/apps/runs/{run_id}/screen";
    /// `POST` [`crate::desktop::DesktopTakeRequest`]: take a GUI run's screen over or give it back.
    pub const APP_RUN_DESKTOP_TAKE: &str = "/apps/runs/{run_id}/desktop/take";
    /// `GET` `?branch=` ([`crate::terminals::BranchTerminals`]); `POST`
    /// [`crate::terminals::OpenTerminalRequest`]: open one.
    pub const PROJECT_TERMINALS: &str = "/projects/{project_id}/terminals";
    /// `DELETE`: end a terminal.
    pub const TERMINAL: &str = "/terminals/{terminal_id}";
    /// WebSocket `?cols=&rows=`: the terminal's bytes ([`crate::terminals`]).
    pub const TERMINAL_PTY: &str = "/terminals/{terminal_id}/pty";
    pub const TERMINAL_PORT_STOP: &str = "/terminals/{terminal_id}/ports/{port}/stop";
    /// `POST`: sync pull requests + `git fetch origin` for one project now.
    pub const PROJECT_SYNC: &str = "/projects/{project_id}/sync";
    /// `GET`: what of the branches' folders the Hub does not have yet ([`crate::sync::BranchSyncView`]).
    pub const PROJECT_BRANCH_SYNC: &str = "/projects/{project_id}/branch-sync";
    /// `POST`: stop placing new blocks on a node (running blocks finish).
    pub const NODE_DRAIN: &str = "/nodes/{node_id}/drain";
    pub const NODES: &str = "/nodes";
    pub const NODE_JOIN_TOKENS: &str = "/nodes/join-tokens";
    pub const NODE_LINKS: &str = "/nodes/links";
    pub const NODE_DESTROY: &str = "/nodes/{node_id}/destroy";
    /// `POST`: start a stopped sandbox instance.
    pub const NODE_START: &str = "/nodes/{node_id}/start";
    /// `POST`: stop a running sandbox instance without destroying it.
    pub const NODE_STOP: &str = "/nodes/{node_id}/stop";
    /// `GET` / `PATCH`: read or edit a connected node's `node.toml` configuration
    /// ([`super::NodeConfigView`], [`super::UpdateNodeConfigRequest`]).
    pub const NODE_CONFIG: &str = "/nodes/{node_id}/config";
    pub const HARNESS_PROFILES: &str = "/harness-profiles";
    /// `DELETE`: remove one harness profile (its harness bindings cascade).
    pub const HARNESS_PROFILE: &str = "/harness-profiles/{profile_id}";
    /// `GET` / `PATCH`: global Hub settings ([`super::HubSettings`]).
    pub const SETTINGS: &str = "/settings";
    /// Accounts on Git hosts (GitHub, GitLab, Gitea/Forgejo), one per host.
    pub const GIT_HOSTS: &str = "/git-hosts";
    pub const GIT_HOST: &str = "/git-hosts/{host_id}";
    pub const GIT_HOST_CHECK: &str = "/git-hosts/{host_id}/check";
    pub const GIT_SSH_KEY: &str = "/git-ssh-key";
    /// `POST`: preview of bringing branches into one.
    pub const PROJECT_MERGE_PREVIEW: &str = "/projects/{project_id}/branches/merge/preview";
    pub const PROJECT_MERGE: &str = "/projects/{project_id}/branches/merge";
    /// `PUT`: keep a branch up to date with another, or stop.
    pub const PROJECT_FOLLOW: &str = "/projects/{project_id}/branches/follow";
    pub const PROJECT_ARCHIVE: &str = "/projects/{project_id}/branches/archive";
    /// `POST`: create a branch without starting a chat.
    pub const PROJECT_BRANCHES: &str = "/projects/{project_id}/branches";
    /// `POST`: bring `origin/<branch>` into the branch.
    pub const PROJECT_PULL: &str = "/projects/{project_id}/branches/pull";
    /// `POST`: move a branch onto the branch its parent was squashed into.
    pub const PROJECT_RESTACK: &str = "/projects/{project_id}/branches/restack";
    pub const AGENT_ACCESS_SYNC: &str = "/agent-access/{harness}/sync";
    pub const AGENT_ACCESS_ENTRY: &str = "/agent-access/{harness}/entry";
    /// `POST`: push one branch to `origin`.
    pub const PROJECT_CODE_FILES: &str = "/projects/{project_id}/code/files";
    pub const PROJECT_CODE_FILE: &str = "/projects/{project_id}/code/file";
    pub const PROJECT_CODE_COMMITS: &str = "/projects/{project_id}/code/commits";
    pub const PROJECT_CODE_DIFF: &str = "/projects/{project_id}/code/diff";
    pub const PROJECT_CODE_REFRESH: &str = "/projects/{project_id}/code/refresh";
    /// `POST`: start editing a branch by hand; holds the branch like a chat does.
    pub const PROJECT_CODE_EDIT: &str = "/projects/{project_id}/code/edit";
    /// `POST`: save files (or just keep the session alive). `DELETE`: done editing.
    pub const PROJECT_CODE_EDIT_SESSION: &str = "/projects/{project_id}/code/edit/{session_id}";
    /// `POST`: commit now, or after the turn of the agent that works there. `DELETE ?branch`:
    /// not after all.
    pub const PROJECT_CODE_COMMIT: &str = "/projects/{project_id}/code/commit";
    /// `POST`: a message for what is uncommitted, written by an agent on the branch's node.
    pub const PROJECT_CODE_COMMIT_SUGGEST: &str = "/projects/{project_id}/code/commit/suggest";
    /// `GET`: every file of the project's artifacts ([`crate::artifacts::ArtifactList`]).
    pub const PROJECT_ARTIFACTS: &str = "/projects/{project_id}/artifacts";
    /// `GET ?path` raw bytes, `PUT ?path&base` raw body, `DELETE ?path`.
    pub const PROJECT_ARTIFACT_FILE: &str = "/projects/{project_id}/artifacts/file";
    pub const PROJECT_ARTIFACT_MOVE: &str = "/projects/{project_id}/artifacts/move";
    /// `POST`: a URL prefix that serves the artifacts without a login, sandboxed.
    pub const PROJECT_ARTIFACT_VIEW: &str = "/projects/{project_id}/artifacts/view";
    /// Public (the token is the permission). Not under the login.
    pub const ARTIFACT_VIEW: &str = "/artifacts/view/{token}/{*path}";
    pub const PROJECT_DASHBOARDS: &str = "/projects/{project_id}/dashboards";
    pub const PROJECT_DASHBOARD: &str = "/projects/{project_id}/dashboards/{name}";
    pub const PROJECT_DASHBOARD_CALL: &str = "/projects/{project_id}/dashboards/{name}/call";
    pub const PROJECT_DASHBOARD_VIEW: &str = "/projects/{project_id}/dashboards/{name}/view";
    pub const PROJECT_DASHBOARD_LOG: &str = "/projects/{project_id}/dashboards/{name}/log";
    pub const PROJECT_DASHBOARD_DATA: &str = "/projects/{project_id}/dashboards/{name}/data";
    /// No login: the token is the permission, for one dashboard. The shell.
    pub const DASHBOARD_SHELL: &str = "/dashboards/view/{token}/";
    pub const DASHBOARD_FILE: &str = "/dashboards/view/{token}/{*path}";
    /// `GET`: what each branch takes up on disk and what deleting it would lose.
    pub const PROJECT_BRANCH_USAGE: &str = "/projects/{project_id}/branches/usage";
    pub const PROJECT_BRANCH_DELETE: &str = "/projects/{project_id}/branches/delete";
    /// `POST`: edit an earlier message, or delete it and everything after it.
    pub const BLOCK_REWIND: &str = "/blocks/{block_id}/rewind";
    /// `PUT` / `DELETE`: pin or unpin one message.
    pub const BLOCK_PIN: &str = "/blocks/{block_id}/pins/{event_id}";
    /// `POST`: Send now: steer a waiting message into the turn that is running ([`SteerResponse`]).
    pub const BLOCK_STEER: &str = "/blocks/{block_id}/messages/{event_id}/steer";
    /// `GET`: a file the chat's agent showed (`SessionPayload::Media.hash`), see `crate::media`.
    pub const BLOCK_MEDIA: &str = "/blocks/{block_id}/media/{hash}";
    pub const PROJECT_PUSH: &str = "/projects/{project_id}/branches/push";
    /// `GET ?branch`: undo points of a branch, newest first. `POST`: go back to one.
    pub const PROJECT_UNDO: &str = "/projects/{project_id}/branches/undo";
    /// `POST`: what to do about history that was rewritten on origin.
    pub const PROJECT_REWRITTEN: &str = "/projects/{project_id}/branches/rewritten";
    /// `GET`: known agent config files found on a node (paths and sizes only).
    pub const NODE_AGENT_CONFIG: &str = "/nodes/{node_id}/agent-config";
    pub const NODE_AGENT_CONFIG_IMPORT: &str = "/nodes/{node_id}/agent-config/import";
    /// What each agent gets injected (keys, files, MCP servers), by name.
    pub const AGENT_ACCESS: &str = "/agent-access";
    pub const CREDENTIALS: &str = "/credentials";
    pub const CREDENTIAL: &str = "/credentials/{credential_id}";
    pub const CREDENTIAL_PRESETS: &str = "/credentials/presets";
    pub const CREDENTIAL_LOGIN: &str = "/credentials/presets/{tool}/login";
    pub const CREDENTIAL_CHECK: &str = "/credentials/{credential_id}/check";
    pub const CREDENTIAL_REMOVE: &str = "/credentials/{credential_id}/remove-everywhere";
    pub const BLOCK_CREDENTIAL_REQUEST: &str =
        "/blocks/{block_id}/credential-requests/{request_id}";
    /// `PATCH`: add/remove single entries of one agent's access.
    pub const AGENT_ACCESS_HARNESS: &str = "/agent-access/{harness}";
    /// `POST`: what to do about a task that needs the user.
    pub const BLOCK_TASK: &str = "/blocks/{block_id}/task";
    /// `POST`: the user lets a paused family of chats go on ([`crate::agents::AgentLimits`]).
    pub const BLOCK_FAMILY_CONTINUE: &str = "/blocks/{block_id}/family/continue";
    /// `GET` / `PUT`: the Hub's cloud transcription ([`crate::voice::VoiceSettings`]).
    pub const VOICE: &str = "/voice";
    /// `POST ?language=`: transcribe the recording in the body with the Hub's provider.
    pub const VOICE_TRANSCRIBE: &str = "/voice/transcribe";
    pub const WS: &str = "/ws";
}

/// Machine-readable error codes in [`ApiError::code`].
pub mod error_codes {
    pub const UNAUTHORIZED: &str = "unauthorized";
    pub const FORBIDDEN: &str = "forbidden";
    pub const NOT_FOUND: &str = "not_found";
    pub const BAD_REQUEST: &str = "bad_request";
    pub const CONFLICT: &str = "conflict";
    /// Written from an older version than the current one.
    pub const STALE: &str = "stale";
    /// What a dashboard's backend threw.
    pub const REJECTED: &str = "rejected";
    pub const NODE_OFFLINE: &str = "node_offline";
    /// A command was asked to run on another node than the one that has the branch, without
    /// leave to move the branch.
    pub const BRANCH_ELSEWHERE: &str = "branch_elsewhere";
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
    /// The Hub's own UDP addresses for iroh (`192.168.1.10:51820`, `[fd00::1]:51820`): daemons
    /// that reached this page dial them directly, so a LAN works without relays or the internet.
    pub addrs: Vec<String>,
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
    pub user: crate::users::User,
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
    /// Default for new chats: allow Turnout's built-in headless browser (`None` = `true`).
    #[serde(default)]
    pub default_use_browser: Option<bool>,
    /// Default for new chats: desktop CUA mode (`None` = `off`, opt-in).
    #[serde(default)]
    pub default_desktop_mode: Option<crate::desktop::DesktopMode>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct CreateBlockRequest {
    pub title: String,
    pub branch: String,
    /// Branch to fork `branch` from if it does not exist yet (default: project default branch).
    pub parent_branch: Option<String>,
    pub harness: HarnessKind,
    /// Default derived from the target node's isolation tier.
    pub permission_mode: Option<PermissionMode>,
    /// `None` = the agent's default.
    #[serde(default)]
    pub model: Option<String>,
    /// `None` = the agent's default.
    pub effort: Option<Effort>,
    /// Allow Turnout's built-in browser (`browser_*`); `None` = project's `default_use_browser`.
    #[serde(default)]
    pub use_browser: Option<bool>,
    /// Desktop CUA mode (`off`, `isolated`, or `host`); `None` = project's `default_desktop_mode`.
    #[serde(default)]
    pub desktop_mode: Option<crate::desktop::DesktopMode>,
    /// `None` = let the scheduler pick (or resolve `sandbox_backend_id`).
    pub target_node_id: Option<NodeId>,
    /// Optional sandbox provider to run this chat on: resolves to the project's sandbox on that
    /// provider, auto-provisioning one (defaulting to a Fedora bootc VM on Incus or container on
    /// Docker/Podman) if none exists yet. Ignored when `target_node_id` is set.
    #[serde(default)]
    pub sandbox_backend_id: Option<String>,
    /// Initial user prompt (becomes `session_events` seq 1).
    pub prompt: Option<String>,
    /// Paths in the project's artifacts that go with `prompt`.
    #[serde(default)]
    pub attachments: Vec<String>,
    /// The step `prompt` starts.
    #[serde(default)]
    pub step: Option<StepKind>,
    /// What that step works from (plan, base, problems).
    #[serde(default)]
    pub step_input: Option<StepInput>,
    /// Make it a task: `prompt` is a Build step, on a new branch.
    #[serde(default)]
    pub task: Option<crate::tasks::TaskSpec>,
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
    /// This and the two below also while the agent works: they apply from the next message on.
    pub harness: Option<HarnessKind>,
    pub permission_mode: Option<PermissionMode>,
    pub target_node_id: Option<NodeId>,
    /// Outer `None` (absent) = unchanged, `null` = back to the agent's default.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[specta(optional, type = Option<String>)]
    pub model: Option<Option<String>>,
    /// Outer `None` (absent) = unchanged, `null` = back to the agent's default.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[specta(optional, type = Option<Effort>)]
    pub effort: Option<Option<Effort>>,
    #[serde(default)]
    pub use_browser: Option<bool>,
    #[serde(default)]
    pub desktop_mode: Option<crate::desktop::DesktopMode>,
    /// `Some(true)` pins the chat, `Some(false)` unpins it, `None` leaves it unchanged.
    #[serde(default)]
    pub pinned: Option<bool>,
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
    /// Move to a sandbox provider: resolves to (or provisions) the project's sandbox there.
    #[serde(default)]
    pub sandbox_backend_id: Option<String>,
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
    /// Answer a question of the agent ([`crate::model::SessionPayload::Question`]).
    Answer(AnswerQuestion),
    /// Force a Git + CAS snapshot on the running node.
    Snapshot,
    /// Create an Agent-Managed Rebase block onto `origin/<default>`.
    Rebase,
    /// Go on with the chat on another branch and/or node. A working agent is stopped and
    /// continues there.
    Move(MoveChat),
    /// Stop one of the agent's own subagents ([`crate::model::SessionPayload::Subagent`]) without
    /// stopping the chat.
    StopSubagent {
        session_id: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct AnswerQuestion {
    pub request_id: String,
    pub answer: Answer,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct BlockActionRequest {
    #[serde(flatten)]
    pub action: BlockAction,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct PromptRequest {
    pub text: String,
    /// Paths in the project's artifacts, sent along with the message.
    #[serde(default)]
    pub attachments: Vec<String>,
    /// The step this message starts (`None`: a plain message).
    #[serde(default)]
    pub step: Option<StepKind>,
    /// What that step works from (plan, base, problems).
    #[serde(default)]
    pub step_input: Option<StepInput>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct BlockDetail {
    pub block: Block,
    pub dependencies: Vec<BlockDependency>,
    pub lease: Option<BranchLease>,
    pub workspace: Option<Workspace>,
    pub pr: Option<PullRequest>,
    /// What the agent is in the middle of, oldest first.
    pub live: Vec<LiveItem>,
    /// Pinned messages, in the order of the conversation.
    pub pins: Vec<SessionEventId>,
    /// The chat's browser, while one is open (kept in the Hub's memory only).
    pub browser: Option<crate::browser::BrowserState>,
    /// The chat's ports on its node (kept in the Hub's memory only).
    pub ports: Option<crate::ports::ChatPorts>,
    /// The chat's screen, while one exists (kept in the Hub's memory only).
    pub desktop: Option<crate::desktop::DesktopState>,
    /// The chat's ad-hoc background commands (`bg_start`…), kept in the Hub's memory only.
    #[serde(default)]
    pub bg_commands: Vec<crate::bg::BgCommand>,
}

/// Go back to an earlier message of the user: it, later ones and all that belongs to them leave
/// the conversation, for the agent too. Files stay as they are. An agent that is at work on one of
/// them is stopped first; one that is at work on an earlier message goes on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct RewindRequest {
    /// A `user_prompt` event of this chat.
    pub event_id: SessionEventId,
    /// What to say instead, sent right away. `None` = only delete.
    pub text: Option<String>,
    /// With `text`: what goes along with it (paths in the project's artifacts).
    #[serde(default)]
    pub attachments: Vec<String>,
    /// With `text`: the step it starts.
    #[serde(default)]
    pub step: Option<StepKind>,
    /// With `step`: what it works from.
    #[serde(default)]
    pub step_input: Option<StepInput>,
    /// Also put the branch's files back as they were when the message was given to the agent
    /// (see [`RewindPreview`]).
    #[serde(default)]
    pub restore_files: bool,
}

/// `POST /blocks/{block_id}/messages/{event_id}/steer`: Send now.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct SteerResponse {
    /// The agent has the message (and every earlier one that was waiting) in its running turn.
    pub delivered: bool,
    /// Why not: the message goes on waiting for the turn to end.
    pub reason: Option<String>,
}

/// `GET /blocks/{block_id}/rewind?event_id=`: what putting the files back would also undo.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct RewindPreview {
    /// Why the files can't be put back, if they can't.
    pub unavailable: Option<String>,
    /// Other chats whose work on the branch since then would be undone too.
    pub others: Vec<OtherChanges>,
    /// Commits on the branch since then (all of them, this chat's too).
    pub commits: u32,
    /// The branch has uncommitted changes now.
    pub uncommitted: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct OtherChanges {
    pub block_id: BlockId,
    pub title: String,
    /// Messages it was given since then.
    pub changes: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct RewindQuery {
    pub event_id: SessionEventId,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct CreateJoinTokenRequest {
    pub name: String,
    /// Set when minting for a sandbox that node makes itself (built-in) (then tier = sandboxed).
    pub parent_node_id: Option<NodeId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct JoinTokenResponse {
    pub node_id: NodeId,
    /// One-time secret; pass to `turnoutd join <hub-url> --join-token`.
    pub token: String,
    pub hub_endpoint_id: String,
    #[specta(type = specta_typescript::Number)]
    pub expires_at: i64,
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
        number: i64,
    },
    /// New block pre-loaded with the failing checks and their logs.
    FixCi {
        #[specta(type = specta_typescript::Number)]
        number: i64,
    },
    /// Pull a teammate's PR into a workspace on `target_node_id`.
    Checkout {
        #[specta(type = specta_typescript::Number)]
        number: i64,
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
    /// Tags made in folders, newest first.
    #[serde(default)]
    pub tags: Vec<crate::collab::GraphTag>,
    /// Chats that went from one branch to another (moved by the user, or the agent switched),
    /// oldest first.
    #[serde(default)]
    pub moves: Vec<ChatMove>,
    /// Finished one-shot subagents whose branch Turnout deleted once nothing on it would be
    /// lost. They have no lane; they are still chats (reports and links name them).
    #[serde(default)]
    pub cleaned_up: Vec<Block>,
}

/// A chat left `from_branch` for `to_branch` at `at`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct ChatMove {
    pub block_id: BlockId,
    pub from_branch: String,
    pub to_branch: String,
    #[specta(type = specta_typescript::Number)]
    pub at: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct BranchLane {
    pub branch: String,
    pub parent_branch: Option<String>,
    pub blocks: Vec<Block>,
    pub lease: Option<BranchLease>,
    pub pr: Option<PullRequest>,
    /// What came in on `origin/<branch>` that the branch doesn't have.
    #[serde(default)]
    pub incoming: Option<crate::collab::Incoming>,
    /// Its parent was squashed into another branch: its own commits can move there.
    #[serde(default)]
    pub restack: Option<crate::collab::Restack>,
    /// Commits behind `origin/<branch>` (drives the "behind origin" badge).
    #[specta(type = specta_typescript::Number)]
    pub behind_origin: i64,
    #[specta(type = specta_typescript::Number)]
    pub ahead_origin: i64,
    /// Set while the branch's tip is in another branch: merged and nothing new since. Information, not an
    /// end: the branch and its chats go on, and new commits make it `None` again.
    #[serde(default)]
    pub merged_into: Option<BranchMerge>,
    /// Every time this branch was merged into another one (not a branch brought up to date with its
    /// parent), oldest first. Each is a curve on the timeline.
    #[serde(default)]
    pub merges: Vec<BranchMerge>,
    /// When the user archived it (`PUT …/branches/archive`); `None` = not archived. An archived branch
    /// keeps its ref and history, and is left out of the timeline's lines, pickers and the sidebar.
    #[serde(default)]
    #[specta(type = Option<specta_typescript::Number>)]
    pub archived_at: Option<i64>,
    /// `origin/<branch>` exists (if not, pushing publishes the branch).
    #[serde(default)]
    pub on_origin: bool,
    /// origin's history was rewritten: `behind_origin` and `ahead_origin` are 0 then.
    #[serde(default)]
    pub origin_rewritten: Option<OriginRewrite>,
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
    /// A commit that waits for the agent working here to end its turn.
    #[serde(default)]
    pub pending_commit: Option<PendingCommit>,
    /// When the branch was created in Turnout (`None`: it came from origin).
    #[serde(default)]
    #[specta(type = Option<specta_typescript::Number>)]
    pub created_at: Option<i64>,
    /// Newest of: tip commit, chat activity, synced uncommitted work, creation.
    #[serde(default)]
    #[specta(type = specta_typescript::Number)]
    pub last_activity_at: i64,
    /// How the repo's check went the last time it ran on this branch.
    #[serde(default)]
    pub check: Option<BranchCheck>,
    /// Something is being brought into this branch and conflicted: a chat finishes it.
    #[serde(default)]
    pub reconcile: Option<LaneReconcile>,
    /// Kept up to date with another branch by itself.
    #[serde(default)]
    pub follow: Option<FollowBase>,
}

/// `POST /projects/{project_id}/graph/commits`: the commits of these lanes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct GraphCommitsRequest {
    pub branches: Vec<String>,
    /// Per branch, newest first (default [`GRAPH_COMMITS_LIMIT`], at most [`GRAPH_COMMITS_MAX`]).
    #[serde(default)]
    pub limit: Option<u32>,
}

pub const GRAPH_COMMITS_LIMIT: u32 = 80;
pub const GRAPH_COMMITS_MAX: u32 = 1000;

/// A branch's own commits: its first-parent line back to where it left its parent's (the
/// default branch: its latest ones). A merged branch keeps the commits it had.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct LaneCommits {
    pub branch: String,
    /// Newest first.
    pub commits: Vec<GraphCommit>,
    /// There are older ones than the limit let through.
    pub more: bool,
}

/// Aggregated or per-check CI/CD state for a commit on GitHub, GitLab, or Gitea/Forgejo.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum CommitCiState {
    Passed,
    Failed,
    Running,
    Pending,
    Cancelled,
    /// Skipped, allowed to fail, or neutral.
    Neutral,
}

impl CommitCiState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Running => "running",
            Self::Pending => "pending",
            Self::Cancelled => "cancelled",
            Self::Neutral => "neutral",
        }
    }
}

impl std::str::FromStr for CommitCiState {
    type Err = crate::model::ParseEnumError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "passed" => Ok(Self::Passed),
            "failed" => Ok(Self::Failed),
            "running" => Ok(Self::Running),
            "pending" => Ok(Self::Pending),
            "cancelled" => Ok(Self::Cancelled),
            "neutral" => Ok(Self::Neutral),
            other => Err(crate::model::ParseEnumError {
                kind: "CommitCiState",
                value: other.to_owned(),
            }),
        }
    }
}

/// One CI check run, commit status, or pipeline job of a commit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct CommitCiCheck {
    pub name: String,
    pub state: CommitCiState,
    /// The forge's own word for it (`success`, `failure`, `in_progress`, `canceled`, …).
    pub result: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// RFC 3339 timestamp when the check started, if reported by the forge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    /// RFC 3339 timestamp when the check finished, if reported by the forge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
}

/// Aggregated CI/CD summary and individual checks for a commit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct CommitCi {
    pub state: CommitCiState,
    pub checks: Vec<CommitCiCheck>,
    /// When this CI snapshot was fetched from the forge (Unix ms).
    #[specta(type = specta_typescript::Number)]
    pub updated_at: i64,
}

/// One commit's updated CI snapshot, pushed via [`crate::events::ServerEvent::CommitCiUpdated`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct CommitCiUpdate {
    pub sha: String,
    pub ci: CommitCi,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct GraphCommit {
    pub sha: String,
    /// The first is the one before it on the branch; more: a merge.
    pub parents: Vec<String>,
    pub author: String,
    pub subject: String,
    /// Commit time, Unix ms.
    #[specta(type = specta_typescript::Number)]
    pub at: i64,
    /// CI/CD status and checks from the project's forge, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ci: Option<CommitCi>,
}

/// A merge into a branch that is not finished: its folder is in the middle of it, and a Reconcile
/// step in a chat there finishes it (or the user does, by hand).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct LaneReconcile {
    pub block_id: BlockId,
    /// What comes in: a branch, or `origin/<branch>`.
    pub source: String,
    /// The lane it comes from (`None` for origin).
    pub from: Option<String>,
    /// Files that conflicted.
    pub paths: Vec<String>,
    /// Waits for the user's approval once resolved.
    pub approve: bool,
    /// Branches brought in after this one.
    pub then: Vec<String>,
    #[specta(type = specta_typescript::Number)]
    pub since: i64,
}

/// "Keep up to date with `base`": when the branch is idle and `base` moved, the Hub brings it in
/// (rebase or merge, like "Bring in").
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct FollowBase {
    pub base: String,
    /// It couldn't, because these files conflict: that needs the user.
    pub conflicts: Vec<String>,
}

/// `PUT /projects/{project_id}/branches/follow`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct FollowBaseRequest {
    pub branch: String,
    /// `None`: stop.
    #[serde(default)]
    pub base: Option<String>,
}

/// The repo's check on a branch (`branch_checks`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct BranchCheck {
    /// The last run that finished: passed, failed or timed out.
    pub last: Option<CheckResult>,
    /// A run is going on now, since then.
    #[specta(type = Option<specta_typescript::Number>)]
    pub running_since: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct CheckResult {
    pub state: CheckState,
    pub command: String,
    pub exit_code: Option<i32>,
    #[specta(type = specta_typescript::Number)]
    pub duration_ms: i64,
    /// The commit it ran on, and whether uncommitted work was on top.
    pub commit: String,
    pub dirty: bool,
    /// The chat whose turn it followed.
    pub block_id: BlockId,
    #[specta(type = specta_typescript::Number)]
    pub finished_at: i64,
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
    /// `None`: the branch's default ([`crate::collab::Incoming::way`]). Another way than that
    /// is remembered for the project.
    #[serde(default)]
    pub way: Option<crate::collab::BringIn>,
    #[serde(default)]
    pub reconcile: Option<ReconcileWith>,
}

/// Who finishes a merge that conflicts: a Reconcile step in a chat on the branch that receives.
/// Its folder is put in the middle of the merge; the agent (or the user) finishes it there.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct ReconcileWith {
    /// An existing chat on that branch. `None`: a new one.
    #[serde(default)]
    pub chat: Option<BlockId>,
    /// Agent of a new chat (default: the one last used on the branch).
    #[serde(default)]
    pub harness: Option<HarnessKind>,
    /// Wait for the user's approval before the merge is committed.
    #[serde(default)]
    pub approve: bool,
}

/// `head` went into `base`: merged by the Hub (`POST …/branches/merge`), or seen in Git history
/// (an agent's `git merge`, a fast-forward, a merge pushed elsewhere; `observe.rs`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct BranchMerge {
    pub head: String,
    pub base: String,
    /// Commit of `base` that took `head` in.
    pub commit: String,
    #[specta(type = specta_typescript::Number)]
    pub merged_at: i64,
    /// The chat that did it, when that is known.
    #[serde(default)]
    pub block_id: Option<BlockId>,
}

/// `PATCH /projects/{project_id}`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct UpdateProjectRequest {
    #[serde(default)]
    pub name: Option<String>,
    /// Missing = unchanged, `null` or `""` = no origin, else a Git URL or a folder on the Hub's
    /// computer. Refused, with nothing changed, if the Hub can't reach it.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[specta(optional, type = Option<String>)]
    pub origin_url: Option<Option<String>>,
    /// Default for new chats: allow Turnout's built-in browser (`None` = unchanged).
    #[serde(default)]
    pub default_use_browser: Option<bool>,
    /// Default for new chats: desktop CUA mode (`None` = unchanged).
    #[serde(default)]
    pub default_desktop_mode: Option<crate::desktop::DesktopMode>,
    /// Toggle native Code Graph indexing for this project (disabled by default).
    #[serde(default)]
    pub codegraph_enabled: Option<bool>,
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

/// What bringing `head` into `base` would do. One per branch of `POST …/branches/merge/preview`.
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

/// `POST /projects/{project_id}/branches/merge/preview`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct MergePreviewRequest {
    pub heads: Vec<String>,
    pub base: String,
}

/// `POST /projects/{project_id}/branches/merge`: bring one or several branches into `base`, one
/// after the other, fewest conflicts first. It stops at the first that conflicts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct MergeBranchesRequest {
    pub heads: Vec<String>,
    pub base: String,
    /// Merge commit message (default `Merge <head> into <base>`); only with one branch.
    #[serde(default)]
    pub message: Option<String>,
    /// On conflicts: a Reconcile step finishes the merge on `base`. `None`: nothing changes.
    #[serde(default)]
    pub reconcile: Option<ReconcileWith>,
    /// Archive each branch that went in (or was already in `base`) once it is merged, like
    /// `git branch -d` after a merge. Not for one that conflicted. Off by default.
    #[serde(default)]
    pub archive: bool,
}

/// `PUT /projects/{project_id}/branches/archive`: put branches away, or bring them back.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct ArchiveBranchesRequest {
    pub branches: Vec<String>,
    /// `false`: unarchive.
    pub archived: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum MergeOutcome {
    Merged,
    #[default]
    UpToDate,
    Conflicts,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct MergeBranchesResponse {
    /// `merged` if anything came in and nothing stopped it, `conflicts` if something did.
    pub outcome: MergeOutcome,
    /// New tip of the branch that received.
    pub commit: Option<String>,
    /// What came in, in order.
    pub merged: Vec<String>,
    /// What conflicted, and in which files. Nothing of it came in yet.
    pub stopped_at: Option<String>,
    pub conflicts: Vec<String>,
    /// Not tried yet: they follow once `stopped_at` is finished (with a Reconcile step).
    pub remaining: Vec<String>,
    /// The chat whose Reconcile step finishes it.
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
    /// Commits on origin that the push replaced: the branch was rewritten in Turnout and origin
    /// still had exactly what the Hub last saw there (pushed with lease). An undo point keeps them.
    pub replaced: u32,
}

/// Where a branch was before it moved other than forward. Kept for [`UNDO_DAYS`] days.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct UndoPoint {
    pub id: String,
    pub branch: String,
    /// When it moved away from here.
    #[specta(type = specta_typescript::Number)]
    pub at: i64,
    /// Its latest commit then.
    pub commit: CommitInfo,
    pub reason: UndoReason,
    /// The chat or node that moved it, if one did.
    pub by: Option<String>,
    /// Commits going back brings back.
    pub brings_back: u32,
    /// Commits on the branch now that going back takes off it (another undo point keeps them).
    pub drops: u32,
    /// Uncommitted files it had, which going back puts back.
    pub files: u32,
}

pub const UNDO_DAYS: u32 = 30;

/// `POST /projects/{project_id}/branches/undo`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct GoBackRequest {
    pub branch: String,
    /// [`UndoPoint::id`].
    pub point: String,
}

/// The branch here and on origin are neither ahead nor behind of each other, because history was
/// rewritten: on origin (it no longer has what both had, it was force-pushed), or here while origin
/// got new commits, so that a push with lease would throw those away.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct OriginRewrite {
    /// Rewritten here, not on origin.
    pub here: bool,
    /// Our commits that were never on origin: what "put my commits on top" replays.
    pub mine: u32,
    /// Commits on origin that the branch doesn't have.
    pub theirs: u32,
    /// Commits origin had when the Hub last looked and has no more.
    pub dropped: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum RewriteChoice {
    /// Take origin's history and put the commits that were never on origin on top. Conflicts go
    /// to an agent.
    Replay,
    /// Take origin's history. Ours is kept as an undo point and as `<branch>-before-<date>`.
    TakeTheirs,
    /// Keep ours: push with lease, which fails if origin moved again meanwhile.
    KeepMine,
}

/// `POST /projects/{project_id}/branches/rewritten`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct ResolveRewriteRequest {
    pub branch: String,
    pub choice: RewriteChoice,
    /// Agent for conflicts of `replay` (default: the one last used on the branch).
    #[serde(default)]
    pub harness: Option<HarnessKind>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct ResolveRewriteResponse {
    pub outcome: MergeOutcome,
    /// New tip of the branch.
    pub commit: Option<String>,
    pub conflicts: Vec<String>,
    /// The chat that puts our commits on top by hand (`replay` with conflicts).
    pub chat: Option<Block>,
    /// `take_theirs`: the branch that keeps ours.
    pub kept_on: Option<String>,
    /// `keep_mine`: commits replaced on origin.
    pub replaced: u32,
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
/// replaced by `•••`; `Variable` entries have no content at all.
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
    /// `false` when the origin's host isn't known or has no token (only `git fetch origin` ran).
    pub prs_synced: bool,
    /// PR rows that changed during this sync.
    pub updated_prs: Vec<PullRequest>,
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

/// `GET /settings`: global Hub configuration + status. Precedence is strictly
/// `built-in default < hub.toml < hub_settings DB (UI) < TURNOUT_* env < CLI flag`.
/// Fields listed in `env_overrides` are pinned by the environment or CLI and cannot be
/// superseded from the UI. Never contains secrets.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct HubSettings {
    pub hub_data_dir: String,
    /// Path to `hub.toml` (read-only info).
    #[serde(default)]
    pub config_path: String,
    /// Whether UI edits (`PATCH /settings`) are enabled (`allow_ui_config_edit`).
    #[serde(default = "default_true")]
    pub allow_ui_config_edit: bool,
    /// Setting keys pinned by `TURNOUT_*` env vars or CLI flags (UI cannot override these).
    #[serde(default)]
    pub env_overrides: Vec<String>,
    /// Web preview host suffix: `<branch>.<project>.<preview_domain>`.
    pub preview_domain: String,
    /// How often origins, pull requests and CI are checked (seconds, min 10).
    #[specta(type = specta_typescript::Number)]
    pub origin_poll_secs: u64,
    /// Default branch for new projects without an explicit / detectable one.
    pub default_branch: String,
    /// Hub iroh `EndpointId`.
    pub endpoint_id: String,
    /// What chats that agents start may do ([`crate::agents`]).
    pub agent_limits: crate::agents::AgentLimits,
    /// When nodes sync their folders to the Hub ([`crate::sync::SyncMode`]).
    pub sync_mode: crate::sync::SyncMode,
    /// Which agent, model and effort do the Hub's git work ([`crate::models::HelperAgent`]).
    pub helper_agent: crate::models::HelperAgent,
    /// Default HTTP(S) URL sandboxes connect to when joining the Hub (a backend's own `hub_url`
    /// still wins).
    #[serde(default)]
    pub hub_guest_url: Option<String>,
    /// Git `user.name` configured in newly provisioned sandboxes (falls back to the Hub's git
    /// config, then `"Turnout"`).
    #[serde(default)]
    pub sandbox_git_name: Option<String>,
    /// Git `user.email` configured in newly provisioned sandboxes (falls back to the Hub's git
    /// config, then `"turnout@localhost"`).
    #[serde(default)]
    pub sandbox_git_email: Option<String>,
    /// Auto-stop online sandboxes after this many idle minutes (`0` = never auto-stop).
    #[serde(default)]
    pub sandbox_idle_stop_mins: u32,
    /// Global default OCI image (Docker / Podman / krun / kata) when `.turnout.toml` and backend
    /// settings don't override it.
    #[serde(default)]
    pub sandbox_default_oci_image: Option<String>,
    /// Global default Incus VM image (`images:fedora/45/cloud` when unset).
    #[serde(default)]
    pub sandbox_default_incus_vm_image: Option<String>,
    /// Global default Incus container image (`images:fedora/45/cloud` when unset).
    #[serde(default)]
    pub sandbox_default_incus_container_image: Option<String>,
    /// Global default `cloud-init.user-data` for Incus instances (overridable per backend and in
    /// `.turnout.toml`).
    #[serde(default)]
    pub sandbox_default_incus_cloud_init: Option<String>,
    /// Global default Tart VM image (`ghcr.io/cirruslabs/macos-sequoia-base:latest` when unset).
    #[serde(default)]
    pub sandbox_default_tart_image: Option<String>,
}

fn default_true() -> bool {
    true
}

/// Effective node daemon (`turnoutd`) configuration plus its `node.toml` content and lock metadata.
/// Used both by local desktop IPC (`get_local_settings` / `update_local_settings`) and by the Hub
/// API (`GET` / `PATCH /nodes/{node_id}/config`) for remote connected nodes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct NodeConfigView {
    /// Display name sent to the Hub (`node_name` or hostname).
    pub node_name: String,
    /// Absolute anchor-checkout root (`<code_root>/<repo>`).
    pub code_root: String,
    /// Absolute custom worktree root; `None` = sibling `<code_root>/<repo>-turnout/`.
    pub worktree_root: Option<String>,
    /// Human-readable worktree path pattern, e.g. `/Users/me/code/<repo>-turnout/<branch>`.
    pub worktree_pattern: String,
    pub hub_url: Option<String>,
    #[specta(type = specta_typescript::Number)]
    pub cas_debounce_ms: u64,
    /// Configured browser for agents (`browser_path`); `None` = look on `PATH`.
    pub browser_path: Option<String>,
    /// Detected browser binary (`None` = no browser tools on this node).
    pub browser: Option<String>,
    /// Virtual screen availability on this node.
    pub desktop: crate::desktop::DesktopStatusInfo,
    /// Runner role: chats run on this node.
    pub run_chats: bool,
    /// Executor role: this node runs built-in sandboxes.
    pub host_sandboxes: bool,
    /// Linux: chats that start from now on get a network of their own.
    pub isolate_network: bool,
    /// Why `isolate_network` cannot be enabled here (`None` when available).
    pub isolate_network_unavailable: Option<String>,
    /// Node identity, local database and blobs (read-only).
    pub state_dir: String,
    /// Path to `node.toml` (read-only).
    pub config_path: String,
    /// Current raw contents of `node.toml` (`""` if not created yet).
    pub toml: String,
    /// Option keys explicitly present in `node.toml` (lets UI show Reset actions).
    pub file_keys: Vec<String>,
    /// Option keys currently pinned by `TURNOUT_*` env vars or CLI flags (ENV wins over `node.toml`).
    pub env_overrides: Vec<String>,
    /// Whether UI editing is permitted (`allow_ui_config_edit` is true AND `node.toml` is writable).
    pub allow_ui_config_edit: bool,
    /// Human-readable explanation when `allow_ui_config_edit` is false.
    pub ui_edit_disabled_reason: Option<String>,
    /// Saved `node.toml` values differ from what the running daemon booted with for restart-only fields.
    pub restart_required: bool,
}

/// Update a node's `node.toml` either via full TOML replacement (`toml`) or structured field patches.
/// Omitted / `None` fields are unchanged; for structured string fields, empty string (`""`) removes
/// the key from `node.toml` (falling back to env/default); `cas_debounce_ms = 0` removes it too.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct UpdateNodeConfigRequest {
    /// Full replacement text for `node.toml`. Validated against known daemon options before saving.
    /// When set, structured patch fields below are ignored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toml: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_url: Option<String>,
    /// `0` removes `cas_debounce_ms` from `node.toml`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<specta_typescript::Number>)]
    pub cas_debounce_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_chats: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_sandboxes: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolate_network: Option<bool>,
}

/// `PATCH /settings`: `None` fields are left unchanged.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct UpdateHubSettingsRequest {
    #[serde(default)]
    pub preview_domain: Option<String>,
    #[serde(default)]
    #[specta(type = Option<specta_typescript::Number>)]
    pub origin_poll_secs: Option<u64>,
    #[serde(default)]
    pub default_branch: Option<String>,
    #[serde(default)]
    pub agent_limits: Option<crate::agents::AgentLimits>,
    #[serde(default)]
    pub sync_mode: Option<crate::sync::SyncMode>,
    /// Whole: `harness: null` makes it automatic again.
    #[serde(default)]
    pub helper_agent: Option<crate::models::HelperAgent>,
    /// Outer `None` = unchanged, `Some(None)` / empty = clear override (fall back to env/listen addr).
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[specta(optional, type = Option<String>)]
    pub hub_guest_url: Option<Option<String>>,
    /// Outer `None` = unchanged, `Some(None)` / empty = clear override.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[specta(optional, type = Option<String>)]
    pub sandbox_git_name: Option<Option<String>>,
    /// Outer `None` = unchanged, `Some(None)` / empty = clear override.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[specta(optional, type = Option<String>)]
    pub sandbox_git_email: Option<Option<String>>,
    /// `0` = never auto-stop idle sandboxes.
    #[serde(default)]
    pub sandbox_idle_stop_mins: Option<u32>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[specta(optional, type = Option<String>)]
    pub sandbox_default_oci_image: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[specta(optional, type = Option<String>)]
    pub sandbox_default_incus_vm_image: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[specta(optional, type = Option<String>)]
    pub sandbox_default_incus_container_image: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[specta(optional, type = Option<String>)]
    pub sandbox_default_incus_cloud_init: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[specta(optional, type = Option<String>)]
    pub sandbox_default_tart_image: Option<Option<String>>,
}

/// An account on a Git host. The token is never sent back, only whether there is one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct GitHost {
    /// `env:github.com` for the account that `TURNOUT_GITHUB_TOKEN` gives the Hub.
    pub id: String,
    pub kind: ForgeKind,
    /// Web address, e.g. `https://gitlab.example.com` (may have a port or a path).
    pub base_url: String,
    /// Host name that origins are matched against.
    pub host: String,
    pub token_set: bool,
    /// Comes from the Hub's configuration (`github_token`); can't be changed here.
    pub from_env: bool,
}

/// The Hub's SSH key for Git (`/git-ssh-key`): what its own `git` uses to fetch from and push
/// to origins over ssh. The private key never leaves the Hub.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct GitSshKey {
    /// One line, `ssh-ed25519 AAAA… comment`: what goes into the Git host.
    pub public_key: String,
    /// `SHA256:…`
    pub fingerprint: String,
}

/// `PUT /git-ssh-key`: use this private key (OpenSSH or PEM, without a passphrase), or, without
/// one, make a new ed25519 key. Replaces the one there was.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct SetGitSshKeyRequest {
    #[serde(default)]
    pub private_key: Option<String>,
}

/// `POST /git-hosts`: add an account, or replace the one of the same host.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct UpsertGitHostRequest {
    pub kind: ForgeKind,
    pub base_url: String,
    /// `None` keeps the token of the account it replaces.
    #[serde(default)]
    pub token: Option<String>,
}

/// `POST /git-hosts/{host_id}/check`: does the token work, and whose is it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct GitHostCheck {
    pub ok: bool,
    /// The account's user name.
    pub login: Option<String>,
    pub error: Option<String>,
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
    /// Git is in the middle of something in that folder.
    pub unfinished: Option<UnfinishedOp>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum UnfinishedKind {
    Merge,
    Rebase,
    CherryPick,
    Revert,
}

/// A merge, rebase, … that stopped, usually at conflicts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct UnfinishedOp {
    pub kind: UnfinishedKind,
    /// What is being brought in: a branch name if known, else a short SHA.
    pub theirs: Option<String>,
    /// Files with unresolved conflicts.
    pub conflicts: Vec<String>,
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
    /// Somebody edits the branch by hand right now (any window or device).
    pub editing: Option<EditSession>,
    /// Why it can't be edited now, e.g. a chat is working there. Only for `local`.
    pub locked: Option<String>,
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
    /// Identifies this content; goes back as `base` of [`FileEdit::Write`]. Set when `text` is.
    pub hash: Option<BlobHash>,
}

/// The user edits a branch by hand. While it is open the branch is held as if a chat worked
/// there: chats on it wait, merges into it are refused. Ends by itself when the editor has not
/// been heard of for [`EDIT_SESSION_TTL_SECS`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct EditSession {
    pub id: String,
    pub project_id: ProjectId,
    pub branch: String,
    /// Where saved files go: the node that has the branch checked out, or `None` = only the Hub
    /// (no node has it; the next one that does gets the changes).
    pub node_id: Option<NodeId>,
    pub node_name: Option<String>,
    #[specta(type = specta_typescript::Number)]
    pub opened_at: i64,
}

pub const EDIT_SESSION_TTL_SECS: u64 = 60;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct OpenEditRequest {
    pub branch: String,
}

/// One change to a file or folder of a branch. Paths are repo-relative with `/`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum FileEdit {
    Write {
        path: String,
        text: String,
        /// Content the edit started from; `None` = the file must not exist yet.
        base: Option<BlobHash>,
    },
    /// A file, or a folder with everything in it.
    Delete { path: String },
    /// Also between folders.
    Rename { from: String, to: String },
}

/// All or nothing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct SaveFilesRequest {
    pub edits: Vec<FileEdit>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct SavedFile {
    pub path: String,
    /// New [`CodeFile::hash`].
    pub hash: BlobHash,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct SaveFilesResponse {
    /// Files written. Empty when `stale` isn't.
    pub saved: Vec<SavedFile>,
    /// Files that changed since the editor read them; nothing was saved.
    pub stale: Vec<String>,
}

/// Commit everything uncommitted on the branch. Works without an edit session. While an agent
/// works on the branch, the commit waits for the end of its turn.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct CommitRequest {
    pub branch: String,
    pub message: String,
    /// Then push the branch to origin.
    #[serde(default)]
    pub push: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum CommitOutcome {
    Committed {
        commit: CommitInfo,
        /// Asked to push, and pushing failed: why. The commit stays.
        push_error: Option<String>,
    },
    /// An agent works on the branch: the Hub commits when its turn ends.
    Queued { pending: PendingCommit },
}

/// A commit that waits for the end of an agent's turn.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct PendingCommit {
    pub message: String,
    pub push: bool,
    #[specta(type = specta_typescript::Number)]
    pub queued_at: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct BranchQuery {
    pub branch: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct SuggestCommitRequest {
    pub branch: String,
}

/// A commit message for what is uncommitted on a branch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct CommitSuggestion {
    pub message: String,
    /// The agent that wrote it; `None`: made from the names of the changed files.
    pub agent: Option<HarnessKind>,
    /// The changes are clearly several things: one commit each, in this order (empty otherwise).
    pub groups: Vec<CommitGroup>,
}

/// One of several commits the uncommitted work should be.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct CommitGroup {
    pub message: String,
    pub files: Vec<String>,
}

// ---------------------------------------------------------------------------------------
// Deleting branches and freeing disk space
// ---------------------------------------------------------------------------------------

/// A folder a branch is checked out in.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct BranchFolder {
    pub node_id: NodeId,
    pub node_name: String,
    pub node_online: bool,
    pub path: String,
    /// Including build output and packages. `None`: the node is offline or didn't answer in time.
    #[specta(type = Option<specta_typescript::Number>)]
    pub bytes: Option<i64>,
    /// Stashes made on the branch there (`git stash list`), newest first.
    pub stashes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct BranchUsage {
    pub branch: String,
    pub folders: Vec<BranchFolder>,
    /// Commits that are in no other branch, here or on origin. Deleting loses them.
    pub own_commits: u32,
    pub uncommitted_files: u32,
    pub chats: u32,
    pub merged_into: Option<String>,
    pub on_origin: bool,
    #[specta(type = specta_typescript::Number)]
    pub last_activity_at: i64,
    /// Why nothing can be deleted now: default branch, a chat works on it, …
    pub blocked: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum DeleteWhat {
    /// Only its folders on the nodes. The branch, its commits and uncommitted work stay (in the
    /// Hub), and the next chat gets a new folder.
    Folders,
    /// The branch everywhere in Turnout, folders included.
    Branch,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct DeleteBranchesRequest {
    pub branches: Vec<String>,
    pub what: DeleteWhat,
    /// Also on `origin`.
    pub origin: bool,
    /// Also its chats. Otherwise they stay readable and can go on on another branch.
    pub chats: bool,
    /// Although commits or uncommitted work would be lost.
    pub force: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct DeletedBranch {
    pub branch: String,
    /// Disk space freed on nodes.
    #[specta(type = specta_typescript::Number)]
    pub freed_bytes: i64,
    /// Anything that could not be done yet, e.g. a folder on an offline node (removed when it is
    /// back).
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct RefusedBranch {
    pub branch: String,
    pub reason: String,
    /// `force` would do it anyway.
    pub can_force: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct DeleteBranchesResponse {
    pub deleted: Vec<DeletedBranch>,
    pub refused: Vec<RefusedBranch>,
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
