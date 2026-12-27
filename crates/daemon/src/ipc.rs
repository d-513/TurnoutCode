//! Local control socket `daemon.sock` (Desktop Smart Attach + local UI routing
//! in offline mode). OWNER: W4.
//!
//! Wire format: newline-delimited JSON. Each request line is an [`IpcRequest`]
//! (`{"op":"ping"}`), each answer one [`IpcResponse`] line. Multiple requests per
//! connection are allowed. The socket is created with mode `0600` (owner only).
//!
//! | op         | result                                                   |
//! |------------|----------------------------------------------------------|
//! | `ping`     | `{ pid, version, state_dir, socket }` (`version` = [`crate::BUILD`]) |
//! | `status`   | [`IpcHandler::status`] JSON (node id, hub link, host)    |
//! | `shutdown` | `null`; the daemon then stops (same as SIGTERM)          |
//! | `get_settings` | [`NodeConfigView`] (effective `node.toml` configuration & metadata) |
//! | `update_settings` `{patch: UpdateNodeConfigRequest}` | validated, saved to `<config_dir>/node.toml`, applied live where safe; returns [`NodeConfigView`] |
//! | `inspect_local_dir` `{path}` | [`LocalDirInfo`] (exists, git repo, name, branch, origin) |
//! | `local` `{query: LocalQuery}` | what this computer has on disk and in its cache, read-only ([`crate::local_view`]) |

use crate::config::{SettingsStore, normalize_user_path};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio_util::sync::CancellationToken;
use turnout_protocol::api::{NodeConfigView, UpdateNodeConfigRequest};

const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum IpcRequest {
    Ping,
    Status,
    Shutdown,
    GetSettings,
    UpdateSettings {
        #[serde(default)]
        patch: UpdateNodeConfigRequest,
    },
    InspectLocalDir {
        path: String,
    },
    /// Map of `project_id -> path` for projects with a remembered folder on this node.
    GetProjectFolders,
    /// Remember (or clear when `path` is `None`/empty) a project's main folder on this node.
    /// When `seed_hub` is true, also push local branches to the Hub over `turnout` (local import).
    SetProjectFolder {
        project_id: turnout_protocol::ids::ProjectId,
        #[serde(default)]
        path: Option<String>,
        #[serde(default)]
        seed_hub: bool,
    },
    /// Read what this computer has (the desktop app while the Hub can't be reached).
    Local {
        query: crate::local_view::LocalQuery,
    },
}

/// Result of [`inspect_local_dir`] (IPC `inspect_local_dir`, Tauri `inspect_local_dir`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LocalDirInfo {
    /// Normalized absolute path (`~` expanded).
    pub path: String,
    pub exists: bool,
    pub is_dir: bool,
    /// Inside a Git work tree.
    pub is_git_repo: bool,
    /// `path` is the top level of that work tree (not a subdirectory).
    pub is_repo_root: bool,
    /// `git rev-parse --show-toplevel`.
    pub repo_root: Option<String>,
    /// Folder name of the repo root (or of `path` when not a repo).
    pub name: String,
    /// Checked-out branch (`None` when detached).
    pub current_branch: Option<String>,
    /// `origin/HEAD` target if known, else the current branch.
    pub default_branch: Option<String>,
    /// `git remote get-url origin`.
    pub origin_url: Option<String>,
}

/// Inspect a local folder (e.g. one picked in the Desktop "add existing project" flow).
/// Only errors on unusable input (empty / relative path); a missing folder is reported
/// via `exists: false`.
pub async fn inspect_local_dir(path: &str) -> anyhow::Result<LocalDirInfo> {
    use crate::runner::git::git;
    let p = normalize_user_path(path)?;
    let meta = tokio::fs::metadata(&p).await.ok();
    let exists = meta.is_some();
    let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
    let folder_name = |p: &Path| {
        p.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| p.display().to_string())
    };
    let mut info = LocalDirInfo {
        path: p.display().to_string(),
        exists,
        is_dir,
        is_git_repo: false,
        is_repo_root: false,
        repo_root: None,
        name: folder_name(&p),
        current_branch: None,
        default_branch: None,
        origin_url: None,
    };
    if !is_dir {
        return Ok(info);
    }
    let inside = git(&p, &["rev-parse", "--is-inside-work-tree"]).await;
    if !inside.is_ok_and(|s| s.trim() == "true") {
        return Ok(info);
    }
    info.is_git_repo = true;
    if let Ok(top) = git(&p, &["rev-parse", "--show-toplevel"]).await {
        let top = PathBuf::from(top.trim());
        let canon = |x: &Path| std::fs::canonicalize(x).unwrap_or_else(|_| x.to_path_buf());
        info.is_repo_root = canon(&top) == canon(&p);
        info.name = folder_name(&top);
        info.repo_root = Some(top.display().to_string());
    }
    // `symbolic-ref` also works on an unborn HEAD (fresh `git init`); fall back to
    // `rev-parse --abbrev-ref` for exotic setups. Detached HEAD -> None.
    info.current_branch = match git(&p, &["symbolic-ref", "--quiet", "--short", "HEAD"]).await {
        Ok(b) if !b.trim().is_empty() => Some(b.trim().to_owned()),
        _ => git(&p, &["rev-parse", "--abbrev-ref", "HEAD"])
            .await
            .ok()
            .map(|b| b.trim().to_owned())
            .filter(|b| !b.is_empty() && b != "HEAD"),
    };
    info.origin_url = git(&p, &["remote", "get-url", "origin"])
        .await
        .ok()
        .map(|u| u.trim().to_owned())
        .filter(|u| !u.is_empty());
    let origin_head = git(
        &p,
        &[
            "symbolic-ref",
            "--quiet",
            "--short",
            "refs/remotes/origin/HEAD",
        ],
    )
    .await
    .ok()
    .and_then(|r| r.trim().strip_prefix("origin/").map(str::to_owned))
    .filter(|b| !b.is_empty());
    info.default_branch = origin_head.or_else(|| info.current_branch.clone());
    Ok(info)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IpcResponse {
    pub ok: bool,
    #[serde(default)]
    pub result: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PingInfo {
    pub pid: u32,
    /// [`crate::BUILD`]: version and commit.
    pub version: String,
    pub state_dir: String,
    /// Where it answers.
    pub socket: String,
}

/// Daemon-side callbacks for the IPC server.
#[async_trait::async_trait]
pub trait IpcHandler: Send + Sync + 'static {
    async fn status(&self) -> serde_json::Value;
    /// IPC `local`.
    async fn local(
        &self,
        _query: crate::local_view::LocalQuery,
    ) -> anyhow::Result<serde_json::Value> {
        anyhow::bail!("this daemon has nothing to show yet")
    }
    /// IPC `get_project_folders`.
    async fn project_folders(
        &self,
    ) -> anyhow::Result<std::collections::BTreeMap<turnout_protocol::ids::ProjectId, String>> {
        anyhow::bail!("project folders are not available on this daemon")
    }
    /// IPC `set_project_folder`.
    async fn set_project_folder(
        &self,
        _project_id: turnout_protocol::ids::ProjectId,
        _path: Option<String>,
        _seed_hub: bool,
    ) -> anyhow::Result<Option<String>> {
        anyhow::bail!("project folders are not available on this daemon")
    }
}

/// Static handler (tests, early boot).
pub struct NullHandler;
#[async_trait::async_trait]
impl IpcHandler for NullHandler {
    async fn status(&self) -> serde_json::Value {
        serde_json::Value::Null
    }
}

/// Send one request to `socket` and wait for the answer.
pub async fn request(socket: &Path, req: &IpcRequest) -> anyhow::Result<IpcResponse> {
    // Reading a large folder or its history takes longer than a ping.
    let limit = match req {
        IpcRequest::Local { .. } => Duration::from_secs(30),
        _ => PROBE_TIMEOUT,
    };
    tokio::time::timeout(limit, async {
        let stream = UnixStream::connect(socket).await?;
        let (r, mut w) = stream.into_split();
        let mut line = serde_json::to_string(req)?;
        line.push('\n');
        w.write_all(line.as_bytes()).await?;
        let mut answer = String::new();
        BufReader::new(r).read_line(&mut answer).await?;
        anyhow::ensure!(!answer.is_empty(), "daemon closed the socket");
        Ok(serde_json::from_str(&answer)?)
    })
    .await
    .map_err(|_| anyhow::anyhow!("timed out talking to {}", socket.display()))?
}

/// Ping the daemon at `socket`; `Some` if a live `turnoutd` answered.
pub async fn ping(socket: &Path) -> Option<PingInfo> {
    let resp = request(socket, &IpcRequest::Ping).await.ok()?;
    resp.ok
        .then(|| serde_json::from_value(resp.result).ok())
        .flatten()
}

/// True if a live daemon answers on `socket` (a stale socket file is not enough).
pub async fn probe(socket: &Path) -> bool {
    ping(socket).await.is_some()
}

/// Bound control socket. Removes the socket file on drop.
pub struct IpcServer {
    listener: UnixListener,
    path: PathBuf,
    settings: Option<Arc<SettingsStore>>,
}

impl IpcServer {
    /// Bind `socket`. Fails if another live daemon already answers there; a stale socket
    /// file (daemon crashed) is removed first.
    pub async fn bind(socket: &Path) -> anyhow::Result<Self> {
        if tokio::fs::try_exists(socket).await.unwrap_or(false) {
            anyhow::ensure!(
                !probe(socket).await,
                "another turnoutd is already running on {}",
                socket.display()
            );
            tokio::fs::remove_file(socket).await?;
        }
        if let Some(parent) = socket.parent() {
            crate::config::create_private_dir(parent)?;
        }
        let listener = UnixListener::bind(socket)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600)).await?;
        }
        Ok(Self {
            listener,
            path: socket.to_path_buf(),
            settings: None,
        })
    }

    /// Serve `get_settings` / `update_settings` from `store` (otherwise they error).
    pub fn with_settings(mut self, store: Arc<SettingsStore>) -> Self {
        self.settings = Some(store);
        self
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Serve until `shutdown` is cancelled. An IPC `shutdown` request cancels `shutdown`.
    pub async fn serve(
        self,
        handler: Arc<dyn IpcHandler>,
        state_dir: PathBuf,
        shutdown: CancellationToken,
    ) {
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                accepted = self.listener.accept() => match accepted {
                    Ok((stream, _)) => {
                        let handler = handler.clone();
                        let shutdown = shutdown.clone();
                        let state_dir = state_dir.clone();
                        let settings = self.settings.clone();
                        let socket = self.path.clone();
                        tokio::spawn(async move {
                            if let Err(e) = serve_conn(stream, handler, settings, (state_dir, socket), shutdown).await {
                                tracing::debug!(error = %e, "ipc connection ended");
                            }
                        });
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "ipc accept failed");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                }
            }
        }
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

async fn serve_conn(
    stream: UnixStream,
    handler: Arc<dyn IpcHandler>,
    settings: Option<Arc<SettingsStore>>,
    (state_dir, socket): (PathBuf, PathBuf),
    shutdown: CancellationToken,
) -> anyhow::Result<()> {
    let (r, mut w) = stream.into_split();
    let mut lines = BufReader::new(r).lines();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let mut stop = false;
        let resp = match serde_json::from_str::<IpcRequest>(&line) {
            Ok(IpcRequest::Ping) => ok(serde_json::to_value(PingInfo {
                pid: std::process::id(),
                version: crate::BUILD.to_owned(),
                state_dir: state_dir.display().to_string(),
                socket: socket.display().to_string(),
            })?),
            Ok(IpcRequest::Status) => ok(handler.status().await),
            Ok(IpcRequest::Shutdown) => {
                stop = true;
                ok(serde_json::Value::Null)
            }
            Ok(IpcRequest::GetSettings) => match &settings {
                Some(s) => ok(serde_json::to_value(s.get())?),
                None => err("settings are not available on this daemon"),
            },
            Ok(IpcRequest::UpdateSettings { patch }) => match &settings {
                Some(s) => {
                    let s = s.clone();
                    // Validation may create directories: keep blocking I/O off the reactor.
                    match tokio::task::spawn_blocking(move || s.update(&patch)).await? {
                        Ok(v) => ok(serde_json::to_value::<NodeConfigView>(v)?),
                        Err(e) => err(format!("{e:#}")),
                    }
                }
                None => err("settings are not available on this daemon"),
            },
            Ok(IpcRequest::InspectLocalDir { path }) => match inspect_local_dir(&path).await {
                Ok(info) => ok(serde_json::to_value(info)?),
                Err(e) => err(format!("{e:#}")),
            },
            Ok(IpcRequest::GetProjectFolders) => match handler.project_folders().await {
                Ok(map) => ok(serde_json::to_value(map)?),
                Err(e) => err(format!("{e:#}")),
            },
            Ok(IpcRequest::SetProjectFolder {
                project_id,
                path,
                seed_hub,
            }) => match handler.set_project_folder(project_id, path, seed_hub).await {
                Ok(p) => ok(serde_json::to_value(p)?),
                Err(e) => err(format!("{e:#}")),
            },
            Ok(IpcRequest::Local { query }) => match handler.local(query).await {
                Ok(v) => ok(v),
                Err(e) => err(format!("{e:#}")),
            },
            Err(e) => err(format!("bad request: {e}")),
        };
        let mut out = serde_json::to_string(&resp)?;
        out.push('\n');
        w.write_all(out.as_bytes()).await?;
        w.flush().await?;
        if stop {
            shutdown.cancel();
            break;
        }
    }
    Ok(())
}

fn err(msg: impl Into<String>) -> IpcResponse {
    IpcResponse {
        ok: false,
        result: serde_json::Value::Null,
        error: Some(msg.into()),
    }
}

fn ok(result: serde_json::Value) -> IpcResponse {
    IpcResponse {
        ok: true,
        result,
        error: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct StatusHandler;
    #[async_trait::async_trait]
    impl IpcHandler for StatusHandler {
        async fn status(&self) -> serde_json::Value {
            serde_json::json!({"hub": "offline"})
        }
    }

    struct LocalHandler;
    #[async_trait::async_trait]
    impl IpcHandler for LocalHandler {
        async fn status(&self) -> serde_json::Value {
            serde_json::Value::Null
        }
        async fn local(
            &self,
            query: crate::local_view::LocalQuery,
        ) -> anyhow::Result<serde_json::Value> {
            match query {
                crate::local_view::LocalQuery::Overview => Ok(serde_json::json!({"projects": []})),
                _ => anyhow::bail!("no folder"),
            }
        }
    }

    #[tokio::test]
    async fn local_queries_go_to_the_handler() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("daemon.sock");
        let server = IpcServer::bind(&sock).await.unwrap();
        let shutdown = CancellationToken::new();
        tokio::spawn(server.serve(
            Arc::new(LocalHandler),
            dir.path().to_path_buf(),
            shutdown.clone(),
        ));
        // The wire shape the desktop app sends.
        let req: IpcRequest =
            serde_json::from_str(r#"{"op":"local","query":{"what":"overview"}}"#).unwrap();
        let r = request(&sock, &req).await.unwrap();
        assert!(r.ok);
        assert_eq!(r.result["projects"], serde_json::json!([]));
        let req: IpcRequest = serde_json::from_str(
            r#"{"op":"local","query":{"what":"tree","project_id":"0190f5c0-0000-7000-8000-000000000000","branch":"main"}}"#,
        )
        .unwrap();
        let r = request(&sock, &req).await.unwrap();
        assert_eq!((r.ok, r.error.as_deref()), (false, Some("no folder")));
        shutdown.cancel();
    }

    #[tokio::test]
    async fn probe_ping_status_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("daemon.sock");
        assert!(!probe(&sock).await);

        // Stale socket file (no listener) must not count as alive and gets replaced.
        drop(std::os::unix::net::UnixListener::bind(&sock).unwrap());
        assert!(sock.exists());
        assert!(!probe(&sock).await);

        let server = IpcServer::bind(&sock).await.unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&sock).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let shutdown = CancellationToken::new();
        let task = tokio::spawn(server.serve(
            Arc::new(StatusHandler),
            dir.path().to_path_buf(),
            shutdown.clone(),
        ));

        let info = ping(&sock).await.expect("live daemon");
        assert_eq!(info.pid, std::process::id());
        assert!(probe(&sock).await);
        // A second daemon must refuse to bind.
        assert!(IpcServer::bind(&sock).await.is_err());

        let st = request(&sock, &IpcRequest::Status).await.unwrap();
        assert_eq!(st.result["hub"], "offline");

        let resp = request(&sock, &IpcRequest::Shutdown).await.unwrap();
        assert!(resp.ok);
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap();
        assert!(shutdown.is_cancelled());
        // Socket removed when the server is dropped.
        assert!(!sock.exists());
        assert!(!probe(&sock).await);
    }

    async fn git_cmd(dir: &Path, args: &[&str]) {
        let out = tokio::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"])
            .args(args)
            .output()
            .await
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[tokio::test]
    async fn inspect_local_dir_reports_repo_details() {
        let tmp = tempfile::tempdir().unwrap();
        // Missing folder.
        let missing = inspect_local_dir(&tmp.path().join("nope").display().to_string())
            .await
            .unwrap();
        assert!(!missing.exists && !missing.is_git_repo);
        assert_eq!(missing.name, "nope");
        // Plain folder.
        let plain = tmp.path().join("plain");
        std::fs::create_dir(&plain).unwrap();
        let info = inspect_local_dir(&format!("{}/", plain.display()))
            .await
            .unwrap();
        assert!(info.exists && info.is_dir && !info.is_git_repo);
        assert_eq!(info.path, plain.display().to_string());
        // Relative paths are rejected.
        assert!(inspect_local_dir("some/relative").await.is_err());

        // Unborn repo on `trunk`, no origin.
        let repo = tmp.path().join("my-app");
        std::fs::create_dir(&repo).unwrap();
        git_cmd(&repo, &["init", "-q", "-b", "trunk"]).await;
        let info = inspect_local_dir(&repo.display().to_string())
            .await
            .unwrap();
        assert!(info.is_git_repo && info.is_repo_root);
        assert_eq!(info.name, "my-app");
        assert_eq!(info.current_branch.as_deref(), Some("trunk"));
        assert_eq!(info.default_branch.as_deref(), Some("trunk"));
        assert_eq!(info.origin_url, None);

        // Commit + origin + feature branch checked out; subdirectory resolves to the root.
        git_cmd(
            &repo,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "init",
            ],
        )
        .await;
        git_cmd(
            &repo,
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/acme/my-app.git",
            ],
        )
        .await;
        git_cmd(&repo, &["update-ref", "refs/remotes/origin/trunk", "HEAD"]).await;
        git_cmd(
            &repo,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/trunk",
            ],
        )
        .await;
        git_cmd(&repo, &["checkout", "-q", "-b", "feat/x"]).await;
        std::fs::create_dir(repo.join("src")).unwrap();
        let info = inspect_local_dir(&repo.join("src").display().to_string())
            .await
            .unwrap();
        assert!(info.is_git_repo && !info.is_repo_root);
        assert_eq!(info.name, "my-app");
        assert_eq!(info.current_branch.as_deref(), Some("feat/x"));
        assert_eq!(info.default_branch.as_deref(), Some("trunk"));
        assert_eq!(
            info.origin_url.as_deref(),
            Some("https://github.com/acme/my-app.git")
        );
    }

    #[tokio::test]
    async fn settings_and_inspect_over_ipc() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let sock = dir.path().join("daemon.sock");
        let mut cfg = crate::config::DaemonConfig::for_home(&home);
        cfg.node_name = Some("node-a".into());
        cfg.code_root = dir.path().join("code");
        cfg.worktree_root = None;
        let store = Arc::new(SettingsStore::new(&cfg, true));

        let server = IpcServer::bind(&sock).await.unwrap().with_settings(store);
        let shutdown = CancellationToken::new();
        let task =
            tokio::spawn(server.serve(Arc::new(NullHandler), home.clone(), shutdown.clone()));

        // Raw wire shapes, as the Desktop app sends them.
        let req: IpcRequest = serde_json::from_str(r#"{"op":"get_settings"}"#).unwrap();
        let got = request(&sock, &req).await.unwrap();
        assert!(got.ok, "{got:?}");
        let s: NodeConfigView = serde_json::from_value(got.result).unwrap();
        assert_eq!(s.node_name, "node-a");
        assert_eq!(s.worktree_root, None);

        let wt = dir.path().join("trees");
        let req: IpcRequest = serde_json::from_value(serde_json::json!({
            "op": "update_settings",
            "patch": { "worktree_root": wt.display().to_string(), "node_name": "node-b" }
        }))
        .unwrap();
        let upd = request(&sock, &req).await.unwrap();
        assert!(upd.ok, "{upd:?}");
        assert_eq!(upd.result["worktree_root"], wt.display().to_string());
        assert_eq!(upd.result["node_name"], "node-b");
        assert_eq!(upd.result["restart_required"], true);
        assert!(home.join(crate::config::FILE).exists());

        let bad = request(
            &sock,
            &IpcRequest::UpdateSettings {
                patch: UpdateNodeConfigRequest {
                    code_root: Some("not/absolute".into()),
                    ..Default::default()
                },
            },
        )
        .await
        .unwrap();
        assert!(!bad.ok);
        assert!(bad.error.unwrap().contains("code_root"));

        let req: IpcRequest = serde_json::from_value(serde_json::json!({
            "op": "inspect_local_dir", "path": dir.path().display().to_string()
        }))
        .unwrap();
        let ins = request(&sock, &req).await.unwrap();
        assert!(ins.ok);
        assert_eq!(ins.result["exists"], true);
        assert_eq!(ins.result["is_git_repo"], false);

        shutdown.cancel();
        task.await.unwrap();
    }

    #[tokio::test]
    async fn settings_unavailable_without_store() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("daemon.sock");
        let server = IpcServer::bind(&sock).await.unwrap();
        let shutdown = CancellationToken::new();
        let task =
            tokio::spawn(server.serve(Arc::new(NullHandler), dir.path().into(), shutdown.clone()));
        let r = request(&sock, &IpcRequest::GetSettings).await.unwrap();
        assert!(!r.ok);
        shutdown.cancel();
        task.await.unwrap();
    }
}
