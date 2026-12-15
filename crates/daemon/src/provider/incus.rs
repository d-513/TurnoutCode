//! Incus via local Unix socket `/var/lib/incus/unix.socket`, ZFS snapshot clones, join token via `user.*` config / cloud-init.
//! OWNER: W1.
//!
//! * Socket discovery ([`resolve_socket`]) follows the `incus` CLI: `INCUS_SOCKET`, `INCUS_DIR`,
//!   `/run/incus`, `/var/lib/incus`, and the `incus-user` socket when only that one is writable.
//! * Requests go over a tiny HTTP/1.1-over-UDS client ([`uds`]) so request construction is
//!   plain JSON and unit-testable against a fake socket.
//! * `template` syntax (`ProvisionSpec::template`, default [`DEFAULT_IMAGE`]):
//!   - `copy:<instance>[/<snapshot>]` — CoW copy of an instance/snapshot (ZFS clone on
//!     ZFS pools), the fast path for pre-baked templates;
//!   - `images:<alias>` — image from `https://images.linuxcontainers.org` (simplestreams);
//!   - `<alias-or-fingerprint>` — local image.
//!   - Prefix `vm:` (e.g. `vm:images:debian/13`) creates a `virtual-machine` instead
//!     of a container.
//! * Guest bootstrap ([`IncusProvider::setup_guest`]): once the instance runs, the host's own
//!   `turnoutd` is pushed into it together with its shared libraries, plus an env file and a
//!   systemd unit; then git and the Claude agent are installed (apt + npm). Any
//!   systemd + apt image works; other images need git and an agent baked in.

use super::{ComputeProvider, ProvisionSpec, Unavailable};
use anyhow::{Context, anyhow, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;
use turnout_protocol::model::{NodeStatus, ProviderCapability, ProviderKind};

pub const DEFAULT_IMAGE: &str = "images:debian/13";
const IMAGES_SERVER: &str = "https://images.linuxcontainers.org";
const OP_TIMEOUT_SECS: u64 = 600;

/// The Incus socket to use, and the project it implies (`incus-user` gives every user their own).
fn resolve_socket() -> (PathBuf, Option<String>) {
    let set = |name| std::env::var(name).ok().filter(|v: &String| !v.is_empty());
    if let Some(socket) = set("INCUS_SOCKET") {
        return (socket.into(), None);
    }
    let dir = match set("INCUS_DIR") {
        Some(dir) => PathBuf::from(dir),
        None if Path::new("/run/incus/unix.socket").exists() => PathBuf::from("/run/incus"),
        None => PathBuf::from("/var/lib/incus"),
    };
    let socket = dir.join("unix.socket");
    let user = dir.join("unix.socket.user");
    if !writable(&socket) && writable(&user) {
        // SAFETY: geteuid has no preconditions.
        let uid = unsafe { libc::geteuid() };
        return (user, Some(format!("user-{uid}")));
    }
    (socket, None)
}

fn writable(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `path` is a valid NUL-terminated string for the duration of the call.
    unsafe { libc::access(path.as_ptr(), libc::W_OK) == 0 }
}

#[derive(Clone, Debug)]
pub struct IncusProvider {
    socket: PathBuf,
    project: Option<String>,
    /// Extra Incus profiles to apply (default: `["default"]`).
    profiles: Vec<String>,
    /// The server has the QEMU driver, i.e. `vm:` templates work.
    vms: bool,
    /// Host `turnoutd` to install into guests.
    guest_daemon: Option<PathBuf>,
}

/// Result of [`IncusProvider::exec`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecOutput {
    pub exit_code: i64,
    pub stdout: String,
    pub stderr: String,
}

impl IncusProvider {
    pub fn new(socket: impl Into<PathBuf>, project: Option<String>) -> Self {
        Self {
            socket: socket.into(),
            project,
            profiles: vec!["default".into()],
            vms: false,
            guest_daemon: None,
        }
    }

    /// Probe the local Incus socket. `Err` says why it can't be used.
    pub async fn detect() -> Result<Self, Unavailable> {
        let (socket, project) = resolve_socket();
        if !socket.exists() {
            return Err(Unavailable::absent(
                "Incus is not installed on this node",
                "Install Incus and add your user to the `incus` group.",
            ));
        }
        let mut p = Self::new(socket, project);
        let why =
            match tokio::time::timeout(Duration::from_secs(5), p.call("GET", "/1.0", None)).await {
                Ok(Ok(v)) => {
                    // `"lxc | qemu"`: the drivers this server can run instances with.
                    let drivers = v["metadata"]["environment"]["driver"].as_str();
                    p.vms = drivers.is_some_and(|d| d.contains("qemu"));
                    return match bootstrap::locate_turnoutd() {
                        Some(bin) => {
                            p.guest_daemon = Some(bin);
                            Ok(p)
                        }
                        None => Err(Unavailable::broken(
                            "Incus works, but there is no `turnoutd` binary to put into guests",
                            "Build it (`cargo build -p turnout-daemon`) or point \
                         TURNOUT_GUEST_DAEMON at one, then restart the node.",
                        )),
                    };
                }
                Ok(Err(e)) => format!("{e:#}"),
                Err(_) => "the Incus socket did not answer within 5s".to_owned(),
            };
        Err(Unavailable::broken(
            format!("Incus is installed but not usable: {why}"),
            "Check that `incus list` works as the user running the node.",
        ))
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }

    fn url(&self, path: &str) -> String {
        match &self.project {
            Some(p) => {
                let sep = if path.contains('?') { '&' } else { '?' };
                format!("{path}{sep}project={}", urlencode(p))
            }
            None => path.to_owned(),
        }
    }

    /// One Incus API call. Returns the full response envelope; waits for async operations.
    async fn call(&self, method: &str, path: &str, body: Option<&Value>) -> anyhow::Result<Value> {
        let resp = uds::request(&self.socket, method, &self.url(path), body)
            .await
            .with_context(|| format!("incus {method} {path}"))?;
        let v: Value = serde_json::from_slice(&resp.body)
            .with_context(|| format!("incus {method} {path}: non-JSON response"))?;
        check_envelope(&v, resp.status)?;
        if v["type"] == "async" {
            let op = v["operation"]
                .as_str()
                .ok_or_else(|| anyhow!("incus async response without operation"))?;
            return self.wait_operation(op).await;
        }
        Ok(v)
    }

    async fn wait_operation(&self, op: &str) -> anyhow::Result<Value> {
        let path = format!("{op}/wait?timeout={OP_TIMEOUT_SECS}");
        let resp = uds::request(&self.socket, "GET", &self.url(&path), None).await?;
        let v: Value = serde_json::from_slice(&resp.body)?;
        check_envelope(&v, resp.status)?;
        let md = &v["metadata"];
        if md["status"] != "Success" {
            bail!(
                "incus operation {op} {}: {}",
                md["status"].as_str().unwrap_or("?"),
                md["err"].as_str().unwrap_or("")
            );
        }
        Ok(v)
    }

    async fn set_state(&self, instance: &str, action: &str, force: bool) -> anyhow::Result<()> {
        let body = state_body(action, force);
        self.call(
            "PUT",
            &format!("/1.0/instances/{}/state", urlencode(instance)),
            Some(&body),
        )
        .await?;
        Ok(())
    }

    /// Run a command in the instance (non-interactive, output recorded) and collect output.
    pub async fn exec(&self, instance: &str, argv: &[&str]) -> anyhow::Result<ExecOutput> {
        let body = exec_body(argv);
        let v = self
            .call(
                "POST",
                &format!("/1.0/instances/{}/exec", urlencode(instance)),
                Some(&body),
            )
            .await?;
        let md = &v["metadata"]["metadata"];
        let exit_code = md["return"].as_i64().unwrap_or(-1);
        let mut out = ExecOutput {
            exit_code,
            stdout: String::new(),
            stderr: String::new(),
        };
        for (fd, slot) in [("1", &mut out.stdout), ("2", &mut out.stderr)] {
            if let Some(log) = md["output"][fd].as_str() {
                let resp = uds::request(&self.socket, "GET", &self.url(log), None).await?;
                *slot = String::from_utf8_lossy(&resp.body).into_owned();
            }
        }
        Ok(out)
    }

    /// Write a file into a running instance (root-owned, parents must exist).
    async fn push(
        &self,
        instance: &str,
        path: &str,
        mode: &str,
        body: impl tokio::io::AsyncRead + Unpin,
        len: u64,
    ) -> anyhow::Result<()> {
        let url = self.url(&format!(
            "/1.0/instances/{}/files?path={}",
            urlencode(instance),
            urlencode(path)
        ));
        let headers = [
            ("X-Incus-uid", "0".to_owned()),
            ("X-Incus-gid", "0".to_owned()),
            ("X-Incus-mode", mode.to_owned()),
            ("X-Incus-type", "file".to_owned()),
            ("X-Incus-write", "overwrite".to_owned()),
        ];
        let resp = uds::upload(&self.socket, &url, &headers, body, len).await?;
        let v: Value = serde_json::from_slice(&resp.body)
            .with_context(|| format!("incus push {path}: non-JSON response"))?;
        check_envelope(&v, resp.status).with_context(|| format!("incus push {path}"))
    }

    /// Run a shell script in the guest; an error carries the tail of its output.
    async fn sh(&self, instance: &str, what: &str, script: &str) -> anyhow::Result<()> {
        let out = self
            .exec(instance, &["sh", "-c", script])
            .await
            .with_context(|| what.to_owned())?;
        if out.exit_code != 0 {
            let all = format!("{}\n{}", out.stdout.trim(), out.stderr.trim());
            let tail: Vec<&str> = all.trim().lines().rev().take(8).collect();
            let tail: Vec<&str> = tail.into_iter().rev().collect();
            bail!("{what} failed ({}): {}", out.exit_code, tail.join("\n"));
        }
        Ok(())
    }

    async fn setup_guest(
        &self,
        instance: &str,
        env: &bootstrap::GuestEnv,
        daemon: &Path,
    ) -> anyhow::Result<()> {
        // A VM answers once its agent is up; a container almost immediately.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
        loop {
            match self.exec(instance, &["true"]).await {
                Ok(o) if o.exit_code == 0 => break,
                r if tokio::time::Instant::now() > deadline => {
                    bail!("guest did not start within 3 minutes: {r:?}")
                }
                _ => tokio::time::sleep(Duration::from_secs(1)).await,
            }
        }
        self.sh(
            instance,
            "creating guest directories",
            &format!(
                "mkdir -p {lib} /etc/turnout /usr/local/bin /var/lib/turnout",
                lib = bootstrap::GUEST_LIB
            ),
        )
        .await?;

        // The host binary may be linked against libraries the guest doesn't have (always
        // the case on NixOS), so it travels with its own loader and libraries.
        let bundle = bootstrap::bundle(daemon).await?;
        for (src, dst) in &bundle.files {
            let f = tokio::fs::File::open(src)
                .await
                .with_context(|| format!("reading {}", src.display()))?;
            let len = f.metadata().await?.len();
            self.push(instance, dst, "0755", f, len).await?;
        }
        let env_file = env.env_file();
        for (path, mode, text) in [
            (bootstrap::GUEST_TURNOUTD, "0755", bundle.launcher.as_str()),
            (bootstrap::GUEST_ENV_FILE, "0600", env_file.as_str()),
            (
                "/etc/systemd/system/turnoutd.service",
                "0644",
                &bootstrap::systemd_unit(),
            ),
        ] {
            self.push(instance, path, mode, text.as_bytes(), text.len() as u64)
                .await?;
        }
        self.sh(
            instance,
            "installing git and the agent",
            bootstrap::TOOLS_SCRIPT,
        )
        .await?;
        // Commits made in the guest carry the same name as on this node.
        for key in ["user.name", "user.email"] {
            let out = tokio::process::Command::new("git")
                .args(["config", "--global", key])
                .output()
                .await;
            let value = out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned());
            let value = value.unwrap_or_default();
            let value = match (value.is_empty(), key) {
                (false, _) => value.as_str(),
                (true, "user.name") => "Turnout",
                (true, _) => "turnout@localhost",
            };
            self.exec(
                instance,
                &["git", "config", "--file", "/root/.gitconfig", key, value],
            )
            .await?;
        }
        self.sh(
            instance,
            "starting turnoutd",
            "systemctl daemon-reload && systemctl enable --now turnoutd.service",
        )
        .await
    }
}

#[async_trait::async_trait]
impl ComputeProvider for IncusProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Incus
    }

    fn capability(&self) -> ProviderCapability {
        ProviderCapability {
            kind: ProviderKind::Incus,
            detail: Some(self.socket.display().to_string()),
        }
    }

    fn supports_vms(&self) -> bool {
        self.vms
    }

    /// Create + start the instance, then install `turnoutd`, git and an agent into it.
    /// A guest that can't be set up is deleted again, so nothing half-made is left behind.
    async fn provision(&self, spec: &ProvisionSpec) -> anyhow::Result<String> {
        let body = create_body(spec, &self.profiles)?;
        let env = bootstrap::GuestEnv::from_spec(spec)?;
        let daemon = self
            .guest_daemon
            .clone()
            .or_else(bootstrap::locate_turnoutd)
            .context("no `turnoutd` binary to install into the guest (TURNOUT_GUEST_DAEMON)")?;
        let name = body["name"].as_str().unwrap_or_default().to_owned();
        self.call("POST", "/1.0/instances", Some(&body)).await?;
        tracing::info!(instance = %name, child = %spec.child_node_id, "incus instance created");
        if let Err(e) = self.setup_guest(&name, &env, &daemon).await {
            tracing::warn!(instance = %name, error = format!("{e:#}"), "guest setup failed");
            if let Err(e) = self.destroy(&name).await {
                tracing::warn!(instance = %name, error = %e, "removing failed guest");
            }
            return Err(e.context(format!("setting up {name}")));
        }
        tracing::info!(instance = %name, child = %spec.child_node_id, "incus guest ready");
        Ok(name)
    }

    async fn start(&self, instance: &str) -> anyhow::Result<()> {
        self.set_state(instance, "start", false).await
    }

    async fn stop(&self, instance: &str) -> anyhow::Result<()> {
        self.set_state(instance, "stop", false).await
    }

    async fn destroy(&self, instance: &str) -> anyhow::Result<()> {
        if let Err(e) = self.set_state(instance, "stop", true).await {
            tracing::debug!(error = %e, "incus force-stop before delete failed (ignored)");
        }
        self.call(
            "DELETE",
            &format!("/1.0/instances/{}", urlencode(instance)),
            None,
        )
        .await?;
        Ok(())
    }

    async fn status(&self, instance: &str) -> anyhow::Result<NodeStatus> {
        let v = self
            .call(
                "GET",
                &format!("/1.0/instances/{}/state", urlencode(instance)),
                None,
            )
            .await?;
        Ok(map_status(v["metadata"]["status"].as_str().unwrap_or("")))
    }
}

/// Incus API envelope: `{"type":"sync|async|error","status_code":..,"error":..}`.
fn check_envelope(v: &Value, http_status: u16) -> anyhow::Result<()> {
    if v["type"] == "error" || http_status >= 400 {
        bail!(
            "incus error {}: {}",
            v["error_code"].as_i64().unwrap_or(http_status as i64),
            v["error"].as_str().unwrap_or("unknown error")
        );
    }
    Ok(())
}

pub(crate) fn map_status(s: &str) -> NodeStatus {
    match s {
        "Running" | "Ready" => NodeStatus::Online,
        "Starting" | "Pending" | "Creating" | "Thawed" => NodeStatus::Provisioning,
        "Stopping" | "Aborting" => NodeStatus::Destroying,
        _ => NodeStatus::Offline,
    }
}

fn state_body(action: &str, force: bool) -> Value {
    json!({ "action": action, "timeout": 30, "force": force, "stateful": false })
}

fn exec_body(argv: &[&str]) -> Value {
    json!({
        "command": argv,
        "environment": { "HOME": "/root", "TERM": "dumb" },
        "interactive": false,
        "wait-for-websocket": false,
        "record-output": true,
    })
}

/// `POST /1.0/instances` body for `spec`.
pub(crate) fn create_body(spec: &ProvisionSpec, profiles: &[String]) -> anyhow::Result<Value> {
    let name = bootstrap::instance_name(&spec.name, &spec.child_node_id.to_string());
    let tmpl = spec.template.as_deref().unwrap_or(DEFAULT_IMAGE);
    let (kind, tmpl) = match tmpl.strip_prefix("vm:") {
        Some(rest) => ("virtual-machine", rest),
        None => ("container", tmpl),
    };
    let source = if let Some(src) = tmpl.strip_prefix("copy:") {
        json!({ "type": "copy", "source": src, "instance_only": true })
    } else if let Some(alias) = tmpl.strip_prefix("images:") {
        json!({
            "type": "image", "alias": alias, "server": IMAGES_SERVER,
            "protocol": "simplestreams", "mode": "pull",
        })
    } else if tmpl.len() == 64 && tmpl.bytes().all(|b| b.is_ascii_hexdigit()) {
        json!({ "type": "image", "fingerprint": tmpl })
    } else {
        json!({ "type": "image", "alias": tmpl })
    };
    // The join token only travels in the guest's env file, never in instance config.
    let mut config = json!({ "user.turnout.node_id": spec.child_node_id.to_string() });
    if kind == "virtual-machine" {
        // Incus defaults to 1 CPU / 1 GiB, too little to build anything.
        config["limits.cpu"] = json!("4");
        config["limits.memory"] = json!("4GiB");
    }
    Ok(json!({
        "name": name,
        "type": kind,
        "start": true,
        "source": source,
        "profiles": profiles,
        "config": config,
        "description": format!("turnout child node {}", spec.child_node_id),
    }))
}

pub(crate) fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Guest bootstrap shared by all providers: how a spawned VM/container learns its join token.
pub mod bootstrap {
    use super::ProvisionSpec;
    use anyhow::{Context, bail};
    use std::path::{Path, PathBuf};

    /// Where provider templates must install the daemon.
    pub const GUEST_TURNOUTD: &str = "/usr/local/bin/turnoutd";
    pub const GUEST_ENV_FILE: &str = "/etc/turnout/turnoutd.env";
    /// Bundled `turnoutd` + its libraries (Incus guests).
    pub const GUEST_LIB: &str = "/opt/turnout/lib";

    /// Installs what a runner needs: git, Node (the Claude agent wants >= 22, newer than
    /// what Debian ships) and the agent. Skips whatever a pre-baked template already has.
    pub const TOOLS_SCRIPT: &str = r#"
set -e
export DEBIAN_FRONTEND=noninteractive HOME=/root
has() { command -v "$1" >/dev/null 2>&1; }
has_claude() { has claude-agent-acp || has claude-code-acp; }
if has git && has_claude; then
  # Pre-baked template: what follows is a bonus, so don't wait for a network it may not have.
  getent hosts antigravity.google >/dev/null 2>&1 || exit 0
fi
for i in $(seq 60); do getent hosts deb.debian.org >/dev/null 2>&1 && break; sleep 1; done
if ! has git || ! has curl || { ! has rg && ! has_claude; }; then
  has apt-get || { echo "no apt-get here: use a Debian/Ubuntu image, or bake in git and an agent" >&2; exit 1; }
  apt-get update -qq
  apt-get install -y -qq --no-install-recommends git ca-certificates curl ripgrep procps >/dev/null
fi
major=$(node -p 'process.versions.node.split(".")[0]' 2>/dev/null || echo 0)
if [ "$major" -lt 22 ] && ! has_claude; then
  case $(uname -m) in x86_64) arch=x64 ;; aarch64) arch=arm64 ;; *) echo "no Node build for $(uname -m)" >&2; exit 1 ;; esac
  base=https://nodejs.org/dist/latest-v24.x
  tmp=$(mktemp -d); cd "$tmp"
  curl -fsSL --retry 3 -o sums $base/SHASUMS256.txt
  file=$(sed -n "s/^[0-9a-f]*  \(node-v[0-9.]*-linux-$arch.tar.gz\)$/\1/p" sums)
  curl -fsSL --retry 3 -O "$base/$file"
  grep "  $file$" sums | sha256sum -c - >/dev/null
  tar -xzf "$file" -C /usr/local --strip-components=1 --no-same-owner
  cd /; rm -rf "$tmp"
fi
has_claude || npm install -g --silent --no-fund --no-audit @agentclientprotocol/claude-agent-acp
# Antigravity: the official installer, which checks the download's SHA-512. Chats with the
# other agents work without it.
if ! has agy && has bash; then
  tmp=$(mktemp -d)
  { curl -fsSL --retry 3 --max-time 60 -o "$tmp/install.sh" https://antigravity.google/cli/install.sh &&
    timeout 300 bash "$tmp/install.sh" --dir /usr/local/bin >/dev/null 2>&1; } ||
    echo "Antigravity could not be installed" >&2
  rm -rf "$tmp"
fi
"#;

    /// `TURNOUT_GUEST_DAEMON`, this very process if it is `turnoutd`, a `turnoutd` next to
    /// it (the desktop app embeds the daemon), or one on `$PATH`.
    pub fn locate_turnoutd() -> Option<PathBuf> {
        if let Some(p) = std::env::var_os("TURNOUT_GUEST_DAEMON").filter(|p| !p.is_empty()) {
            return Some(PathBuf::from(p)).filter(|p| p.is_file());
        }
        let exe = std::env::current_exe().ok()?;
        if exe.file_name().is_some_and(|n| n == "turnoutd") && exe.is_file() {
            return Some(exe);
        }
        Some(exe.with_file_name("turnoutd"))
            .filter(|p| p.is_file())
            .or_else(|| crate::capabilities::which("turnoutd"))
    }

    /// Files to copy (`host path`, `guest path`) and the script that starts them.
    #[derive(Debug)]
    pub struct Bundle {
        pub files: Vec<(PathBuf, String)>,
        pub launcher: String,
    }

    /// `turnoutd` plus everything `ldd` says it loads.
    pub async fn bundle(daemon: &Path) -> anyhow::Result<Bundle> {
        // What `ldd` does: ask the loader to list libraries instead of running the program.
        let out = tokio::process::Command::new(daemon)
            .env("LD_TRACE_LOADED_OBJECTS", "1")
            .arg("--version")
            .output()
            .await
            .with_context(|| format!("inspecting {}", daemon.display()))?;
        Ok(bundle_from(daemon, &String::from_utf8_lossy(&out.stdout)))
    }

    pub(super) fn bundle_from(daemon: &Path, ldd: &str) -> Bundle {
        let bin = format!("{GUEST_LIB}/turnoutd");
        let mut files = vec![(daemon.to_path_buf(), bin.clone())];
        let mut loader = None;
        for line in ldd.lines() {
            // `libm.so.6 => /nix/…/libm.so.6 (0x…)` or `/lib64/ld-linux-x86-64.so.2 (0x…)`,
            // and on NixOS `/lib64/ld-linux… => /nix/…/ld-linux… (0x…)`.
            let line = line.trim();
            let path = line.split_once(" => ").map_or(line, |(_, p)| p);
            let path = path.split(" (").next().unwrap_or("").trim();
            if !path.starts_with('/') {
                continue; // linux-vdso, "not found"
            }
            let Some(name) = Path::new(path).file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let dst = format!("{GUEST_LIB}/{name}");
            if name.starts_with("ld-") || name.starts_with("ld.") {
                loader = Some(dst.clone());
            }
            files.push((PathBuf::from(path), dst));
        }
        let launcher = match loader {
            Some(ld) => format!("#!/bin/sh\nexec {ld} --library-path {GUEST_LIB} {bin} \"$@\"\n"),
            None => format!("#!/bin/sh\nexec {bin} \"$@\"\n"),
        };
        Bundle { files, launcher }
    }

    /// Env for the guest `turnoutd` (names match `DaemonConfig` env vars).
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct GuestEnv {
        pub vars: Vec<(String, String)>,
    }

    fn check_token(what: &str, v: &str) -> anyhow::Result<()> {
        if v.is_empty()
            || !v
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.~+/=:".contains(&b))
        {
            bail!("{what} contains characters unsafe for guest bootstrap");
        }
        Ok(())
    }

    impl GuestEnv {
        pub fn from_spec(spec: &ProvisionSpec) -> anyhow::Result<Self> {
            check_token("join token", &spec.join_token)?;
            check_token("hub endpoint id", &spec.hub_endpoint_id)?;
            let name = sanitize_label(&spec.name);
            Ok(Self {
                vars: vec![
                    ("TURNOUT_HOME".into(), "/var/lib/turnout".into()),
                    ("TURNOUT_RUNTIME_DIR".into(), "/run/turnout".into()),
                    (
                        "TURNOUT_HUB_ENDPOINT_ID".into(),
                        spec.hub_endpoint_id.clone(),
                    ),
                    ("TURNOUT_JOIN_TOKEN".into(), spec.join_token.clone()),
                    ("TURNOUT_ISOLATION_TIER".into(), "sandboxed".into()),
                    ("TURNOUT_NODE_NAME".into(), name),
                    ("TURNOUT_CODE_ROOT".into(), "/var/lib/turnout/code".into()),
                ],
            })
        }

        /// systemd `EnvironmentFile` body.
        pub fn env_file(&self) -> String {
            self.vars
                .iter()
                .map(|(k, v)| format!("{k}={v}\n"))
                .collect()
        }

        /// JSON object (Firecracker MMDS payload).
        pub fn to_json(&self) -> serde_json::Value {
            serde_json::Value::Object(
                self.vars
                    .iter()
                    .map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone())))
                    .collect(),
            )
        }

        /// `#cloud-config` that installs the env file + a systemd unit and starts it.
        pub fn cloud_init_user_data(&self) -> String {
            let indent = |s: &str| {
                s.lines()
                    .map(|l| format!("      {l}\n"))
                    .collect::<String>()
            };
            format!(
                "#cloud-config\n\
                 write_files:\n\
                 \x20 - path: {GUEST_ENV_FILE}\n\
                 \x20   permissions: '0600'\n\
                 \x20   content: |\n{env}\
                 \x20 - path: /etc/systemd/system/turnoutd.service\n\
                 \x20   permissions: '0644'\n\
                 \x20   content: |\n{unit}\
                 runcmd:\n\
                 \x20 - [systemctl, daemon-reload]\n\
                 \x20 - [systemctl, enable, --now, turnoutd.service]\n",
                env = indent(&self.env_file()),
                unit = indent(&systemd_unit()),
            )
        }
    }

    pub fn systemd_unit() -> String {
        format!(
            "[Unit]\n\
             Description=Turnout node daemon (sandboxed runner)\n\
             Wants=network-online.target\n\
             After=network-online.target\n\
             \n\
             [Service]\n\
             Environment=HOME=/root IS_SANDBOX=1\n\
             EnvironmentFile={GUEST_ENV_FILE}\n\
             ExecStart={GUEST_TURNOUTD} --no-provider\n\
             RuntimeDirectory=turnout\n\
             RuntimeDirectoryMode=0700\n\
             Restart=always\n\
             RestartSec=3\n\
             \n\
             [Install]\n\
             WantedBy=multi-user.target\n"
        )
    }

    /// Lowercase `[a-z0-9-]`, collapsed dashes, trimmed.
    pub fn sanitize_label(s: &str) -> String {
        let mut out = String::new();
        for c in s.chars() {
            let c = c.to_ascii_lowercase();
            if c.is_ascii_alphanumeric() {
                out.push(c);
            } else if !out.ends_with('-') {
                out.push('-');
            }
        }
        out.trim_matches('-').to_owned()
    }

    /// Hostname-safe unique instance name: `tc-<label>-<last 8 of node id>` (≤ 63 chars,
    /// starts with a letter).
    pub fn instance_name(name: &str, node_id: &str) -> String {
        let id: String = node_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
            .to_ascii_lowercase();
        let suffix = &id[id.len().saturating_sub(8)..];
        let mut label = sanitize_label(name);
        label.truncate(63 - 4 - suffix.len());
        let label = label.trim_matches('-');
        if label.is_empty() {
            format!("tc-{suffix}")
        } else {
            format!("tc-{label}-{suffix}")
        }
    }
}

/// Minimal HTTP/1.1 client over a Unix domain socket (handles `Content-Length`, chunked, and
/// read-to-EOF bodies). Used for Incus and the Firecracker API.
///
/// The response ends where HTTP framing says it ends, **not** at EOF: `incus-user`'s socket
/// proxy keeps the connection open even when asked to close it.
pub mod uds {
    use anyhow::{Context, anyhow, bail};
    use std::path::Path;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[derive(Debug)]
    pub struct Response {
        pub status: u16,
        pub body: Vec<u8>,
    }

    /// Serialize a request (exposed for tests).
    pub fn encode_request(method: &str, path: &str, body: Option<&serde_json::Value>) -> Vec<u8> {
        let body = body.map(|b| b.to_string()).unwrap_or_default();
        let mut req = format!(
            "{method} {path} HTTP/1.1\r\nHost: localhost\r\nUser-Agent: turnoutd\r\n\
             Accept: application/json\r\nConnection: close\r\n"
        );
        if !body.is_empty() || matches!(method, "POST" | "PUT" | "PATCH") {
            req.push_str("Content-Type: application/json\r\n");
            req.push_str(&format!("Content-Length: {}\r\n", body.len()));
        }
        req.push_str("\r\n");
        req.push_str(&body);
        req.into_bytes()
    }

    #[cfg(unix)]
    pub async fn request(
        socket: &Path,
        method: &str,
        path: &str,
        body: Option<&serde_json::Value>,
    ) -> anyhow::Result<Response> {
        let mut s = tokio::net::UnixStream::connect(socket)
            .await
            .with_context(|| format!("connect {}", socket.display()))?;
        s.write_all(&encode_request(method, path, body)).await?;
        read_response(&mut s).await
    }

    /// `POST` raw bytes with extra headers (Incus files API), streaming `len` bytes of `body`.
    #[cfg(unix)]
    pub async fn upload(
        socket: &Path,
        path: &str,
        headers: &[(&str, String)],
        mut body: impl tokio::io::AsyncRead + Unpin,
        len: u64,
    ) -> anyhow::Result<Response> {
        let mut s = tokio::net::UnixStream::connect(socket)
            .await
            .with_context(|| format!("connect {}", socket.display()))?;
        let mut head = format!(
            "POST {path} HTTP/1.1\r\nHost: localhost\r\nUser-Agent: turnoutd\r\n\
             Connection: close\r\nContent-Type: application/octet-stream\r\n\
             Content-Length: {len}\r\n"
        );
        for (k, v) in headers {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        head.push_str("\r\n");
        s.write_all(head.as_bytes()).await?;
        tokio::io::copy(&mut body, &mut s).await?;
        read_response(&mut s).await
    }

    #[cfg(not(unix))]
    pub async fn upload(
        _socket: &Path,
        _path: &str,
        _headers: &[(&str, String)],
        _body: impl tokio::io::AsyncRead + Unpin,
        _len: u64,
    ) -> anyhow::Result<Response> {
        bail!("unix sockets are not supported on this platform")
    }

    #[cfg(unix)]
    async fn read_response(s: &mut tokio::net::UnixStream) -> anyhow::Result<Response> {
        let mut raw = Vec::new();
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            let n = s.read(&mut buf).await?;
            if n == 0 {
                return parse_response(&raw);
            }
            raw.extend_from_slice(&buf[..n]);
            if is_complete(&raw) {
                return parse_response(&raw);
            }
        }
    }

    /// Does `raw` hold a whole response according to its own framing? Responses with
    /// neither `Content-Length` nor chunked encoding only end at EOF.
    pub fn is_complete(raw: &[u8]) -> bool {
        let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
            return false;
        };
        let head = String::from_utf8_lossy(&raw[..end]).to_ascii_lowercase();
        let framed = head.split("\r\n").skip(1).any(|l| {
            l.starts_with("content-length:")
                || (l.starts_with("transfer-encoding:") && l.contains("chunked"))
        });
        framed && parse_response(raw).is_ok()
    }

    #[cfg(not(unix))]
    pub async fn request(
        _socket: &Path,
        _method: &str,
        _path: &str,
        _body: Option<&serde_json::Value>,
    ) -> anyhow::Result<Response> {
        bail!("unix sockets are not supported on this platform")
    }

    pub fn parse_response(raw: &[u8]) -> anyhow::Result<Response> {
        let end = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or_else(|| anyhow!("truncated HTTP response"))?;
        let head = std::str::from_utf8(&raw[..end])?;
        let mut lines = head.split("\r\n");
        let status_line = lines.next().unwrap_or_default();
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| anyhow!("bad status line {status_line:?}"))?;
        let mut content_length = None;
        let mut chunked = false;
        for l in lines {
            if let Some((k, v)) = l.split_once(':') {
                let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
                if k == "content-length" {
                    content_length = v.parse::<usize>().ok();
                } else if k == "transfer-encoding" && v.eq_ignore_ascii_case("chunked") {
                    chunked = true;
                }
            }
        }
        let rest = &raw[end + 4..];
        let body = if chunked {
            decode_chunked(rest)?
        } else if let Some(n) = content_length {
            if rest.len() < n {
                bail!("short body: {} < {n}", rest.len());
            }
            rest[..n].to_vec()
        } else {
            rest.to_vec()
        };
        Ok(Response { status, body })
    }

    fn decode_chunked(mut b: &[u8]) -> anyhow::Result<Vec<u8>> {
        let mut out = Vec::new();
        loop {
            let nl = b
                .windows(2)
                .position(|w| w == b"\r\n")
                .ok_or_else(|| anyhow!("bad chunk header"))?;
            let size_s = std::str::from_utf8(&b[..nl])?;
            let size = usize::from_str_radix(size_s.split(';').next().unwrap_or("").trim(), 16)
                .with_context(|| format!("bad chunk size {size_s:?}"))?;
            b = &b[nl + 2..];
            if size == 0 {
                return Ok(out);
            }
            if b.len() < size + 2 {
                bail!("truncated chunk");
            }
            out.extend_from_slice(&b[..size]);
            b = &b[size + 2..];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use turnout_protocol::ids::NodeId;

    pub(crate) fn spec(template: Option<&str>) -> ProvisionSpec {
        ProvisionSpec {
            child_node_id: NodeId::new(),
            name: "Feat Auth / VM".into(),
            template: template.map(str::to_owned),
            join_token: "tok_ABC123-xyz".into(),
            hub_endpoint_id: "f00dbeef".into(),
        }
    }

    #[test]
    fn instance_names() {
        let n = bootstrap::instance_name("Feat Auth / VM", "0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b");
        assert_eq!(n, "tc-feat-auth-vm-2e3f4a5b");
        assert_eq!(bootstrap::instance_name("!!!", "abc"), "tc-abc");
        let long = bootstrap::instance_name(&"x".repeat(200), "0123456789");
        assert!(long.len() <= 63, "{long}");
    }

    #[test]
    fn create_body_image_and_copy() {
        let s = spec(None);
        let b = create_body(&s, &["default".into()]).unwrap();
        assert_eq!(b["type"], "container");
        assert_eq!(b["start"], true);
        assert_eq!(b["source"]["type"], "image");
        assert_eq!(b["source"]["alias"], "debian/13");
        assert_eq!(b["source"]["protocol"], "simplestreams");
        assert!(
            !b.to_string().contains("tok_ABC123-xyz"),
            "no token in config"
        );

        let b = create_body(&spec(Some("vm:copy:tmpl/base")), &[]).unwrap();
        assert_eq!(b["type"], "virtual-machine");
        assert_eq!(b["config"]["limits.memory"], "4GiB");
        assert_eq!(
            b["source"],
            json!({"type":"copy","source":"tmpl/base","instance_only":true})
        );

        let b = create_body(&spec(Some("debian-local")), &[]).unwrap();
        assert_eq!(b["source"], json!({"type":"image","alias":"debian-local"}));
        let fp = "a".repeat(64);
        let b = create_body(&spec(Some(&fp)), &[]).unwrap();
        assert_eq!(b["source"]["fingerprint"], fp);
    }

    #[test]
    fn rejects_unsafe_tokens() {
        let mut s = spec(None);
        s.join_token = "abc\nExecStart=/bin/evil".into();
        assert!(bootstrap::GuestEnv::from_spec(&s).is_err());
    }

    #[test]
    fn cloud_init_is_valid_yaml_shape() {
        let env = bootstrap::GuestEnv::from_spec(&spec(None)).unwrap();
        let ud = env.cloud_init_user_data();
        // Every content line is indented under its `content: |` block.
        assert!(ud.contains("    content: |\n      TURNOUT_HOME=/var/lib/turnout\n"));
        assert!(ud.contains("TURNOUT_RUNTIME_DIR=/run/turnout\n"));
        assert!(ud.contains("RuntimeDirectory=turnout\n"));
        assert!(ud.contains("      [Service]\n"));
        assert!(ud.contains("runcmd:\n  - [systemctl, daemon-reload]\n"));
        assert_eq!(env.to_json()["TURNOUT_ISOLATION_TIER"], "sandboxed");
    }

    #[test]
    fn status_mapping_and_bodies() {
        assert_eq!(map_status("Running"), NodeStatus::Online);
        assert_eq!(map_status("Stopped"), NodeStatus::Offline);
        assert_eq!(map_status("Starting"), NodeStatus::Provisioning);
        assert_eq!(state_body("stop", true)["force"], true);
        let e = exec_body(&["sh", "-c", "echo hi"]);
        assert_eq!(e["command"], json!(["sh", "-c", "echo hi"]));
        assert_eq!(e["record-output"], true);
        assert_eq!(urlencode("user-1000"), "user-1000");
        assert_eq!(urlencode("a b/c"), "a%20b%2Fc");
    }

    #[test]
    fn http_codec() {
        let req = uds::encode_request("PUT", "/1.0/x", Some(&json!({"a":1})));
        let s = String::from_utf8(req).unwrap();
        assert!(s.starts_with("PUT /1.0/x HTTP/1.1\r\n"));
        assert!(s.contains("Content-Length: 7\r\n"));
        assert!(s.ends_with("\r\n\r\n{\"a\":1}"));

        let r = uds::parse_response(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}").unwrap();
        assert_eq!((r.status, r.body.as_slice()), (200, &b"{}"[..]));
        let r = uds::parse_response(
            b"HTTP/1.1 202 Accepted\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2;x=y\r\nde\r\n0\r\n\r\n",
        )
        .unwrap();
        assert_eq!((r.status, r.body.as_slice()), (202, &b"abcde"[..]));
        assert!(uds::parse_response(b"garbage").is_err());
    }

    /// Fake Incus daemon on a Unix socket: replays canned responses and records requests.
    #[cfg(unix)]
    async fn fake_incus(
        responses: Vec<(u16, Value)>,
    ) -> (
        tempfile::TempDir,
        PathBuf,
        tokio::task::JoinHandle<Vec<String>>,
    ) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("incus.sock");
        let listener = tokio::net::UnixListener::bind(&sock).unwrap();
        let h = tokio::spawn(async move {
            let mut seen = Vec::new();
            for (status, body) in responses {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                // Read headers + Content-Length body.
                loop {
                    let n = s.read(&mut tmp).await.unwrap();
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..end]).to_string();
                        let cl = head
                            .lines()
                            .find_map(|l| l.strip_prefix("Content-Length: "))
                            .and_then(|v| v.parse::<usize>().ok())
                            .unwrap_or(0);
                        if buf.len() >= end + 4 + cl || n == 0 {
                            break;
                        }
                    }
                    if n == 0 {
                        break;
                    }
                }
                seen.push(String::from_utf8_lossy(&buf).into_owned());
                let body = body.to_string();
                let resp = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                s.write_all(resp.as_bytes()).await.unwrap();
            }
            seen
        });
        (dir, sock, h)
    }

    /// `incus-user` answers but never closes the connection; that must not look like a
    /// hang (it used to hide Incus from every node).
    #[cfg(unix)]
    #[tokio::test]
    async fn answers_without_waiting_for_eof() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("incus.sock");
        let listener = tokio::net::UnixListener::bind(&sock).unwrap();
        tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut tmp = [0u8; 4096];
            let _ = s.read(&mut tmp).await;
            s.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nf\r\n{\"type\":")
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
            s.write_all(b"\"sync\"}\r\n0\r\n\r\n").await.unwrap();
            std::future::pending::<()>().await;
        });
        let p = IncusProvider::new(&sock, None);
        let v = tokio::time::timeout(Duration::from_secs(5), p.call("GET", "/1.0", None))
            .await
            .expect("must not wait for EOF")
            .unwrap();
        assert_eq!(v["type"], "sync");
    }

    #[test]
    fn bundle_parses_loader_output() {
        let ldd = "\tlinux-vdso.so.1 (0x00007f)\n\
            \tlibgcc_s.so.1 => /nix/store/a/lib/libgcc_s.so.1 (0x00007f)\n\
            \tlibgone.so => not found\n\
            \t/lib64/ld-linux-x86-64.so.2 => /nix/store/b/lib/ld-linux-x86-64.so.2 (0x0)\n";
        let b = bootstrap::bundle_from(Path::new("/x/turnoutd"), ldd);
        let dst: Vec<&str> = b.files.iter().map(|(_, d)| d.as_str()).collect();
        assert_eq!(
            dst,
            [
                "/opt/turnout/lib/turnoutd",
                "/opt/turnout/lib/libgcc_s.so.1",
                "/opt/turnout/lib/ld-linux-x86-64.so.2"
            ]
        );
        assert_eq!(
            b.files[2].0,
            Path::new("/nix/store/b/lib/ld-linux-x86-64.so.2")
        );
        assert!(b.launcher.contains(
            "exec /opt/turnout/lib/ld-linux-x86-64.so.2 --library-path /opt/turnout/lib \
             /opt/turnout/lib/turnoutd \"$@\""
        ));
        // Static binary: run it directly.
        let b = bootstrap::bundle_from(Path::new("/x/turnoutd"), "\tstatically linked\n");
        assert_eq!(b.files.len(), 1);
        assert!(b.launcher.contains("exec /opt/turnout/lib/turnoutd"));
    }

    /// A guest that can't be set up is deleted, and the error says why.
    #[cfg(unix)]
    #[tokio::test]
    async fn failed_setup_removes_the_instance() {
        let op = || json!({"type":"async","status_code":100,"operation":"/1.0/operations/op1"});
        let done = || json!({"type":"sync","metadata":{"status":"Success","err":""}});
        let ran = |code: i64| {
            json!({"type":"sync","metadata":{"status":"Success",
                   "metadata":{"return":code,"output":{}}}})
        };
        let (_d, sock, h) = fake_incus(vec![
            (202, op()),
            (200, done()), // create
            (202, op()),
            (200, ran(0)), // exec true
            (202, op()),
            (200, ran(1)), // mkdir fails
            (202, op()),
            (200, done()), // stop
            (202, op()),
            (200, done()), // delete
        ])
        .await;
        let mut p = IncusProvider::new(&sock, Some("user-1000".into()));
        p.guest_daemon = Some("/bin/sh".into());
        let err = p
            .provision(&spec(Some("images:alpine/3.20")))
            .await
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("creating guest directories"),
            "{err:#}"
        );
        let reqs = h.await.unwrap();
        assert!(reqs[0].starts_with("POST /1.0/instances?project=user-1000 HTTP/1.1"));
        assert!(reqs[0].contains("\"alias\":\"alpine/3.20\""));
        assert!(
            reqs[1]
                .starts_with("GET /1.0/operations/op1/wait?timeout=600&project=user-1000 HTTP/1.1")
        );
        assert!(reqs[8].starts_with("DELETE /1.0/instances/tc-feat-auth-vm-"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn status_and_errors() {
        let (_d, sock, h) = fake_incus(vec![
            (200, json!({"type":"sync","metadata":{"status":"Running"}})),
            (
                404,
                json!({"type":"error","error":"Instance not found","error_code":404}),
            ),
        ])
        .await;
        let p = IncusProvider::new(&sock, None);
        assert_eq!(p.status("tc-x").await.unwrap(), NodeStatus::Online);
        let err = p.status("missing").await.unwrap_err();
        assert!(format!("{err:#}").contains("Instance not found"), "{err:#}");
        let reqs = h.await.unwrap();
        assert!(reqs[0].starts_with("GET /1.0/instances/tc-x/state HTTP/1.1"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn missing_socket_is_graceful_error() {
        let p = IncusProvider::new("/nonexistent/incus.sock", None);
        let err = p.start("x").await.unwrap_err();
        assert!(format!("{err:#}").contains("/nonexistent/incus.sock"));
    }
}
