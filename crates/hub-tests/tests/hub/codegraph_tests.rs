//! Hub integration tests for Turnout's native Code Graph:
//! opt-in lifecycle, Git mirror indexing, content-addressed cache, uncommitted CAS overlay,
//! SCIP ingestion, explore/impact/callers/search/path queries, cross-project queries, and cleanup.

use std::{collections::BTreeMap, net::SocketAddr, path::Path, process::Command, sync::Arc};
use turnout_hub::{
    api, config::HubConfig, db, git::RepoStore, state::AppState, transport::NodeRegistry,
};
use turnout_protocol::{
    api::{CreateProjectRequest, UpdateProjectRequest},
    cas::CasManifest,
    codegraph::{
        CodeGraphQueryKind, CodeGraphQueryRequest, CodeGraphQueryResponse, CodeGraphRepoSummary,
        CodeGraphState, CodeGraphStatus, EdgeProvenance, ImportScipResponse,
        TriggerCodeGraphIndexRequest, UpdateCodeGraphConfigRequest,
    },
    events::ServerEvent,
    model::Project,
};

const TOKEN: &str = "codegraph-test-token";

async fn boot_hub() -> (SocketAddr, AppState, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let config = HubConfig {
        hub_config: None,
        hub_http_addr: "127.0.0.1:0".into(),
        hub_data_dir: dir.path().to_path_buf(),
        database_url: Some("sqlite::memory:".into()),
        admin_user: "admin".into(),
        admin_password: "pw".into(),
        api_token: Some(TOKEN.into()),
        secret_key: "ab".repeat(32),
        github_token: None,
        origin_poll_secs: 45,
        web_dist: None,
        preview_domain: "turnout.local".into(),
        cors_origins: vec![],
        hub_iroh_port: 0,
        hub_iroh_advertise_addrs: vec![],
        hub_guest_url: None,
        guest_daemon_dir: None,
    };
    let (events, _) = tokio::sync::broadcast::channel(128);
    let state = AppState {
        config: Arc::new(config),
        db: db::test_pool().await,
        events,
        nodes: NodeRegistry::new("hub-cg-test".into()),
        repos: RepoStore::new(dir.path().join("repos")),
        vault: turnout_cas::BlobStore::open(dir.path().join("vault"))
            .await
            .unwrap(),
        branches: Default::default(),
        live: Default::default(),
        browsers: Default::default(),
        desktops: Default::default(),
        ports: Default::default(),
        apps: Default::default(),
        terminals: Default::default(),
        dashboards: turnout_hub::dashboards::Dashboards::new(dir.path().join("dashboards")),
        codegraph: turnout_hub::codegraph::CodeGraph::new(dir.path().join("codegraph")),
    };
    let app = api::router(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (addr, state, dir)
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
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
async fn codegraph_opt_in_index_queries_overlay_scip_and_clear() {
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
            codegraph_enabled: Some(true),
            codegraph_cross_project: Some(true),
        })
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();

    // Trigger explicit synchronous index so we have deterministic completion without sleeping.
    let indexed: CodeGraphStatus = client
        .post(url(
            addr,
            &format!("/projects/{}/codegraph/index", project.id),
        ))
        .bearer_auth(TOKEN)
        .json(&TriggerCodeGraphIndexRequest {
            branch: Some("main".into()),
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

    // Confirm ServerEvent::CodeGraphChanged was emitted.
    let mut saw_cg_event = false;
    while let Ok(ev) = rx.try_recv() {
        if matches!(ev, ServerEvent::CodeGraphChanged { status } if status.project_id == project.id)
        {
            saw_cg_event = true;
        }
    }
    assert!(saw_cg_event, "expected CodeGraphChanged WS event");

    // 4. Explore + Impact queries return symbols, callers, tests, and line-numbered snippets.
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
            project: None,
            symbol_kind: None,
            max_depth: Some(3),
            limit: Some(10),
            budget_chars: Some(8000),
            include_uncommitted: true,
            cross_project: false,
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

    // 5. Layer an uncommitted file via CAS snapshot + vault blob and verify dirty overlay!
    let tip = state.repos.tip(project.id, "main").await.unwrap().unwrap();
    let dirty_src =
        b"pub fn verify_token(tok: &str) -> bool { tok.len() > 2 }\npub fn rotate_session() {}\n";
    let blob_hash = state.vault.put_bytes(dirty_src).await.unwrap();
    let mut files_map = BTreeMap::new();
    files_map.insert("src/auth.rs".to_owned(), blob_hash);
    let manifest = CasManifest {
        branch: "main".into(),
        seq: 1,
        base_commit: tip,
        files: files_map,
        deleted: Vec::new(),
        env_files: BTreeMap::new(),
        modes: BTreeMap::new(),
        unfinished: None,
    };
    db::leases::insert_snapshot(&state.db, project.id, 1, &manifest, None, 1000)
        .await
        .unwrap();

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
            project: None,
            symbol_kind: None,
            max_depth: Some(2),
            limit: Some(10),
            budget_chars: Some(4000),
            include_uncommitted: true,
            cross_project: false,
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

    // 6. Import SCIP index over HTTP and verify provenance upgrades to Scip.
    let scip_payload = serde_json::json!({
        "metadata": { "tool_info": { "name": "rust-analyzer", "version": "0.3" } },
        "documents": [
            {
                "relative_path": "src/auth.rs",
                "occurrences": [{ "range": [1, 7, 19], "symbol": "rust alpha auth/verify_token().", "symbol_roles": 1 }]
            },
            {
                "relative_path": "src/api.rs",
                "occurrences": [{ "range": [2, 4, 16], "symbol": "rust alpha auth/verify_token().", "symbol_roles": 0 }]
            }
        ]
    });
    let scip_res: ImportScipResponse = client
        .post(url(
            addr,
            &format!("/projects/{}/codegraph/scip?branch=main", project.id),
        ))
        .bearer_auth(TOKEN)
        .body(scip_payload.to_string())
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(scip_res.scip.tool_name.as_deref(), Some("rust-analyzer"));
    assert!(scip_res.status.scip.is_some());

    let callers: CodeGraphQueryResponse = client
        .post(url(
            addr,
            &format!("/projects/{}/codegraph/query", project.id),
        ))
        .bearer_auth(TOKEN)
        .json(&CodeGraphQueryRequest {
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
        callers
            .callers
            .iter()
            .any(|h| h.symbol.name == "handle_login" && h.provenance == EdgeProvenance::Scip)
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

#[tokio::test]
async fn codegraph_cross_project_listing_and_fanout_query() {
    let (addr, _state, _dir) = boot_hub().await;
    let client = http();

    let repo_a = make_git_repo(&[(
        "src/billing.rs",
        "pub fn charge_card(cents: u64) -> bool { cents > 0 }\n",
    )]);
    let repo_b = make_git_repo(&[(
        "src/mailer.ts",
        "export function sendReceipt(id: string) { return id; }\n",
    )]);

    let proj_a: Project = client
        .post(url(addr, "/projects"))
        .bearer_auth(TOKEN)
        .json(&CreateProjectRequest {
            name: "billing".into(),
            origin_url: Some(repo_a.path().display().to_string()),
            default_branch: Some("main".into()),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let proj_b: Project = client
        .post(url(addr, "/projects"))
        .bearer_auth(TOKEN)
        .json(&CreateProjectRequest {
            name: "mailer".into(),
            origin_url: Some(repo_b.path().display().to_string()),
            default_branch: Some("main".into()),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    for p in [&proj_a, &proj_b] {
        client
            .patch(url(addr, &format!("/projects/{}/codegraph", p.id)))
            .bearer_auth(TOKEN)
            .json(&UpdateCodeGraphConfigRequest {
                enabled: Some(true),
                cross_project: Some(true),
                ..Default::default()
            })
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        client
            .post(url(addr, &format!("/projects/{}/codegraph/index", p.id)))
            .bearer_auth(TOKEN)
            .json(&TriggerCodeGraphIndexRequest::default())
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
    }

    let repos: Vec<CodeGraphRepoSummary> = client
        .get(url(addr, "/codegraph/repos"))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(repos.len(), 2);

    // Cross-project search from billing finds mailer's symbol!
    let cross: CodeGraphQueryResponse = client
        .post(url(addr, "/codegraph/query"))
        .bearer_auth(TOKEN)
        .json(&CodeGraphQueryRequest {
            kind: CodeGraphQueryKind::Search,
            query: "sendReceipt".into(),
            target: None,
            branch: None,
            project: None,
            symbol_kind: None,
            max_depth: None,
            limit: Some(10),
            budget_chars: None,
            include_uncommitted: false,
            cross_project: true,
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
        cross
            .symbols
            .iter()
            .any(|s| s.name == "sendReceipt" && s.project_name.as_deref() == Some("mailer"))
    );
}
