//! Internal graph representation for extracted symbols, edges, and unresolved cross-file references.

use serde::{Deserialize, Serialize};
use turnout_protocol::codegraph::{EdgeProvenance, GraphSymbol};

/// Deterministic node ID: `file:<path>` for file nodes, `<kind>:<32-hex-blake3>` for symbols.
pub fn file_node_id(file_path: &str) -> String {
    format!("file:{file_path}")
}

pub fn symbol_node_id(
    file_path: &str,
    kind: &str,
    qualified_name: &str,
    start_line: u32,
) -> String {
    let mut h = blake3::Hasher::new();
    h.update(file_path.as_bytes());
    h.update(b":");
    h.update(kind.as_bytes());
    h.update(b":");
    h.update(qualified_name.as_bytes());
    h.update(b":");
    h.update(start_line.to_string().as_bytes());
    let digest = h.finalize();
    let hex_str = hex::encode(&digest.as_bytes()[..16]);
    format!("{kind}:{hex_str}")
}

/// Deterministic fingerprint for a branch's working tree (commit SHA + sorted files + dirty flags).
pub fn compute_tree_hash(commit_sha: &str, files: &[FileInput]) -> String {
    let mut sorted: Vec<(&str, &str, bool)> = files
        .iter()
        .map(|f| (f.file_path.as_str(), f.content_hash.as_str(), f.dirty))
        .collect();
    sorted.sort_unstable();
    let mut h = blake3::Hasher::new();
    h.update(commit_sha.as_bytes());
    h.update(b"\0");
    for (path, hash, dirty) in sorted {
        h.update(path.as_bytes());
        h.update(b"\0");
        h.update(hash.as_bytes());
        h.update(if dirty { b":1\n" } else { b":0\n" });
    }
    h.finalize().to_hex().to_string()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolNode {
    pub id: String,
    pub file_path: String,
    pub language: String,
    pub kind: String,
    pub name: String,
    pub qualified_name: String,
    pub start_line: u32,
    pub end_line: u32,
    pub start_col: u32,
    pub end_col: u32,
    pub visibility: Option<String>,
    pub is_exported: bool,
    pub is_async: bool,
    pub is_test: bool,
    pub signature: Option<String>,
    pub docstring: Option<String>,
}

impl SymbolNode {
    pub fn to_graph_symbol(&self, dirty: bool) -> GraphSymbol {
        GraphSymbol {
            id: self.id.clone(),
            file_path: self.file_path.clone(),
            language: self.language.clone(),
            kind: self.kind.clone(),
            name: self.name.clone(),
            qualified_name: self.qualified_name.clone(),
            start_line: self.start_line,
            end_line: self.end_line,
            visibility: self.visibility.clone(),
            is_exported: self.is_exported,
            is_async: self.is_async,
            is_test: self.is_test,
            signature: self.signature.clone(),
            docstring: self.docstring.clone(),
            dirty,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct GraphEdgeRow {
    pub source_id: String,
    pub target_id: String,
    pub kind: String,
    pub provenance: EdgeProvenance,
    pub line: Option<u32>,
}

/// An unresolved symbol reference discovered during per-file extraction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnresolvedRef {
    pub from_id: String,
    /// `calls`, `imports`, `extends`, `implements`, `instantiates`, `references`, `decorates`.
    pub kind: String,
    /// Raw reference name (e.g. `foo`, `Bar::baz`, `./utils`, `crate::db::projects`).
    pub target_name: String,
    /// Optional receiver/qualifier hint (e.g. `self`, `Store`, `auth`).
    pub qualifier: Option<String>,
    pub line: u32,
}

/// Content-addressed extraction result for a single file (pure function of `(file_path, content)`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileExtraction {
    pub file_path: String,
    pub language: String,
    pub nodes: Vec<SymbolNode>,
    pub local_edges: Vec<GraphEdgeRow>,
    pub unresolved_refs: Vec<UnresolvedRef>,
    pub warnings: Vec<String>,
}

/// Input file for indexing (committed blob or uncommitted working-tree file).
#[derive(Clone, Debug)]
pub struct FileInput {
    pub file_path: String,
    /// Content hash (Git blob OID or BLAKE3 hex) used to hit the content-addressed parse cache.
    pub content_hash: String,
    pub size_bytes: u64,
    /// True when this file comes from uncommitted working-tree changes rather than the Git commit.
    pub dirty: bool,
}

/// File delta overlaid on top of the indexed base branch during queries (either a committed
/// feature-branch diff or an uncommitted working-tree edit).
#[derive(Clone, Debug)]
pub enum DirtyFile {
    /// Added or modified file content relative to the indexed base branch.
    Modified {
        content: String,
        content_hash: Option<String>,
        /// True when this file is uncommitted in the working tree.
        uncommitted: bool,
    },
    /// File removed relative to the indexed base branch.
    Deleted { uncommitted: bool },
}
