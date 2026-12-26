//! Native Rust Code Graph engine for Turnout Code.
//!
//! - Zero external services (no Spanner, no Docker, no Node.js).
//! - Native tree-sitter extraction for 11 languages + zero-dependency SCIP protobuf/JSON ingestion.
//! - Content-addressed per-project SQLite + FTS5 graph store (`<data_dir>/codegraph/<project_id>.db`)
//!   storing one base-branch graph + shared `blob_cache` for zero-duplication multi-branch &
//!   uncommitted-file overlays.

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
pub use types::{
    DirtyFile, FileExtraction, FileInput, GraphEdgeRow, SymbolNode, UnresolvedRef,
    compute_tree_hash,
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};
    use tempfile::TempDir;
    use turnout_protocol::codegraph::{CodeGraphQueryKind, CodeGraphQueryRequest, EdgeProvenance};

    fn hash_str(s: &str) -> String {
        blake3::hash(s.as_bytes()).to_hex().to_string()
    }

    #[tokio::test]
    async fn end_to_end_base_plus_diff_multibranch_uncommitted_and_scip() {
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
                dirty: false,
            })
            .collect();

        // 1. First index parses all 3 files.
        let s1 = store
            .index_base_branch(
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

        // 2. Re-indexing unchanged state_hash short-circuits immediately.
        let s2 = store
            .index_base_branch(
                "main",
                "1111111111111111111111111111111111111111",
                &files,
                false,
                |_| async { panic!("should not read unchanged tree") },
                |_| {},
            )
            .await
            .unwrap();
        assert!(s2.skipped_unchanged);

        // 3. Indexing an uncommitted file on main ONLY parses that 1 file (2 cache hits!).
        let dirty_auth = "// shifted line\npub fn verify_token(tok: &str) -> bool { tok.len() > 3 }\npub fn mint_session() {}\n";
        let mut dirty_files = files.clone();
        for f in &mut dirty_files {
            if f.file_path == "src/auth.rs" {
                f.content_hash = hash_str(dirty_auth);
                f.size_bytes = dirty_auth.len() as u64;
                f.dirty = true;
            }
        }
        let s3 = store
            .index_base_branch(
                "main",
                "1111111111111111111111111111111111111111",
                &dirty_files,
                false,
                |f| {
                    assert_eq!(f.file_path, "src/auth.rs");
                    async move { Ok(dirty_auth.as_bytes().to_vec()) }
                },
                |_| {},
            )
            .await
            .unwrap();
        assert_eq!(s3.cache_hits, 2);
        assert_eq!(s3.parsed_files, 1);
        assert_eq!(s3.dirty_count, 1);

        // 4. Uncommitted symbol `mint_session` is directly in SQLite + FTS5 without overlay!
        let ctx = QueryContext {
            branch: "main".into(),
            commit_sha: Some("1111111111111111111111111111111111111111".into()),
            overlay_files: HashMap::new(),
            uncommitted_count: 1,
        };
        let mint_q = run_query(
            &store,
            &ctx,
            &CodeGraphQueryRequest {
                kind: CodeGraphQueryKind::Search,
                query: "mint_session".into(),
                target: None,
                branch: Some("main".into()),
                symbol_kind: None,
                max_depth: None,
                limit: Some(10),
                budget_chars: None,
                include_uncommitted: true,
            },
            |_| async { None },
        )
        .await
        .unwrap();
        assert!(
            mint_q
                .symbols
                .iter()
                .any(|s| s.name == "mint_session" && s.dirty)
        );

        // 5. Feature-branch overlay with shifted line numbers STILL preserves clean callers!
        let feat_auth = "// two shifted lines\n// second comment\npub fn verify_token(tok: &str) -> bool { tok.len() > 5 }\npub fn feat_helper() {}\n";
        let mut feat_overlay = HashMap::new();
        feat_overlay.insert(
            "src/auth.rs".into(),
            DirtyFile::Modified {
                content: feat_auth.into(),
                content_hash: Some(hash_str(feat_auth)),
                uncommitted: false,
            },
        );
        let feat_ctx = QueryContext {
            branch: "feat/shift".into(),
            commit_sha: Some("2222222222222222222222222222222222222222".into()),
            overlay_files: feat_overlay,
            uncommitted_count: 0,
        };
        let impact = run_query(
            &store,
            &feat_ctx,
            &CodeGraphQueryRequest {
                kind: CodeGraphQueryKind::Impact,
                query: "verify_token".into(),
                target: None,
                branch: Some("feat/shift".into()),
                symbol_kind: None,
                max_depth: Some(3),
                limit: Some(20),
                budget_chars: None,
                include_uncommitted: true,
            },
            |_| async { None },
        )
        .await
        .unwrap();
        assert!(
            impact
                .callers
                .iter()
                .any(|c| c.symbol.name == "handle_login"),
            "clean callers must survive line-shifted overlay: {:?}",
            impact.callers
        );
        assert!(impact.tests.iter().any(|t| t.name == "test_login_flow"));

        // 6. Warming a feature branch only caches its 1 diff file, never duplicating base nodes.
        let diff_input = vec![FileInput {
            file_path: "src/auth.rs".into(),
            content_hash: hash_str(feat_auth),
            size_bytes: feat_auth.len() as u64,
            dirty: false,
        }];
        let parsed = store
            .warm_branch_overlay(
                "feat/shift",
                "2222222222222222222222222222222222222222",
                &diff_input,
                0,
                |_| async { panic!("already cached by query above") },
            )
            .await
            .unwrap();
        assert_eq!(parsed, 0);

        // 7. SCIP import upgrades base edges cleanly.
        let scip_json = serde_json::json!({
            "metadata": { "tool_info": { "name": "rust-analyzer", "version": "0.3" } },
            "documents": [
                {
                    "relative_path": "src/auth.rs",
                    "occurrences": [{ "range": [1, 7, 19], "symbol": "rust demo auth/verify_token().", "symbol_roles": 1 }]
                },
                {
                    "relative_path": "src/api.rs",
                    "occurrences": [{ "range": [1, 44, 56], "symbol": "rust demo auth/verify_token().", "symbol_roles": 0 }]
                }
            ]
        });
        let scip_status = store
            .import_scip(
                scip_json.to_string().as_bytes(),
                None,
                Some("1111111111111111111111111111111111111111"),
            )
            .await
            .unwrap();
        assert_eq!(scip_status.tool_name.as_deref(), Some("rust-analyzer"));
        assert_eq!(
            store.scip_commit_sha().await.unwrap().as_deref(),
            Some("1111111111111111111111111111111111111111")
        );

        let callers = run_query(
            &store,
            &ctx,
            &CodeGraphQueryRequest {
                kind: CodeGraphQueryKind::Callers,
                query: "verify_token".into(),
                target: None,
                branch: Some("main".into()),
                symbol_kind: None,
                max_depth: Some(2),
                limit: Some(10),
                budget_chars: None,
                include_uncommitted: true,
            },
            |_| async { None },
        )
        .await
        .unwrap();
        assert!(
            callers
                .callers
                .iter()
                .any(|c| c.symbol.name == "handle_login" && c.provenance == EdgeProvenance::Scip)
        );

        // 8. Prune stale branches drops deleted overlays cleanly.
        let live = HashSet::from(["main".to_owned()]);
        store.prune_stale_branches(&live).await.unwrap();
        let st = store.stats().await.unwrap();
        assert_eq!(st.branches.len(), 1);
        assert!(st.branches[0].is_base);
    }

    #[test]
    fn extracts_all_11_languages_cleanly() {
        let samples = [
            (
                "a.rs",
                "pub struct S; impl S { pub fn go(&self) { helper(); } } fn helper() {}",
            ),
            (
                "a.ts",
                "import { foo } from './b'; export class C { run() { foo(); } }",
            ),
            ("a.js", "export function greet(x) { return helper(x); }"),
            (
                "a.py",
                "from pkg import helper\nclass App:\n    def run(self):\n        return helper()\n",
            ),
            (
                "a.go",
                "package main\nfunc main() { run() }\nfunc run() {}\n",
            ),
            ("a.java", "class A { void run() { go(); } void go() {} }"),
            (
                "a.c",
                "void helper(void) {} int main(void) { helper(); return 0; }",
            ),
            (
                "a.cpp",
                "class Foo { void bar() { baz(); } }; void baz() {}",
            ),
            (
                "a.cs",
                "class Svc { public void Run() { DoWork(); } void DoWork() {} }",
            ),
            (
                "a.rb",
                "class Worker\n  def perform\n    work\n  end\nend\n",
            ),
            (
                "a.php",
                "<?php class Api { public function handle() { helper(); } }",
            ),
        ];
        for (path, src) in samples {
            let ex = extract_file(path, src, None).unwrap();
            assert!(ex.nodes.len() >= 2, "{path} extracted {:?}", ex.nodes);
        }
    }
}
