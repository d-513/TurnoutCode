//! Deleting folders and branches with a real daemon, over iroh, in real repositories. The agent
//! is `false`: chats fail at once, but their folders are made all the same.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio_util::sync::CancellationToken;
use turnout_daemon::config::DaemonConfig;
use turnout_hub::{
    config::HubConfig,
    db,
    git::RepoStore,
    scheduler::{self, NewBlock, Scheduler},
    state::{AppState, DaemonHandler},
    transport::{self, NodeRegistry},
};
use turnout_protocol::{
    api::{BranchUsage, DeleteBranchesRequest, DeleteBranchesResponse, DeleteWhat},
    ids::ProjectId,
    model::{BlockStatus, HarnessKind, Project},
    now_ms,
};

async fn git(dir: &Path, args: &[&str]) -> String {
    let out = tokio::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"])
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

async fn until<T>(what: &str, f: impl AsyncFn() -> Option<T>) -> T {
    for _ in 0..600 {
        if let Some(t) = f().await {
            return t;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("gave up waiting until {what}");
}

struct World {
    dir: tempfile::TempDir,
    state: AppState,
    sched: Arc<Scheduler>,
    project: Project,
    daemon: Option<(CancellationToken, tokio::task::JoinHandle<()>)>,
}

impl World {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("hub");
        std::fs::create_dir(&data_dir).unwrap();
        let config = HubConfig {
            hub_config: None,
            hub_http_addr: "127.0.0.1:0".into(),
            database_url: None,
            hub_data_dir: data_dir.clone(),
            admin_user: "admin".into(),
            admin_password: "pw".into(),
            api_token: None,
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
        let endpoint = transport::bind_endpoint(&config).await.unwrap();
        let pool = db::connect(&config.database_url()).await.unwrap();
        db::migrate(&pool).await.unwrap();
        let state = AppState {
            config: Arc::new(config),
            db: pool,
            events: tokio::sync::broadcast::channel(1024).0,
            nodes: NodeRegistry::new(endpoint.id().to_string()),
            repos: RepoStore::new(data_dir.join("repos")),
            vault: turnout_cas::BlobStore::open(data_dir.join("vault"))
                .await
                .unwrap(),
            branches: Default::default(),
            live: Default::default(),
            browsers: Default::default(),
            desktops: Default::default(),
            ports: Default::default(),
            apps: Default::default(),
            terminals: Default::default(),
            dashboards: turnout_hub::dashboards::Dashboards::new(data_dir.join("dashboards")),
            codegraph: turnout_hub::codegraph::CodeGraph::new(data_dir.join("codegraph")),
        };
        let sched = Arc::new(Scheduler::new(state.clone()));
        let handler: Arc<dyn DaemonHandler> = sched.clone();
        tokio::spawn(transport::serve(state.clone(), endpoint, handler));
        tokio::spawn(scheduler::run_background(sched.clone()));

        let id = ProjectId::new();
        let project = Project {
            id,
            name: "demo".into(),
            bare_repo_path: state.repos.bare_path(id).display().to_string(),
            origin_url: None,
            forge: None,
            repo: None,
            default_branch: "main".into(),
            created_at: now_ms(),
        };
        db::projects::insert(&state.db, &project).await.unwrap();
        state.repos.init_bare(id, None).await.unwrap();
        state.repos.ensure_initial_commit(id, "main").await.unwrap();
        Self {
            dir,
            state,
            sched,
            project,
            daemon: None,
        }
    }

    async fn start_daemon(&mut self) {
        let mut cfg = DaemonConfig::for_home(self.dir.path().join("node"));
        cfg.node_name = Some("laptop".into());
        cfg.hub_endpoint_id = None;
        cfg.hub_url = None;
        cfg.api_token = None;
        cfg.hub_endpoint_file = Some(self.dir.path().join("hub/hub.endpoint"));
        cfg.code_root = self.dir.path().join("code");
        cfg.worktree_root = None;
        cfg.run_chats = true;
        cfg.host_sandboxes = false;
        cfg.cas_debounce_ms = 50;
        let nodes = db::nodes::list(&self.state.db).await.unwrap();
        cfg.join_token = match nodes.is_empty() {
            true => Some(
                self.sched
                    .mint_join_token("laptop", None)
                    .await
                    .unwrap()
                    .token,
            ),
            false => None,
        };
        let stop = CancellationToken::new();
        let token = stop.clone();
        let task = tokio::spawn(async move { turnout_daemon::run(cfg, token).await.unwrap() });
        self.daemon = Some((stop, task));
        until("the node is online", async || {
            self.online().await.then_some(())
        })
        .await;
    }

    async fn stop_daemon(&mut self) {
        let (stop, task) = self.daemon.take().unwrap();
        stop.cancel();
        task.await.unwrap();
        until("the node is offline", async || {
            (!self.online().await).then_some(())
        })
        .await;
    }

    async fn online(&self) -> bool {
        let nodes = db::nodes::list(&self.state.db).await.unwrap();
        match nodes.first() {
            Some(n) => n.status.as_str() == "online" && self.state.nodes.is_online(n.id).await,
            None => false,
        }
    }

    /// Start a chat and wait until it is over. Returns its folder.
    async fn chat(&self, branch: &str) -> PathBuf {
        let b = self
            .sched
            .create_block(NewBlock {
                project_id: self.project.id,
                title: "work".into(),
                step: None,
                step_input: None,
                branch: branch.into(),
                parent_branch: Some("main".into()),
                harness: self.harness().await,
                permission_mode: None,
                model: None,
                effort: None,
                use_browser: None,
                use_desktop: None,
                target_node_id: None,
                sandbox_backend_id: None,
                prompt: Some("go".into()),
                attachments: vec![],
                task: None,
                reviews: None,
                depends_on: vec![],
                title_source: turnout_protocol::model::TitleSource::Turnout,
                submit: true,
            })
            .await
            .unwrap();
        until("the chat is over", async || {
            let b = db::blocks::get(&self.state.db, b.id).await.unwrap()?;
            (b.status == BlockStatus::Failed).then_some(())
        })
        .await;
        let w = db::workspaces::latest_for_branch(&self.state.db, self.project.id, branch);
        PathBuf::from(w.await.unwrap().unwrap().path)
    }

    /// One that the node says it has.
    async fn harness(&self) -> HarnessKind {
        let nodes = db::nodes::list(&self.state.db).await.unwrap();
        let runner = nodes[0].capabilities.runner.as_ref().unwrap();
        *runner.harnesses.first().unwrap_or(&HarnessKind::ClaudeCode)
    }

    async fn delete(&self, branch: &str, what: DeleteWhat, force: bool) -> DeleteBranchesResponse {
        let req = DeleteBranchesRequest {
            branches: vec![branch.into()],
            what,
            origin: false,
            chats: false,
            force,
        };
        self.sched
            .delete_branches(&self.project, req)
            .await
            .unwrap()
    }

    async fn usage(&self, branch: &str) -> BranchUsage {
        let all = self.sched.branch_usage(&self.project).await.unwrap();
        all.into_iter().find(|u| u.branch == branch).unwrap()
    }

    async fn tip(&self, branch: &str) -> Option<String> {
        let tip = self.state.repos.tip(self.project.id, branch);
        tip.await.unwrap()
    }

    fn anchor(&self) -> PathBuf {
        self.dir.path().join("code/demo")
    }
}

/// Commit something, leave something uncommitted, and "build".
async fn work_in(dir: &Path, name: &str) -> String {
    std::fs::write(dir.join(".gitignore"), "target/\n*.db\n").unwrap();
    std::fs::write(dir.join(format!("{name}.txt")), "committed").unwrap();
    git(dir, &["add", "-A"]).await;
    git(dir, &["commit", "-qm", name]).await;
    std::fs::write(dir.join("wip.txt"), name).unwrap();
    std::fs::create_dir_all(dir.join("target/debug")).unwrap();
    // Nothing that a file system could compress.
    let mut x = 1u64;
    let bytes: Vec<u8> = std::iter::repeat_with(|| {
        x = x
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (x >> 56) as u8
    })
    .take(3 << 20)
    .collect();
    std::fs::write(dir.join("target/debug/app"), bytes).unwrap();
    git(dir, &["rev-parse", "HEAD"]).await
}

/// A folder goes, then the branch; nothing is lost that wasn't asked for.
async fn folder_then_branch() {
    let mut w = World::new().await;
    w.start_daemon().await;

    // ---- only the folder ----
    let dir = w.chat("feat/x").await;
    let head = work_in(&dir, "one").await;
    std::fs::write(dir.join("notes.db"), "only here").unwrap();
    // Some file systems only know once they have written it.
    until("the folder is as big as it is", async || {
        let u = w.usage("feat/x").await;
        (u.folders[0].bytes? > 2 << 20).then_some(())
    })
    .await;

    let r = w.delete("feat/x", DeleteWhat::Folders, false).await;
    assert!(r.refused[0].reason.contains("notes.db"), "{r:?}");
    assert!(r.refused[0].can_force && dir.join("notes.db").exists());

    std::fs::remove_file(dir.join("notes.db")).unwrap();
    let r = w.delete("feat/x", DeleteWhat::Folders, false).await;
    assert!(r.refused.is_empty(), "{r:?}");
    assert!(r.deleted[0].freed_bytes > 2 << 20 && r.deleted[0].note.is_none());
    assert!(!dir.exists());
    // Only the project's artifacts are left next to the branch folders.
    let beside = std::fs::read_dir(w.dir.path().join("code/demo-turnout")).unwrap();
    let beside: Vec<_> = beside.map(|e| e.unwrap().file_name()).collect();
    assert_eq!(beside, [".artifacts"]);
    assert_eq!(w.tip("feat/x").await.as_ref(), Some(&head));
    let u = w.usage("feat/x").await;
    assert!(u.folders.is_empty());
    assert_eq!((u.own_commits, u.uncommitted_files), (1, 1));

    // The next chat has it all again, and goes on syncing.
    let dir = w.chat("feat/x").await;
    assert_eq!(git(&dir, &["rev-parse", "HEAD"]).await, head);
    assert_eq!(std::fs::read_to_string(dir.join("wip.txt")).unwrap(), "one");
    assert!(!dir.join("target").exists());

    // ---- the branch ----
    let r = w.delete("feat/x", DeleteWhat::Branch, false).await;
    assert!(r.refused[0].reason.contains("1 commit"), "{r:?}");
    assert!(r.refused[0].can_force && dir.exists());
    let r = w.delete("feat/x", DeleteWhat::Branch, true).await;
    assert!(r.refused.is_empty(), "{r:?}");
    assert!(!dir.exists());
    assert_eq!(w.tip("feat/x").await, None);
    let local = ["for-each-ref", "--format=%(refname)"];
    let refs = git(&w.anchor(), &local).await;
    assert!(!refs.contains("feat/x"), "{refs}");
    // Nothing brings it back (the node syncs 50 ms after a change).
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(w.tip("feat/x").await, None);
    w.stop_daemon().await;
}

/// Folders in the middle of a merge or rebase.
async fn in_the_middle_of_something() {
    let mut w = World::new().await;
    w.start_daemon().await;
    let p = w.project.id;

    // ---- in the middle of something ----
    let dir = w.chat("feat/m").await;
    let both = async |how: &str| {
        // The same file, differently, in two commits.
        for text in ["theirs", "ours"] {
            git(&dir, &["reset", "-q", "--hard", "turnout/main"]).await;
            std::fs::write(dir.join("f.txt"), text).unwrap();
            git(&dir, &["add", "f.txt"]).await;
            git(&dir, &["commit", "-qm", text]).await;
        }
        let mut cmd = tokio::process::Command::new("git");
        cmd.arg("-C").arg(&dir);
        cmd.args(["-c", "user.name=t", "-c", "user.email=t@example.com"]);
        let out = cmd.args([how, "HEAD@{2}"]).output().await.unwrap();
        assert!(!out.status.success());
    };
    both("merge").await;
    std::fs::write(dir.join("new.txt"), "half a solution").unwrap();
    let status = ["status", "--porcelain"];
    let before = git(&dir, &status).await;
    assert_eq!(before, "AA f.txt\n?? new.txt");
    let theirs = git(&dir, &["rev-parse", "MERGE_HEAD"]).await;
    let r = w.delete("feat/m", DeleteWhat::Folders, false).await;
    assert!(r.refused.is_empty() && !dir.exists(), "{r:?}");
    assert_eq!(w.chat("feat/m").await, dir);
    assert_eq!(git(&dir, &status).await, before);
    assert_eq!(git(&dir, &["rev-parse", "MERGE_HEAD"]).await, theirs);

    // A rebase is only there.
    git(&dir, &["merge", "--abort"]).await;
    both("rebase").await;
    let r = w.delete("feat/m", DeleteWhat::Folders, false).await;
    assert!(
        r.refused[0]
            .reason
            .contains("a rebase that is not finished")
    );
    assert!(r.refused[0].can_force && dir.exists());

    git(&dir, &["rebase", "--abort"]).await;
    both("merge").await;
    let r = w.delete("feat/m", DeleteWhat::Branch, false).await;
    assert!(
        r.refused[0].reason.contains("a merge is not finished"),
        "{r:?}"
    );
    // Apart from those that undo points can put back (`both` rewrote the branch).
    let kept = async || {
        let mut undo = std::collections::HashSet::new();
        for json in db::undo::manifests(&w.state.db).await.unwrap() {
            let m: turnout_protocol::cas::CasManifest = serde_json::from_str(&json).unwrap();
            undo.extend(m.unfinished.and_then(|u| u.kept).map(|k| k.commit));
        }
        let refs = w.state.repos.list_refs(p, "refs/turnout/unfinished/");
        let refs = refs.await.unwrap();
        assert!(
            undo.iter().all(|c| refs.contains_key(c)),
            "{undo:?} {refs:?}"
        );
        refs.into_keys()
            .filter(|c| !undo.contains(c))
            .collect::<Vec<_>>()
    };
    let snapshot = db::leases::latest_snapshot(&w.state.db, p, "feat/m").await;
    let now = snapshot
        .unwrap()
        .unwrap()
        .1
        .unfinished
        .unwrap()
        .kept
        .unwrap();
    let refs = w.state.repos.list_refs(p, "refs/turnout/unfinished/");
    assert!(refs.await.unwrap().contains_key(&now.commit));
    assert!(kept().await.iter().all(|c| *c == now.commit));
    let r = w.delete("feat/m", DeleteWhat::Branch, true).await;
    assert!(r.refused.is_empty() && !dir.exists(), "{r:?}");
    assert_eq!(kept().await, Vec::<String>::new());
    w.stop_daemon().await;
}

/// Deleted while its node is offline: done when it is back, what it had kept.
async fn on_a_node_that_is_offline() {
    let mut w = World::new().await;
    w.start_daemon().await;
    let p = w.project.id;
    let local = ["for-each-ref", "--format=%(refname)"];

    // ---- a node that is offline ----
    let dir = w.chat("feat/y").await;
    work_in(&dir, "two").await;
    w.stop_daemon().await;
    git(&dir, &["add", "wip.txt"]).await;
    git(&dir, &["commit", "-qm", "unseen"]).await;
    let unseen = git(&dir, &["rev-parse", "HEAD"]).await;
    std::fs::write(dir.join("later.txt"), "unsynced").unwrap();
    let r = w.delete("feat/y", DeleteWhat::Branch, true).await;
    let note = r.deleted[0].note.as_ref().unwrap();
    assert!(note.contains("laptop is offline"), "{note}");
    assert_eq!(w.tip("feat/y").await, None);
    assert!(dir.exists());

    w.start_daemon().await;
    until("the folder is gone", async || (!dir.exists()).then_some(())).await;
    until("nothing is left to do", async || {
        let left = db::deleted::removals(&w.state.db).await.unwrap();
        left.is_empty().then_some(())
    })
    .await;
    assert_eq!(w.tip("feat/y").await, None);
    let refs = git(&w.anchor(), &local).await;
    assert!(!refs.contains("refs/heads/feat/y"), "{refs}");
    // What it had that nobody knew about is safe.
    let kept = "feat/y-offline-laptop";
    assert_eq!(w.tip(kept).await.as_ref(), Some(&unseen));
    let snapshot = db::leases::latest_snapshot(&w.state.db, p, kept).await;
    let (_, snapshot) = snapshot.unwrap().unwrap();
    // As the folder was when it came back, even if the node stopped in the middle of a sync of
    // what it had before.
    assert_eq!(snapshot.base_commit, unseen);
    assert_eq!(
        snapshot.files.keys().collect::<Vec<_>>(),
        ["later.txt"],
        "{snapshot:?}"
    );
    let dir = w.chat(kept).await;
    let later = std::fs::read_to_string(dir.join("later.txt"));
    assert_eq!(later.unwrap(), "unsynced");
    w.stop_daemon().await;
}

/// Each with its own Hub and node, so that they run at once.
fn run(test: impl Future<Output = ()>) {
    for h in HarnessKind::ALL {
        let var = format!("TURNOUT_HARNESS_CMD_{}", h.as_str().to_ascii_uppercase());
        // SAFETY: the only test of this process, and no other thread runs yet.
        unsafe { std::env::set_var(var, "false") };
    }
    tokio::runtime::Runtime::new().unwrap().block_on(test);
}

#[test]
fn folders_and_branches_are_deleted_without_losing_work() {
    run(folder_then_branch());
}

#[test]
fn folders_in_the_middle_of_a_merge_or_rebase() {
    run(in_the_middle_of_something());
}

#[test]
fn deleting_on_a_node_that_is_offline() {
    run(on_a_node_that_is_offline());
}
