//! # turnout-protocol
//!
//! The **shared contract crate** for Turnout Code V1. Every other crate (hub, daemon,
//! cas, cli, desktop) and the web UI (via generated `apps/web/src/bindings.ts`) depends
//! on the types defined here, so they are the single source of truth for:
//!
//! | Module      | Contract                                                                  |
//! |-------------|---------------------------------------------------------------------------|
//! | [`ids`]     | Strongly typed UUIDv7 identifiers (`ProjectId`, `NodeId`, `BlockId`, ...) |
//! | [`model`]   | Domain enums + row structs mirroring `migrations/hub/*.sql`               |
//! | [`cas`]     | BLAKE3 CAS manifest (`CasManifest`) + `BlobHash`                          |
//! | [`config`]  | `.turnout.toml` repo config (`RepoConfig`)                                |
//! | [`layered`] | Naming and precedence of Turnout's own options (env, config file, flags)  |
//! | [`ports`]   | Per-chat port blocks from each node's pool, ports found open              |
//! | [`apps`]    | Commands of `.turnout.toml` run in the background: runs, output, page DTOs |
//! | [`api`]     | Hub HTTP/JSON API DTOs + route path constants (`/api/v1/...`)             |
//! | [`events`]  | Hub -> UI WebSocket `ServerEvent`                                         |
//! | [`rpc`]     | Daemon <-> Hub iroh frames (ALPN, stream headers, control messages)       |
//! | [`framing`] | Length-prefixed `postcard` framing helpers for iroh bi-streams            |
//!
//! Change policy (Phase 2): additive-only. See `AGENTS.md` -> "Shared contracts".

pub mod agent_setup;
pub mod agents;
pub mod api;
pub mod apps;
pub mod artifacts;
pub mod bg;
pub mod browser;
pub mod cas;
pub mod codegraph;
pub mod collab;
pub mod commands;
pub mod commit_message;
pub mod config;
pub mod credentials;
pub mod dashboards;
pub mod desktop;
pub mod events;
pub mod framing;
pub mod ids;
pub mod layered;
pub mod link;
pub mod lsp;
pub mod media;
pub mod model;
pub mod models;
pub mod oauth;
pub mod plans;
pub mod ports;
pub mod questions;
pub mod rpc;
pub mod sandboxes;
pub mod sync;
pub mod tasks;
pub mod terminals;
pub mod usage;
pub mod users;
pub mod voice;

/// Protocol version advertised in the iroh handshake. Bump on breaking `rpc` changes.
pub const PROTOCOL_VERSION: u32 = 1;

/// Current wall-clock time as Unix epoch **milliseconds** (the unit of every `*_at` column).
pub fn now_ms() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}

/// Collects every type exported to TypeScript (`apps/web/src/bindings.ts`).
/// Add new UI-facing types here.
pub fn specta_types() -> specta::Types {
    let mut t = specta::Types::default();
    // ids
    t.register_mut::<ids::UserId>()
        .register_mut::<ids::UserTokenId>()
        .register_mut::<ids::ProjectId>()
        .register_mut::<ids::NodeId>()
        .register_mut::<ids::BlockId>()
        .register_mut::<ids::SessionEventId>()
        .register_mut::<ids::HarnessProfileId>()
        .register_mut::<ids::CredentialId>()
        .register_mut::<ids::GrantId>()
        .register_mut::<ids::RunId>()
        .register_mut::<ids::TerminalId>();
    // language servers
    t.register_mut::<lsp::LspServer>()
        .register_mut::<lsp::LspNote>();
    // ports
    t.register_mut::<ports::OpenPort>()
        .register_mut::<ports::ChatPorts>();
    // background commands
    t.register_mut::<bg::BgStatus>()
        .register_mut::<bg::BgCommand>()
        .register_mut::<bg::BgOutputResponse>();
    // apps
    t.register_mut::<config::AppCommand>()
        .register_mut::<config::CommandKind>()
        .register_mut::<apps::RunState>()
        .register_mut::<apps::AppRun>()
        .register_mut::<apps::AppOutput>()
        .register_mut::<apps::StartAppRequest>()
        .register_mut::<apps::AppChat>()
        .register_mut::<apps::BranchApps>()
        .register_mut::<apps::ProjectApps>();
    // terminals
    t.register_mut::<terminals::TerminalState>()
        .register_mut::<terminals::Terminal>()
        .register_mut::<terminals::OpenTerminalRequest>()
        .register_mut::<terminals::BranchTerminals>();
    // usage
    t.register_mut::<usage::UsageStatus>()
        .register_mut::<usage::UsageWindow>()
        .register_mut::<usage::UsageCredits>()
        .register_mut::<usage::LocalUsageStats>()
        .register_mut::<usage::UsageFact>()
        .register_mut::<usage::HarnessUsage>()
        .register_mut::<usage::UsageResponse>();
    // browser
    t.register_mut::<browser::BrowserState>()
        .register_mut::<browser::BrowserViewMsg>()
        .register_mut::<browser::BrowserIn>();
    // desktop
    t.register_mut::<desktop::DesktopMode>()
        .register_mut::<desktop::DesktopState>()
        .register_mut::<desktop::DesktopWindow>()
        .register_mut::<desktop::DesktopTakeRequest>()
        .register_mut::<desktop::DesktopPermission>()
        .register_mut::<desktop::HostDesktopStatusInfo>()
        .register_mut::<desktop::DesktopStatusInfo>();
    // model
    t.register_mut::<model::Project>()
        .register_mut::<model::Node>()
        .register_mut::<model::NodeCapabilities>()
        .register_mut::<model::BranchLease>()
        .register_mut::<model::CasSnapshotMeta>()
        .register_mut::<model::Work>()
        .register_mut::<model::StartedBy>()
        .register_mut::<model::AgentMessageKind>()
        .register_mut::<model::Block>()
        .register_mut::<plans::PlanEntry>()
        .register_mut::<plans::PlanStatus>()
        .register_mut::<plans::PlanSummary>()
        .register_mut::<model::BlockDependency>()
        .register_mut::<model::SessionEvent>()
        .register_mut::<model::PullRequest>()
        .register_mut::<model::ForgeKind>()
        .register_mut::<model::HarnessProfileMeta>()
        .register_mut::<model::Workspace>();
    // cas / config
    t.register_mut::<artifacts::Artifact>()
        .register_mut::<artifacts::ArtifactKind>()
        .register_mut::<artifacts::ArtifactList>()
        .register_mut::<artifacts::MoveArtifactRequest>()
        .register_mut::<artifacts::ArtifactViewUrl>();

    t.register_mut::<dashboards::DashboardMode>()
        .register_mut::<dashboards::DashboardEvent>()
        .register_mut::<dashboards::Dashboard>()
        .register_mut::<dashboards::UpdateDashboardRequest>()
        .register_mut::<dashboards::CallDashboardRequest>()
        .register_mut::<dashboards::DashboardResult>()
        .register_mut::<dashboards::DashboardViewUrl>()
        .register_mut::<dashboards::DashboardLogLine>();

    t.register_mut::<commands::AgentCommand>()
        .register_mut::<commands::AgentCommands>();

    t.register_mut::<models::AgentModel>()
        .register_mut::<models::AgentModels>()
        .register_mut::<models::HelperAgent>();

    t.register_mut::<collab::BringIn>()
        .register_mut::<collab::Incoming>()
        .register_mut::<collab::Restack>()
        .register_mut::<collab::RestackRequest>()
        .register_mut::<collab::GraphTag>();

    t.register_mut::<credentials::CredentialPreset>()
        .register_mut::<credentials::Credential>()
        .register_mut::<credentials::CredentialUse>()
        .register_mut::<credentials::SaveCredentialRequest>()
        .register_mut::<credentials::LoginPreview>()
        .register_mut::<credentials::CheckCredentialRequest>()
        .register_mut::<credentials::CredentialCheck>()
        .register_mut::<credentials::AnswerCredentialRequest>()
        .register_mut::<model::CredentialPolicy>()
        .register_mut::<model::GrantState>();

    t.register_mut::<tasks::TaskSpec>()
        .register_mut::<tasks::Task>()
        .register_mut::<tasks::TaskAction>();

    t.register_mut::<cas::CasManifest>()
        .register_mut::<config::RepoConfig>()
        .register_mut::<config::CodeGraphRepoConfig>();
    // codegraph
    t.register_mut::<codegraph::CodeGraphState>()
        .register_mut::<codegraph::CodeGraphConfig>()
        .register_mut::<codegraph::UpdateCodeGraphConfigRequest>()
        .register_mut::<codegraph::TriggerCodeGraphIndexRequest>()
        .register_mut::<codegraph::IndexedBranch>()
        .register_mut::<codegraph::ScipStatus>()
        .register_mut::<codegraph::CodeGraphWarning>()
        .register_mut::<codegraph::CodeGraphStatus>()
        .register_mut::<codegraph::EdgeProvenance>()
        .register_mut::<codegraph::GraphSymbol>()
        .register_mut::<codegraph::GraphEdge>()
        .register_mut::<codegraph::GraphHit>()
        .register_mut::<codegraph::GraphPath>()
        .register_mut::<codegraph::SourceSnippet>()
        .register_mut::<codegraph::CodeGraphQueryKind>()
        .register_mut::<codegraph::CodeGraphQueryRequest>()
        .register_mut::<codegraph::CodeGraphQueryResponse>();
    // api
    t.register_mut::<api::ApiError>()
        .register_mut::<api::LoginRequest>()
        .register_mut::<api::LoginResponse>()
        .register_mut::<api::HealthResponse>()
        .register_mut::<link::NodeLink>()
        .register_mut::<api::CreateProjectRequest>()
        .register_mut::<api::CreateBlockRequest>()
        .register_mut::<api::UpdateBlockRequest>()
        .register_mut::<api::BlockAction>()
        .register_mut::<api::BlockActionRequest>()
        .register_mut::<api::MoveChat>()
        .register_mut::<api::PromptRequest>()
        .register_mut::<api::CreateJoinTokenRequest>()
        .register_mut::<api::JoinTokenResponse>()
        .register_mut::<api::ForceUnlockRequest>()
        .register_mut::<api::PrAction>()
        .register_mut::<api::PrActionRequest>()
        .register_mut::<api::BranchGraph>()
        .register_mut::<api::GraphCommitsRequest>()
        .register_mut::<api::CommitCiState>()
        .register_mut::<api::CommitCiCheck>()
        .register_mut::<api::CommitCi>()
        .register_mut::<api::CommitCiUpdate>()
        .register_mut::<api::LaneCommits>()
        .register_mut::<api::BranchLane>()
        .register_mut::<api::BlockDetail>()
        .register_mut::<api::ProjectSyncResponse>()
        .register_mut::<api::HarnessProfileSecretInput>()
        .register_mut::<api::UpsertHarnessProfileRequest>()
        .register_mut::<api::HubSettings>()
        .register_mut::<api::UpdateHubSettingsRequest>()
        .register_mut::<api::NodeConfigView>()
        .register_mut::<api::UpdateNodeConfigRequest>()
        .register_mut::<agents::AgentLimits>()
        .register_mut::<sync::SyncMode>()
        .register_mut::<sync::BranchSyncView>()
        .register_mut::<api::GitHost>()
        .register_mut::<api::UpsertGitHostRequest>()
        .register_mut::<api::GitHostCheck>()
        .register_mut::<api::GitSshKey>()
        .register_mut::<api::SetGitSshKeyRequest>()
        .register_mut::<api::UpdateProjectRequest>()
        .register_mut::<api::BranchCompare>()
        .register_mut::<api::CreateBranchRequest>()
        .register_mut::<api::PullBranchRequest>()
        .register_mut::<api::AgentSyncReport>()
        .register_mut::<api::AgentEntryContent>()
        .register_mut::<api::MergeBranchesRequest>()
        .register_mut::<api::MergePreviewRequest>()
        .register_mut::<api::FollowBaseRequest>()
        .register_mut::<api::ArchiveBranchesRequest>()
        .register_mut::<api::MergeBranchesResponse>()
        .register_mut::<api::PushBranchRequest>()
        .register_mut::<api::PushBranchResponse>()
        .register_mut::<api::UndoPoint>()
        .register_mut::<api::GoBackRequest>()
        .register_mut::<api::OriginRewrite>()
        .register_mut::<api::RewriteChoice>()
        .register_mut::<api::ResolveRewriteRequest>()
        .register_mut::<api::ResolveRewriteResponse>()
        .register_mut::<api::RewindPreview>()
        .register_mut::<api::OtherChanges>()
        .register_mut::<api::CodeVersion>()
        .register_mut::<api::CodeTree>()
        .register_mut::<api::CodeFile>()
        .register_mut::<api::CodeDiff>()
        .register_mut::<api::CommitInfo>()
        .register_mut::<api::RefreshCodeRequest>()
        .register_mut::<api::RewindRequest>()
        .register_mut::<api::SteerResponse>()
        .register_mut::<api::OpenEditRequest>()
        .register_mut::<api::EditSession>()
        .register_mut::<api::FileEdit>()
        .register_mut::<api::SaveFilesRequest>()
        .register_mut::<api::SaveFilesResponse>()
        .register_mut::<api::CommitRequest>()
        .register_mut::<api::CommitOutcome>()
        .register_mut::<api::PendingCommit>()
        .register_mut::<api::SuggestCommitRequest>()
        .register_mut::<api::CommitSuggestion>()
        .register_mut::<api::CommitGroup>()
        .register_mut::<api::BranchUsage>()
        .register_mut::<api::DeleteBranchesRequest>()
        .register_mut::<api::DeleteBranchesResponse>()
        .register_mut::<api::AgentAccess>()
        .register_mut::<api::SharedAgentAccess>()
        .register_mut::<api::UpdateAgentAccessRequest>()
        .register_mut::<api::AgentConfigItem>()
        .register_mut::<api::ImportAgentConfigRequest>()
        .register_mut::<api::Page<model::Block>>();
    // sandboxes
    t.register_mut::<sandboxes::SandboxBackendKind>()
        .register_mut::<sandboxes::BackendFamily>()
        .register_mut::<sandboxes::BackendRoute>()
        .register_mut::<sandboxes::BackendStatus>()
        .register_mut::<sandboxes::SandboxCapabilities>()
        .register_mut::<sandboxes::SandboxBackend>()
        .register_mut::<sandboxes::CreateSandboxBackendRequest>()
        .register_mut::<sandboxes::UpdateSandboxBackendRequest>()
        .register_mut::<sandboxes::BackendTestResult>()
        .register_mut::<sandboxes::ProvisionSandboxRequest>()
        .register_mut::<sandboxes::IncusSettings>()
        .register_mut::<sandboxes::OciSettings>()
        .register_mut::<sandboxes::TartSettings>()
        .register_mut::<sandboxes::BuiltInCapability>()
        .register_mut::<config::SandboxRepoConfig>()
        .register_mut::<config::IncusRepoConfig>()
        .register_mut::<config::OciRepoConfig>()
        .register_mut::<config::TartRepoConfig>();
    // users / auth
    t.register_mut::<users::UserRole>()
        .register_mut::<users::User>()
        .register_mut::<users::OidcMethod>()
        .register_mut::<users::AuthMethods>()
        .register_mut::<users::UserToken>()
        .register_mut::<users::CreateUserTokenRequest>()
        .register_mut::<users::CreateUserTokenResponse>()
        .register_mut::<users::ChangePasswordRequest>()
        .register_mut::<users::CreateUserRequest>()
        .register_mut::<users::UpdateUserRequest>()
        .register_mut::<users::UpdateProfileRequest>();
    // oauth / mcp
    t.register_mut::<oauth::OAuthConsentScope>()
        .register_mut::<oauth::OAuthConsentInfo>()
        .register_mut::<oauth::OAuthDecisionRequest>()
        .register_mut::<oauth::OAuthDecisionResponse>()
        .register_mut::<oauth::OAuthGrant>();
    // voice
    t.register_mut::<voice::VoiceProvider>()
        .register_mut::<voice::VoiceProviderInfo>()
        .register_mut::<voice::VoiceSettings>()
        .register_mut::<voice::SaveVoiceSettingsRequest>()
        .register_mut::<voice::TranscribeResponse>();
    // events
    t.register_mut::<events::ServerEvent>();
    t
}
