//! Hub integration tests for Turnout's native Code Graph:
//! opt-in lifecycle, uncommitted indexing, base+diff multi-branch overlays (including line-shifted
//! symbols and stale branch pruning), automatic node SCIP over real iroh RPC, SKILL.md writing,
//! and strict multi-user isolation.

use crate::real;
use std::{
    collections::BTreeMap, net::SocketAddr, os::unix::fs::PermissionsExt, path::Path,
    process::Command, sync::Arc,
};
use turnout_hub::{
    api, config::HubConfig, db, git::RepoStore, state::AppState, transport::NodeRegistry,
};
use turnout_protocol::{
    api::{CreateProjectRequest, UpdateProjectRequest},
    cas::CasManifest,
    codegraph::{
        CodeGraphQueryKind, CodeGraphQueryRequest, CodeGraphQueryResponse, CodeGraphState,
        CodeGraphStatus, EdgeProvenance, SKILL_PATH, TriggerCodeGraphIndexRequest,
        UpdateCodeGraphConfigRequest,
    },
    events::ServerEvent,
    model::Project,
};

const TOKEN: &str = "codegraph-test-token";

async fn boot_hub() -> (SocketAddr, AppState, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let mut config = HubConfig::for_test(dir.path().to_path_buf());
    config.admin_password = "pw".into();
    config.api_token = Some(TOKEN.into());
    let db = db::test_pool().await;
    turnout_hub::auth::ensure_bootstrap_admin(&db, &config)
        .await
        .unwrap();
    let (events, _) = tokio::sync::broadcast::channel(128);
    let state = AppState::new(
        Arc::new(config),
        db,
        events,
        NodeRegistry::new("hub-cg-test".into()),
        RepoStore::new(dir.path().join("repos")),
        turnout_cas::BlobStore::open(dir.path().join("vault"))
            .await
            .unwrap(),
        turnout_hub::dashboards::Dashboards::new(dir.path().join("dashboards")),
    );
    let app = api::router(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (addr, state, dir)
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .args(["-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

fn make_git_repo(files: &[(&str, &str)]) -> tempfile::TempDir {
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-b", "main"]);
    for (rel, content) in files {
        let full = repo.path().join(rel);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(full, content).unwrap();
    }
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-m", "init"]);
    repo
}

fn http() -> reqwest::Client {
    turnout_hub::tls::http().build().unwrap()
}

fn url(addr: SocketAddr, path: &str) -> String {
    format!("http://{addr}/api/v1{path}")
}

#[tokio::test]
async fn codegraph_opt_in_uncommitted_indexing_multibranch_overlay_and_clear() {
    let (addr, state, _dir) = boot_hub().await;
    let client = http();

    let repo = make_git_repo(&[
        (
            "src/auth.rs",
            "/// Verify a session token.\npub fn verify_token(tok: &str) -> bool {\n    !tok.is_empty()\n}\n",
        ),
        (
            "src/api.rs",
            "use crate::auth::verify_token;\npub fn handle_login(tok: &str) -> bool {\n    verify_token(tok)\n}\n",
        ),
        (
            "tests/auth_test.rs",
            "use crate::api::handle_login;\n#[test]\nfn test_login_flow() {\n    assert!(handle_login(\"ok\"));\n}\n",
        ),
    ]);

    // 1. Create project pointing at the local git repo.
    let project: Project = client
        .post(url(addr, "/projects"))
        .bearer_auth(TOKEN)
        .json(&CreateProjectRequest {
            name: "alpha".into(),
            origin_url: Some(repo.path().display().to_string()),
            default_branch: Some("main".into()),
            default_use_browser: None,
            default_desktop_mode: None,
        })
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();

    // 2. Disabled by default: 0 bytes on disk, no SQLite file created, indexing refused.
    let st: CodeGraphStatus = client
        .get(url(addr, &format!("/projects/{}/codegraph", project.id)))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(st.state, CodeGraphState::Disabled);
    assert!(!st.config.enabled);
    assert!(!st.config.scip_enabled);
    assert_eq!(st.disk_bytes, 0);
    assert!(!state.codegraph.store(project.id).exists().await);

    let refused = client
        .post(url(
            addr,
            &format!("/projects/{}/codegraph/index", project.id),
        ))
        .bearer_auth(TOKEN)
        .json(&TriggerCodeGraphIndexRequest::default())
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), 400);

    // 3. Subscribe to WS broadcast and enable via PATCH /projects/{id}.
    let mut rx = state.events.subscribe();
    let _: Project = client
        .patch(url(addr, &format!("/projects/{}", project.id)))
        .bearer_auth(TOKEN)
        .json(&UpdateProjectRequest {
            name: None,
            origin_url: None,
            default_use_browser: None,
            default_desktop_mode: None,
            codegraph_enabled: Some(true),
        })
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();

    let indexed: CodeGraphStatus = client
        .post(url(
            addr,
            &format!("/projects/{}/codegraph/index", project.id),
        ))
        .bearer_auth(TOKEN)
        .json(&TriggerCodeGraphIndexRequest {
            branch: None,
            force: false,
        })
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(indexed.state, CodeGraphState::Idle);
    assert_eq!(indexed.file_count, 3);
    assert!(indexed.symbol_count >= 3);
    assert!(indexed.edge_count >= 3);
    assert!(indexed.disk_bytes > 0);
    assert_eq!(indexed.languages.get("rust"), Some(&3));
    assert_eq!(indexed.branches.len(), 1);
    assert!(indexed.branches[0].is_base);
    assert_eq!(indexed.branches[0].dirty_count, 0);

    let mut saw_cg_event = false;
    while let Ok(ev) = rx.try_recv() {
        if matches!(ev.event(), Some(ServerEvent::CodeGraphChanged { status }) if status.project_id == project.id)
        {
            saw_cg_event = true;
        }
    }
    assert!(saw_cg_event, "expected CodeGraphChanged WS event");

    // 4. Explore returns symbols, callers, tests, and line-numbered snippets.
    let explore: CodeGraphQueryResponse = client
        .post(url(
            addr,
            &format!("/projects/{}/codegraph/query", project.id),
        ))
        .bearer_auth(TOKEN)
        .json(&CodeGraphQueryRequest {
            kind: CodeGraphQueryKind::Explore,
            query: "verify_token".into(),
            target: None,
            branch: Some("main".into()),
            symbol_kind: None,
            max_depth: Some(3),
            limit: Some(10),
            budget_chars: Some(8000),
            include_uncommitted: true,
        })
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(explore.symbols.iter().any(|s| s.name == "verify_token"));
    assert!(
        explore
            .callers
            .iter()
            .any(|h| h.symbol.name == "handle_login")
    );
    assert!(explore.tests.iter().any(|t| t.name == "test_login_flow"));
    assert!(
        explore
            .snippets
            .iter()
            .any(|sn| sn.content.contains("pub fn verify_token"))
    );

    // 5. Add uncommitted file via CAS snapshot and re-index: uncommitted files are indexed
    //    directly into the base SQLite + FTS5 graph (dirty_count == 1).
    let tip = state.repos.tip(project.id, "main").await.unwrap().unwrap();
    let dirty_src =
        b"pub fn verify_token(tok: &str) -> bool { tok.len() > 2 }\npub fn rotate_session() {}\n";
    let blob_hash = state.vault.put_bytes(dirty_src).await.unwrap();
    let mut files_map = BTreeMap::new();
    files_map.insert("src/auth.rs".to_owned(), blob_hash);
    let manifest = CasManifest {
        branch: "main".into(),
        seq: 1,
        base_commit: tip.clone(),
        files: files_map,
        deleted: Vec::new(),
        env_files: BTreeMap::new(),
        modes: BTreeMap::new(),
        unfinished: None,
    };
    db::leases::insert_snapshot(&state.db, project.id, 1, &manifest, None, 1000)
        .await
        .unwrap();

    let reindexed: CodeGraphStatus = client
        .post(url(
            addr,
            &format!("/projects/{}/codegraph/index", project.id),
        ))
        .bearer_auth(TOKEN)
        .json(&TriggerCodeGraphIndexRequest::default())
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(reindexed.branches[0].dirty_count, 1);

    let dirty_q: CodeGraphQueryResponse = client
        .post(url(
            addr,
            &format!("/projects/{}/codegraph/query", project.id),
        ))
        .bearer_auth(TOKEN)
        .json(&CodeGraphQueryRequest {
            kind: CodeGraphQueryKind::Explore,
            query: "rotate_session".into(),
            target: None,
            branch: Some("main".into()),
            symbol_kind: None,
            max_depth: Some(2),
            limit: Some(10),
            budget_chars: Some(4000),
            include_uncommitted: true,
        })
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(dirty_q.dirty_files_overlaid, 1);
    assert!(
        dirty_q
            .symbols
            .iter()
            .any(|s| s.name == "rotate_session" && s.dirty)
    );
    assert!(
        dirty_q
            .snippets
            .iter()
            .any(|sn| sn.dirty && sn.content.contains("rotate_session"))
    );

    // Querying with include_uncommitted: false cleanly excludes uncommitted symbols.
    let clean_q: CodeGraphQueryResponse = client
        .post(url(
            addr,
            &format!("/projects/{}/codegraph/query", project.id),
        ))
        .bearer_auth(TOKEN)
        .json(&CodeGraphQueryRequest {
            kind: CodeGraphQueryKind::Search,
            query: "rotate_session".into(),
            target: None,
            branch: Some("main".into()),
            symbol_kind: None,
            max_depth: None,
            limit: Some(10),
            budget_chars: None,
            include_uncommitted: false,
        })
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        clean_q.symbols.is_empty(),
        "include_uncommitted=false must hide uncommitted symbols: {:?}",
        clean_q.symbols
    );

    // 6. Brand-new feature branch (never explicitly indexed yet) shifts line numbers in src/auth.rs:
    //    querying it works immediately via base+diff overlay AND preserves clean callers!
    git(repo.path(), &["checkout", "-b", "feat/z-shifted"]);
    std::fs::write(
        repo.path().join("src/auth.rs"),
        "// line shift 1\n// line shift 2\npub fn verify_token(tok: &str) -> bool { tok.len() > 5 }\npub fn feat_token_check() {}\n",
    )
    .unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-m", "shift auth lines"]);
    let bare = state.repos.bare_path(project.id);
    git(
        repo.path(),
        &[
            "push",
            bare.to_str().unwrap(),
            "feat/z-shifted:refs/heads/feat/z-shifted",
        ],
    );

    let feat_impact: CodeGraphQueryResponse = client
        .post(url(
            addr,
            &format!("/projects/{}/codegraph/query", project.id),
        ))
        .bearer_auth(TOKEN)
        .json(&CodeGraphQueryRequest {
            kind: CodeGraphQueryKind::Impact,
            query: "verify_token".into(),
            target: None,
            branch: Some("feat/z-shifted".into()),
            symbol_kind: None,
            max_depth: Some(3),
            limit: Some(20),
            budget_chars: None,
            include_uncommitted: true,
        })
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        feat_impact
            .callers
            .iter()
            .any(|c| c.symbol.name == "handle_login"),
        "clean callers must survive feature branch line shift: {:?}",
        feat_impact.callers
    );
    assert!(
        feat_impact
            .tests
            .iter()
            .any(|t| t.name == "test_login_flow")
    );

    // Indexing warms the feature branch overlay as +1 changed file (no node duplication).
    let with_feat: CodeGraphStatus = client
        .post(url(
            addr,
            &format!("/projects/{}/codegraph/index", project.id),
        ))
        .bearer_auth(TOKEN)
        .json(&TriggerCodeGraphIndexRequest::default())
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let feat_row = with_feat
        .branches
        .iter()
        .find(|b| b.branch == "feat/z-shifted")
        .expect("feat/z-shifted warmed");
    assert!(!feat_row.is_base);
    assert_eq!(feat_row.file_count, 1);

    // Deleting the branch in Git and re-indexing prunes it automatically.
    git(&bare, &["branch", "-D", "feat/z-shifted"]);
    let pruned: CodeGraphStatus = client
        .post(url(
            addr,
            &format!("/projects/{}/codegraph/index", project.id),
        ))
        .bearer_auth(TOKEN)
        .json(&TriggerCodeGraphIndexRequest::default())
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        !pruned.branches.iter().any(|b| b.branch == "feat/z-shifted"),
        "deleted branch must be pruned"
    );

    // 7. Clear index removes SQLite file and zeroes disk bytes.
    let cleared: CodeGraphStatus = client
        .delete(url(addr, &format!("/projects/{}/codegraph", project.id)))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cleared.disk_bytes, 0);
    assert_eq!(cleared.file_count, 0);
    assert!(!state.codegraph.store(project.id).exists().await);
}

#[test]
fn codegraph_automatic_node_scip_end_to_end() {
    let bin_tmp = tempfile::tempdir().unwrap();
    let fake_ra = bin_tmp.path().join("rust-analyzer");
    std::fs::write(
        &fake_ra,
        r#"#!/bin/sh
out=""
while [ "$#" -gt 0 ]; do
  if [ "$1" = "--output" ]; then
    shift
    out="$1"
  fi
  shift
done
cat > "$out" <<'EOF'
{
  "metadata": { "tool_info": { "name": "rust-analyzer", "version": "0.3-test" } },
  "documents": [
    {
      "relative_path": "src/auth.rs",
      "occurrences": [{ "range": [0, 7, 19], "symbol": "rust demo auth/verify_token().", "symbol_roles": 1 }]
    },
    {
      "relative_path": "src/api.rs",
      "occurrences": [{ "range": [1, 44, 56], "symbol": "rust demo auth/verify_token().", "symbol_roles": 0 }]
    }
  ]
}
EOF
"#,
    )
    .unwrap();
    std::fs::set_permissions(&fake_ra, std::fs::Permissions::from_mode(0o755)).unwrap();

    // SAFETY: sync #[test] sets env before spawning the tokio runtime (nextest runs per-process).
    // Prepend `bin_tmp` to PATH so our fake `rust-analyzer` wins even if a real one is installed.
    let orig_path = std::env::var("PATH").unwrap_or_default();
    unsafe {
        std::env::set_var("PATH", format!("{}:{orig_path}", bin_tmp.path().display()));
        std::env::set_var("TURNOUT_LSP_PATH", bin_tmp.path());
    }

    real::run(None, async {
        let hub = real::hub().await;
        let node = real::node(&hub, "scip-runner").await;
        let node_id = hub.state.nodes.online_nodes().await[0];

        // Verify the SpannerCG-adapted SKILL.md guide was written to the daemon's state dir.
        let skill_file = hub
            .dir
            .path()
            .join("scip-runner")
            .join("home")
            .join(SKILL_PATH);
        let skill_text = std::fs::read_to_string(&skill_file).expect("SKILL.md must be written");
        assert!(skill_text.contains("code_explore"));
        assert!(skill_text.contains("already read"));

        // Create a Rust project with Cargo.toml so scip.rs picks rust-analyzer.
        let p = hub
            .post("/projects", serde_json::json!({"name": "scip-demo"}))
            .await;
        let pid: turnout_protocol::ids::ProjectId = p["id"].as_str().unwrap().parse().unwrap();
        let bare = hub.state.repos.bare_path(pid);
        let seed = hub.dir.path().join("seed");
        real::git(
            hub.dir.path(),
            &["clone", "-q", bare.to_str().unwrap(), "seed"],
        )
        .await;
        std::fs::write(
            seed.join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(seed.join("src")).unwrap();
        std::fs::write(
            seed.join("src/auth.rs"),
            "pub fn verify_token(tok: &str) -> bool { !tok.is_empty() }\n",
        )
        .unwrap();
        std::fs::write(
            seed.join("src/api.rs"),
            "use crate::auth::verify_token;\npub fn handle_login(tok: &str) -> bool { verify_token(tok) }\n",
        )
        .unwrap();
        real::git(&seed, &["add", "-A"]).await;
        real::git(&seed, &["commit", "-qm", "seed rust repo"]).await;
        real::git(&seed, &["push", "-q", "origin", "HEAD:main"]).await;

        // Materialize the `main` workspace on the real node via an empty block (completes once prepared).
        let block = hub
            .post(
                &format!("/projects/{pid}/blocks"),
                serde_json::json!({
                    "title": "checkout main",
                    "branch": "main",
                    "harness": "claude_code",
                    "target_node_id": node_id,
                    "depends_on": [],
                    "submit": true
                }),
            )
            .await;
        let block_id = block["id"].as_str().unwrap();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            let b = hub.get(&format!("/blocks/{block_id}")).await;
            if b["block"]["status"] == "completed" {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for node workspace on main: {b}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }

        // Enable Code Graph WITH automatic SCIP enabled.
        let (st_code, _) = hub
            .call(
                "PATCH",
                &format!("/projects/{pid}/codegraph"),
                Some(serde_json::json!({ "enabled": true, "scip_enabled": true })),
            )
            .await;
        assert_eq!(st_code, 200);

        // Trigger synchronous index: Hub runs tree-sitter + automatic node SCIP over iroh RPC!
        let (idx_code, idx_val) = hub
            .call(
                "POST",
                &format!("/projects/{pid}/codegraph/index"),
                Some(serde_json::json!({ "force": true })),
            )
            .await;
        assert_eq!(idx_code, 200, "index failed: {idx_val}");
        let idx: CodeGraphStatus = serde_json::from_value(idx_val).unwrap();
        let scip = idx.scip.as_ref().unwrap_or_else(|| {
            panic!(
                "expected automatic SCIP status, warnings={:?}",
                idx.warnings
            )
        });
        assert_eq!(scip.tool_name.as_deref(), Some("rust-analyzer"));
        assert!(scip.scip_edges >= 1);

        // Callers query confirms the edge was upgraded to EdgeProvenance::Scip!
        let (q_code, q_val) = hub
            .call(
                "POST",
                &format!("/projects/{pid}/codegraph/query"),
                Some(serde_json::json!({
                    "kind": "callers",
                    "query": "verify_token",
                    "branch": "main",
                    "max_depth": 2
                })),
            )
            .await;
        assert_eq!(q_code, 200);
        let q: CodeGraphQueryResponse = serde_json::from_value(q_val).unwrap();
        assert!(
            q.callers
                .iter()
                .any(|h| h.symbol.name == "handle_login" && h.provenance == EdgeProvenance::Scip),
            "expected SCIP-upgraded caller edge, got: {:?}",
            q.callers
        );
        node.stop(&hub).await;
    });
}

#[tokio::test]
async fn codegraph_strict_multi_user_isolation() {
    let (addr, _state, _dir) = boot_hub().await;
    let client = http();

    let repo_a = make_git_repo(&[(
        "src/secret_calc.rs",
        "pub fn compute_secret_tax(v: u64) -> u64 { v * 2 }\n",
    )]);
    let proj_a: Project = client
        .post(url(addr, "/projects"))
        .bearer_auth(TOKEN)
        .json(&CreateProjectRequest {
            name: "admin-secret".into(),
            origin_url: Some(repo_a.path().display().to_string()),
            default_branch: Some("main".into()),
            default_use_browser: None,
            default_desktop_mode: None,
        })
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    client
        .patch(url(addr, &format!("/projects/{}/codegraph", proj_a.id)))
        .bearer_auth(TOKEN)
        .json(&UpdateCodeGraphConfigRequest {
            enabled: Some(true),
            ..Default::default()
        })
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    client
        .post(url(
            addr,
            &format!("/projects/{}/codegraph/index", proj_a.id),
        ))
        .bearer_auth(TOKEN)
        .json(&TriggerCodeGraphIndexRequest::default())
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    // Admin creates second user `bob` and logs in as `bob`.
    let created = client
        .post(url(addr, "/users"))
        .bearer_auth(TOKEN)
        .json(&serde_json::json!({
            "username": "bob",
            "password": "bob-password-123",
            "role": "user"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), 200);
    let login: turnout_protocol::api::LoginResponse = client
        .post(url(addr, "/auth/login"))
        .json(&turnout_protocol::api::LoginRequest {
            username: "bob".into(),
            password: "bob-password-123".into(),
        })
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let bob_tok = &login.token;

    // Bob gets 404 on every project-scoped Code Graph endpoint for admin's project.
    assert_eq!(
        client
            .get(url(addr, &format!("/projects/{}/codegraph", proj_a.id)))
            .bearer_auth(bob_tok)
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        client
            .patch(url(addr, &format!("/projects/{}/codegraph", proj_a.id)))
            .bearer_auth(bob_tok)
            .json(&UpdateCodeGraphConfigRequest {
                enabled: Some(false),
                ..Default::default()
            })
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        client
            .post(url(
                addr,
                &format!("/projects/{}/codegraph/query", proj_a.id)
            ))
            .bearer_auth(bob_tok)
            .json(&CodeGraphQueryRequest {
                kind: CodeGraphQueryKind::Search,
                query: "compute_secret_tax".into(),
                target: None,
                branch: None,
                symbol_kind: None,
                max_depth: None,
                limit: Some(10),
                budget_chars: None,
                include_uncommitted: false,
            })
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        client
            .delete(url(addr, &format!("/projects/{}/codegraph", proj_a.id)))
            .bearer_auth(bob_tok)
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
}
