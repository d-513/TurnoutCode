//! Native Code Graph contracts: configuration, observable indexing status, SCIP overlay metadata,
//! and graph query DTOs (`explore`, `impact`, `callers`, `callees`, `path`, `search`, `symbol`).

use crate::ids::ProjectId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Route path templates relative to [`crate::api::API_PREFIX`].
pub mod routes {
    pub const PROJECT_CODEGRAPH: &str = "/projects/{project_id}/codegraph";
    pub const PROJECT_CODEGRAPH_INDEX: &str = "/projects/{project_id}/codegraph/index";
    pub const PROJECT_CODEGRAPH_SCIP: &str = "/projects/{project_id}/codegraph/scip";
    pub const PROJECT_CODEGRAPH_QUERY: &str = "/projects/{project_id}/codegraph/query";
    pub const CODEGRAPH_REPOS: &str = "/codegraph/repos";
    pub const CODEGRAPH_QUERY: &str = "/codegraph/query";
}

/// Default per-file size cap (1 MiB) when extracting source files.
pub const DEFAULT_MAX_FILE_BYTES: u64 = 1024 * 1024;
/// Maximum SCIP payload accepted over HTTP (64 MiB).
pub const MAX_SCIP_BYTES: usize = 64 * 1024 * 1024;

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
    /// Allow this project to participate in cross-project queries (and query other enabled repos).
    pub cross_project: bool,
    /// Index every non-archived branch, not just the default branch and active branches.
    pub index_all_branches: bool,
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
            cross_project: true,
            index_all_branches: false,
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
    pub cross_project: Option<bool>,
    #[serde(default)]
    pub index_all_branches: Option<bool>,
    #[serde(default)]
    #[specta(optional, type = Option<specta_typescript::Number>)]
    pub max_file_bytes: Option<u64>,
    #[serde(default)]
    pub exclude_globs: Option<Vec<String>>,
}

/// `POST /projects/{project_id}/codegraph/index`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct TriggerCodeGraphIndexRequest {
    /// Specific branch to index; `None` indexes the configured branch set.
    #[serde(default)]
    pub branch: Option<String>,
    /// Ignore the content-addressed extraction cache and re-parse files.
    #[serde(default)]
    pub force: bool,
}

/// One indexed branch summary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct IndexedBranch {
    pub branch: String,
    pub commit_sha: String,
    #[specta(type = specta_typescript::Number)]
    pub indexed_at: i64,
    pub file_count: u32,
    pub symbol_count: u32,
    pub edge_count: u32,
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
    /// Human-readable phase while `state == Indexing` (e.g. `scanning`, `extracting`, `resolving`).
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

/// Summary of an enabled repository for cross-project listing (`GET /codegraph/repos`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct CodeGraphRepoSummary {
    pub project_id: ProjectId,
    pub project_name: String,
    pub default_branch: String,
    pub state: CodeGraphState,
    pub cross_project: bool,
    pub file_count: u32,
    pub symbol_count: u32,
    pub edge_count: u32,
    pub languages: BTreeMap<String, u32>,
    pub has_scip: bool,
    #[specta(type = specta_typescript::Number)]
    pub disk_bytes: u64,
    #[specta(type = Option<specta_typescript::Number>)]
    pub last_indexed_at: Option<i64>,
}

/// Result of importing a SCIP index (`POST /projects/{project_id}/codegraph/scip`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct ImportScipResponse {
    pub scip: ScipStatus,
    pub status: CodeGraphStatus,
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
    pub project_id: Option<ProjectId>,
    pub project_name: Option<String>,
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
    /// True if this symbol was overlaid from uncommitted working-tree changes.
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

/// Query kind for `POST /projects/{id}/codegraph/query` and `POST /codegraph/query`.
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

/// Unified query request for project-level and cross-project Code Graph queries.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct CodeGraphQueryRequest {
    pub kind: CodeGraphQueryKind,
    /// Natural-language query, symbol name/ID, or file path (for `path`, this is the source symbol).
    pub query: String,
    /// Destination symbol for `path` queries.
    #[serde(default)]
    pub target: Option<String>,
    /// Branch to query; `None` defaults to the project's default branch.
    #[serde(default)]
    pub branch: Option<String>,
    /// Optional project name or ID for cross-project queries (`POST /codegraph/query`).
    #[serde(default)]
    pub project: Option<String>,
    /// Optional symbol kind filter for `search` (`function`, `struct`, `class`, `method`, ...).
    #[serde(default)]
    pub symbol_kind: Option<String>,
    /// Traversal depth for `impact`, `callers`, `callees`, `path` (default 3, max 8).
    #[serde(default)]
    pub max_depth: Option<u32>,
    /// Result limit (default 20, max 100).
    #[serde(default)]
    pub limit: Option<u32>,
    /// Character budget for source snippets in `explore` (default 14000).
    #[serde(default)]
    pub budget_chars: Option<u32>,
    /// Layer uncommitted files from the branch's latest CAS snapshot on top of the indexed commit.
    #[serde(default = "default_true")]
    pub include_uncommitted: bool,
    /// Include cross-project results when querying across repos.
    #[serde(default)]
    pub cross_project: bool,
}

fn default_true() -> bool {
    true
}

/// Unified structured response returned by Code Graph queries (plus compact formatted markdown
/// suitable for direct MCP / CLI display).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct CodeGraphQueryResponse {
    pub kind: CodeGraphQueryKind,
    pub branch: Option<String>,
    pub commit_sha: Option<String>,
    /// Number of uncommitted files overlaid on top of the base commit for this query.
    pub dirty_files_overlaid: u32,
    /// Primary matched symbols (for `explore`, `search`, `symbol`, or anchor symbols for `impact`/`callers`).
    pub symbols: Vec<GraphSymbol>,
    /// Incoming callers/dependents (direct & transitive).
    pub callers: Vec<GraphHit>,
    /// Outgoing callees/dependencies (direct & transitive).
    pub callees: Vec<GraphHit>,
    /// Call/reference paths discovered between focal symbols or for `path`.
    pub paths: Vec<GraphPath>,
    /// Affected test functions/files discovered by `explore` or `impact`.
    pub tests: Vec<GraphSymbol>,
    /// Verbatim line-numbered source snippets (budget-capped).
    pub snippets: Vec<SourceSnippet>,
    /// Non-fatal notes (e.g. "branch not yet indexed; showing live parse", "truncated to budget").
    pub notes: Vec<String>,
    /// Compact text rendering ready for agents and CLI output.
    pub rendered: String,
}
