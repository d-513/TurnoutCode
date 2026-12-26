//! Native Code Graph contracts: configuration, observable indexing status, optional automatic SCIP
//! metadata, and graph query DTOs (`explore`, `impact`, `callers`, `callees`, `path`, `search`, `symbol`).

use crate::ids::ProjectId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The agent guide for using Turnout Code Graph, adapted from SpannerCG's `SKILL.md`.
pub const SKILL: &str = include_str!("codegraph/SKILL.md");
/// Written to `<state_dir>/skills/codegraph/SKILL.md` on nodes and referenced when enabled.
pub const SKILL_PATH: &str = "skills/codegraph/SKILL.md";

/// Route path templates relative to [`crate::api::API_PREFIX`].
pub mod routes {
    pub const PROJECT_CODEGRAPH: &str = "/projects/{project_id}/codegraph";
    pub const PROJECT_CODEGRAPH_INDEX: &str = "/projects/{project_id}/codegraph/index";
    pub const PROJECT_CODEGRAPH_QUERY: &str = "/projects/{project_id}/codegraph/query";
}

/// Default per-file size cap (1 MiB) when extracting source files.
pub const DEFAULT_MAX_FILE_BYTES: u64 = 1024 * 1024;
/// Maximum SCIP payload returned from a node over iroh RPC (12 MiB, below the 16 MiB frame limit).
pub const MAX_SCIP_RPC_BYTES: usize = 12 * 1024 * 1024;

/// High-level state of a project's Code Graph.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum CodeGraphState {
    #[default]
    Disabled,
    Idle,
    Indexing,
    Error,
}

impl CodeGraphState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Idle => "idle",
            Self::Indexing => "indexing",
            Self::Error => "error",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "idle" => Self::Idle,
            "indexing" => Self::Indexing,
            "error" => Self::Error,
            _ => Self::Disabled,
        }
    }
}

/// Per-project Code Graph settings stored on the Hub (opt-in, disabled by default).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct CodeGraphConfig {
    pub enabled: bool,
    /// Optionally run available compiler SCIP indexers (`rust-analyzer`, `scip-typescript`,
    /// `scip-go`, `scip-python`) automatically on a connected node holding the default branch.
    pub scip_enabled: bool,
    /// Skip files larger than this byte cap.
    #[specta(type = specta_typescript::Number)]
    pub max_file_bytes: u64,
    /// Additional glob/path prefix exclusions beyond built-in vendor/build ignores.
    pub exclude_globs: Vec<String>,
}

impl Default for CodeGraphConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            scip_enabled: false,
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
            exclude_globs: Vec::new(),
        }
    }
}

/// `PATCH /projects/{project_id}/codegraph`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct UpdateCodeGraphConfigRequest {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub scip_enabled: Option<bool>,
    #[serde(default)]
    #[specta(optional, type = Option<specta_typescript::Number>)]
    pub max_file_bytes: Option<u64>,
    #[serde(default)]
    pub exclude_globs: Option<Vec<String>>,
}

/// `POST /projects/{project_id}/codegraph/index`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct TriggerCodeGraphIndexRequest {
    /// Specific branch to warm; `None` indexes the default branch and warms active branches.
    #[serde(default)]
    pub branch: Option<String>,
    /// Ignore the content-addressed extraction cache and re-parse files.
    #[serde(default)]
    pub force: bool,
}

/// Summary of the default base branch or a tracked active branch overlay.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct IndexedBranch {
    pub branch: String,
    pub commit_sha: String,
    #[specta(type = specta_typescript::Number)]
    pub indexed_at: i64,
    /// For the base branch: total indexed files. For other branches: files differing from base.
    pub file_count: u32,
    pub symbol_count: u32,
    pub edge_count: u32,
    /// Uncommitted files currently included in this branch's index/overlay.
    #[serde(default)]
    pub dirty_count: u32,
    /// True for the primary base branch stored in SQLite; false for lightweight diff-overlaid branches.
    #[serde(default)]
    pub is_base: bool,
}

/// Compiler-verified SCIP overlay status for a project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct ScipStatus {
    pub tool_name: Option<String>,
    pub tool_version: Option<String>,
    #[specta(type = specta_typescript::Number)]
    pub imported_at: i64,
    pub covered_files: u32,
    pub scip_edges: u32,
}

/// Parse warning or non-fatal issue recorded during indexing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct CodeGraphWarning {
    pub branch: String,
    pub file_path: String,
    pub message: String,
    #[specta(type = specta_typescript::Number)]
    pub at: i64,
}

/// Full observable state of a project's Code Graph (`GET /projects/{project_id}/codegraph`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct CodeGraphStatus {
    pub project_id: ProjectId,
    pub config: CodeGraphConfig,
    pub state: CodeGraphState,
    /// Human-readable phase while `state == Indexing` (e.g. `scanning`, `extracting`, `resolving`, `scip`).
    pub phase: Option<String>,
    pub files_done: u32,
    pub files_total: u32,
    pub file_count: u32,
    pub symbol_count: u32,
    pub edge_count: u32,
    /// Language name -> indexed file count.
    pub languages: BTreeMap<String, u32>,
    pub branches: Vec<IndexedBranch>,
    pub scip: Option<ScipStatus>,
    /// Exact bytes on disk for `<data_dir>/codegraph/<project_id>.db` (+ WAL/SHM).
    #[specta(type = specta_typescript::Number)]
    pub disk_bytes: u64,
    #[specta(type = Option<specta_typescript::Number>)]
    pub last_indexed_at: Option<i64>,
    #[specta(type = Option<specta_typescript::Number>)]
    pub last_duration_ms: Option<u64>,
    pub last_error: Option<String>,
    pub warnings: Vec<CodeGraphWarning>,
}

/// Edge provenance (`tree_sitter` heuristic vs compiler-verified `scip`).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type,
)]
#[serde(rename_all = "snake_case")]
pub enum EdgeProvenance {
    #[default]
    TreeSitter,
    Scip,
}

impl EdgeProvenance {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TreeSitter => "tree_sitter",
            Self::Scip => "scip",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "scip" => Self::Scip,
            _ => Self::TreeSitter,
        }
    }
}

/// A symbol returned by Code Graph queries.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct GraphSymbol {
    pub id: String,
    pub file_path: String,
    pub language: String,
    pub kind: String,
    pub name: String,
    pub qualified_name: String,
    pub start_line: u32,
    pub end_line: u32,
    pub visibility: Option<String>,
    pub is_exported: bool,
    pub is_async: bool,
    pub is_test: bool,
    pub signature: Option<String>,
    pub docstring: Option<String>,
    /// True if this symbol comes from uncommitted working-tree changes.
    pub dirty: bool,
}

/// A directed edge between two symbols.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct GraphEdge {
    pub source_id: String,
    pub source_name: String,
    pub source_file: String,
    pub target_id: String,
    pub target_name: String,
    pub target_file: String,
    pub kind: String,
    pub provenance: EdgeProvenance,
    pub line: Option<u32>,
}

/// A symbol reached during traversal (`callers`, `callees`, `impact`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct GraphHit {
    pub symbol: GraphSymbol,
    pub depth: u32,
    pub edge_kind: String,
    pub provenance: EdgeProvenance,
    pub via: Option<String>,
}

/// A shortest call/reference path between two symbols.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct GraphPath {
    pub from_id: String,
    pub to_id: String,
    pub steps: Vec<GraphSymbol>,
    pub edges: Vec<GraphEdge>,
}

/// Line-numbered verbatim source snippet grouped by file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct SourceSnippet {
    pub file_path: String,
    pub start_line: u32,
    pub end_line: u32,
    pub dirty: bool,
    /// Verbatim lines prefixed with `<line>\t<code>`.
    pub content: String,
}

/// Query kind for `POST /projects/{id}/codegraph/query`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum CodeGraphQueryKind {
    Explore,
    Impact,
    Callers,
    Callees,
    Path,
    Search,
    Symbol,
}

/// Request body for `POST /projects/{id}/codegraph/query`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct CodeGraphQueryRequest {
    pub kind: CodeGraphQueryKind,
    /// Natural-language question, symbol name, file path, or symbol ID.
    pub query: String,
    /// Destination symbol for `path` queries.
    #[serde(default)]
    pub target: Option<String>,
    /// Branch to query (defaults to project's default branch).
    #[serde(default)]
    pub branch: Option<String>,
    /// Optional symbol kind filter (`function`, `method`, `struct`, `class`, ...).
    #[serde(default)]
    pub symbol_kind: Option<String>,
    /// Max traversal depth (default 3, clamped 1..=8).
    #[serde(default)]
    pub max_depth: Option<u32>,
    /// Max results per section (default 20, clamped 1..=100).
    #[serde(default)]
    pub limit: Option<u32>,
    /// Max characters of verbatim source snippets returned by `explore`/`symbol` (default 14000).
    #[serde(default)]
    pub budget_chars: Option<u32>,
    /// Include uncommitted working-tree changes on the queried branch (default `true`).
    #[serde(default = "default_true")]
    pub include_uncommitted: bool,
}

fn default_true() -> bool {
    true
}

/// Structured + pre-rendered response for Code Graph queries (used by both Web UI and MCP tools).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct CodeGraphQueryResponse {
    pub kind: CodeGraphQueryKind,
    pub branch: Option<String>,
    pub commit_sha: Option<String>,
    /// Number of uncommitted working-tree files included in this answer.
    pub dirty_files_overlaid: u32,
    pub symbols: Vec<GraphSymbol>,
    pub callers: Vec<GraphHit>,
    pub callees: Vec<GraphHit>,
    pub paths: Vec<GraphPath>,
    pub tests: Vec<GraphSymbol>,
    pub snippets: Vec<SourceSnippet>,
    pub notes: Vec<String>,
    /// Compact text rendering sent directly to coding agents via MCP.
    pub rendered: String,
}
