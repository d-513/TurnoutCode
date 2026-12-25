//! Native Rust Code Graph engine for Turnout Code.
//!
//! - Zero external services (no Spanner, no Docker, no Node.js).
//! - Native tree-sitter extraction for 11 languages + zero-dependency SCIP protobuf/JSON ingestion.
//! - Content-addressed per-project SQLite + FTS5 graph store (`<data_dir>/codegraph/<project_id>.db`).
//! - On-the-fly uncommitted working-tree overlay + compound `explore`, `impact`, `callers`,
//!   `callees`, `path`, `search`, and `symbol` queries.

pub mod extract;
pub mod filter;
pub mod query;
pub mod resolve;
pub mod scip;
pub mod store;
pub mod types;

pub use extract::{SUPPORTED_LANGUAGES, extract_file};
pub use filter::{detect_language, is_likely_binary, is_test_file, should_skip_path};
pub use query::{QueryContext, render_response, run_query};
pub use scip::{ScipIndex, ScipResolvedEdge, distill_scip_edges, parse_scip};
pub use store::{BranchIndexSummary, CodeGraphStore, IndexProgress, StoreStats};
pub use types::{DirtyFile, FileExtraction, FileInput, GraphEdgeRow, SymbolNode, UnresolvedRef};

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use tempfile::TempDir;
    use turnout_protocol::codegraph::{CodeGraphQueryKind, CodeGraphQueryRequest, EdgeProvenance};
    use turnout_protocol::ids::ProjectId;

    fn hash_str(s: &str) -> String {
        blake3::hash(s.as_bytes()).to_hex().to_string()
    }

    #[tokio::test]
    async fn end_to_end_index_cache_overlay_scip_and_queries() {
        let dir = TempDir::new().unwrap();
        let store = CodeGraphStore::new(dir.path().join("proj.db"));

        let mut repo: HashMap<String, String> = HashMap::new();
        repo.insert(
            "src/auth.rs".into(),
            "pub fn verify_token(tok: &str) -> bool { !tok.is_empty() }\n".into(),
        );
        repo.insert(
            "src/api.rs".into(),
            "use crate::auth::verify_token;\npub fn handle_login(tok: &str) -> bool { verify_token(tok) }\n".into(),
        );
        repo.insert(
            "tests/auth_test.rs".into(),
            "use crate::api::handle_login;\n#[test]\nfn test_login_flow() { assert!(handle_login(\"abc\")); }\n".into(),
        );

        let files: Vec<FileInput> = repo
            .iter()
            .map(|(p, c)| FileInput {
                file_path: p.clone(),
                content_hash: hash_str(c),
                size_bytes: c.len() as u64,
            })
            .collect();

        // 1. First index parses all 3 files.
        let s1 = store
            .index_branch(
                "main",
                "1111111111111111111111111111111111111111",
                &files,
                false,
                |f| {
                    let bytes = repo[&f.file_path].as_bytes().to_vec();
                    async move { Ok(bytes) }
                },
                |_| {},
            )
            .await
            .unwrap();
        assert_eq!(s1.file_count, 3);
        assert_eq!(s1.parsed_files, 3);
        assert_eq!(s1.cache_hits, 0);
        assert!(!s1.skipped_unchanged);

        // 2. Re-indexing same commit skips immediately.
        let s2 = store
            .index_branch(
                "main",
                "1111111111111111111111111111111111111111",
                &files,
                false,
                |_| async { panic!("should not read unchanged commit") },
                |_| {},
            )
            .await
            .unwrap();
        assert!(s2.skipped_unchanged);

        // 3. Indexing a new branch with identical file hashes hits blob_cache for all 3 files (0 parses!).
        let s3 = store
            .index_branch(
                "feat/x",
                "2222222222222222222222222222222222222222",
                &files,
                false,
                |_| async { panic!("blob_cache should satisfy all unchanged files") },
                |_| {},
            )
            .await
            .unwrap();
        assert_eq!(s3.cache_hits, 3);
        assert_eq!(s3.parsed_files, 0);

        let ctx = QueryContext {
            project_id: ProjectId::new(),
            project_name: "demo".into(),
            branch: "main".into(),
            dirty_files: HashMap::new(),
        };

        // 4. Impact query finds transitive callers AND exact test function!
        let impact = run_query(
            &store,
            &ctx,
            &CodeGraphQueryRequest {
                kind: CodeGraphQueryKind::Impact,
                query: "verify_token".into(),
                target: None,
                branch: Some("main".into()),
                project: None,
                symbol_kind: None,
                max_depth: Some(4),
                limit: Some(20),
                budget_chars: None,
                include_uncommitted: false,
                cross_project: false,
            },
            |p| {
                let c = repo.get(p).cloned();
                async move { c }
            },
        )
        .await
        .unwrap();
        assert!(
            impact
                .callers
                .iter()
                .any(|h| h.symbol.name == "handle_login")
        );
        assert!(impact.tests.iter().any(|t| t.name == "test_login_flow"));

        // 5. Explore query returns symbols, callers, tests, and line-numbered source snippets.
        let explore = run_query(
            &store,
            &ctx,
            &CodeGraphQueryRequest {
                kind: CodeGraphQueryKind::Explore,
                query: "verify_token".into(),
                target: None,
                branch: Some("main".into()),
                project: None,
                symbol_kind: None,
                max_depth: Some(3),
                limit: Some(10),
                budget_chars: Some(8000),
                include_uncommitted: false,
                cross_project: false,
            },
            |p| {
                let c = repo.get(p).cloned();
                async move { c }
            },
        )
        .await
        .unwrap();
        assert!(!explore.symbols.is_empty());
        assert!(!explore.snippets.is_empty());
        assert!(
            explore.snippets[0]
                .content
                .contains("1\tpub fn verify_token")
        );

        // 6. Uncommitted dirty overlay reflects new symbol & verbatim dirty snippet immediately!
        let mut dirty_ctx = ctx.clone();
        dirty_ctx.dirty_files.insert(
            "src/auth.rs".into(),
            DirtyFile::Modified {
                content: "pub fn verify_token(tok: &str) -> bool { tok.len() > 3 }\npub fn revoke_token(tok: &str) {}\n".into(),
            },
        );
        let dirty_explore = run_query(
            &store,
            &dirty_ctx,
            &CodeGraphQueryRequest {
                kind: CodeGraphQueryKind::Explore,
                query: "revoke_token".into(),
                target: None,
                branch: Some("main".into()),
                project: None,
                symbol_kind: None,
                max_depth: Some(2),
                limit: Some(10),
                budget_chars: Some(4000),
                include_uncommitted: true,
                cross_project: false,
            },
            |p| {
                let c = repo.get(p).cloned();
                async move { c }
            },
        )
        .await
        .unwrap();
        assert_eq!(dirty_explore.dirty_files_overlaid, 1);
        assert!(
            dirty_explore
                .symbols
                .iter()
                .any(|s| s.name == "revoke_token" && s.dirty)
        );
        assert!(
            dirty_explore
                .snippets
                .iter()
                .any(|sn| sn.dirty && sn.content.contains("revoke_token"))
        );

        // 7. SCIP import upgrades edge provenance to Scip!
        let scip_json = serde_json::json!({
            "metadata": { "tool_info": { "name": "rust-analyzer", "version": "0.3" } },
            "documents": [
                {
                    "relative_path": "src/auth.rs",
                    "occurrences": [{ "range": [0, 7, 19], "symbol": "rust auth/verify_token().", "symbol_roles": 1 }]
                },
                {
                    "relative_path": "src/api.rs",
                    "occurrences": [{ "range": [1, 40, 52], "symbol": "rust auth/verify_token().", "symbol_roles": 0 }]
                }
            ]
        });
        let scip_status = store
            .import_scip(scip_json.to_string().as_bytes(), None, Some("main"))
            .await
            .unwrap();
        assert_eq!(scip_status.tool_name.as_deref(), Some("rust-analyzer"));
        assert_eq!(scip_status.covered_files, 2);

        let callers = run_query(
            &store,
            &ctx,
            &CodeGraphQueryRequest {
                kind: CodeGraphQueryKind::Callers,
                query: "verify_token".into(),
                target: None,
                branch: Some("main".into()),
                project: None,
                symbol_kind: None,
                max_depth: Some(2),
                limit: Some(10),
                budget_chars: None,
                include_uncommitted: false,
                cross_project: false,
            },
            |_| async { None },
        )
        .await
        .unwrap();
        assert!(
            callers
                .callers
                .iter()
                .any(|h| h.symbol.name == "handle_login" && h.provenance == EdgeProvenance::Scip)
        );

        // 8. Prune & clear clean up disk completely.
        store.prune_branch("feat/x").await.unwrap();
        let stats = store.stats("main").await.unwrap();
        assert_eq!(stats.branches.len(), 1);
        assert!(stats.disk_bytes > 0);

        store.clear().await.unwrap();
        assert_eq!(store.disk_bytes().await, 0);
    }
}
