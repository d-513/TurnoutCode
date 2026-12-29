//! Incus over its REST API: the local Unix socket, `https://host:8443` with a client
//! certificate, or either through a computer (`via_node`).
//!
//! * Without `url` and `socket` on a `direct` route the socket is found like the `incus` CLI
//!   does: `/run/incus` or `/var/lib/incus`, and the `incus-user` socket (project
//!   `user-<uid>`) when only that one is writable.
//! * Default images: Fedora Cloud (`images:fedora/45/cloud`) for both VMs (default when `qemu` is
//!   available) and containers. Also supports native OCI pulls (`oci:<ref>` or direct registry
//!   refs such as `registry.fedoraproject.org/fedora:45`, `ghcr.io/...`), `images:<alias>`,
//!   `copy:<instance>[/<snapshot>]`, local aliases, and 64-hex fingerprints.
//! * Guest setup: probes for a baked `turnoutd` first; if absent, pushes the Hub's local
//!   `turnoutd` tarball directly over Incus `/files` (works without `curl`/`wget` in the guest),
//!   falling back to `bootstrap_script` Hub download when the Hub lacks a binary for that arch.

use super::{
    CreateSpec, Problem, SandboxBackend, guest,
    route::{self, Endpoint, Http, Tls},
};
use crate::state::AppState;
use anyhow::{Context, anyhow, bail};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};
use turnout_protocol::{
    model::NodeStatus,
    sandboxes::{
        BackendRoute, DEFAULT_INCUS_CONTAINER_IMAGE, DEFAULT_INCUS_VM_IMAGE, ForwardTarget,
        GUEST_DIR, GUEST_DONE_MARKER, GUEST_ENV_FILE, GUEST_PATH, GUEST_SCRIPT, GUEST_UNIT,
        GuestStart, IncusSettings, RESOLVE_DAEMON_SNIPPET, SandboxBackendKind, SandboxCapabilities,
        bootstrap_script, instance_name, parse_target, secrets, systemd_unit, systemd_unit_for,
        validate_incus_extra_config,
    },
};

pub const DEFAULT_VM_IMAGE: &str = DEFAULT_INCUS_VM_IMAGE;
pub const DEFAULT_CONTAINER_IMAGE: &str = DEFAULT_INCUS_CONTAINER_IMAGE;
pub const DEFAULT_VM_CPUS: u32 = 4;
pub const DEFAULT_VM_MEMORY: &str = "4GiB";
pub const DEFAULT_VM_DISK: &str = "30GiB";
const IMAGES_SERVER: &str = "https://images.linuxcontainers.org";
const OP_TIMEOUT_SECS: u64 = 600;

pub struct Incus {
    state: AppState,
    route: BackendRoute,
    settings: IncusSettings,
    secrets: BTreeMap<String, String>,
}

/// One connection's worth: the client and the project to use.
struct Conn {
    http: Http,
    project: Option<String>,
}

impl Incus {
    pub fn new(
        state: AppState,
        route: BackendRoute,
        settings: IncusSettings,
        secrets: BTreeMap<String, String>,
    ) -> Self {
        Self {
            state,
            route,
            settings,
            secrets,
        }
    }

    async fn connect(&self, project_override: Option<&str>) -> Result<Conn, Problem> {
        let url = self
            .settings
            .url
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty());
        let mut tls = Tls {
            server_cert: self.settings.server_cert.clone(),
            insecure: self.settings.insecure_tls,
            identity: None,
        };
        let cert = self.secrets.get(secrets::INCUS_CLIENT_CERT);
        let key = self.secrets.get(secrets::INCUS_CLIENT_KEY);
        match (cert, key) {
            (Some(c), Some(k)) => tls.identity = Some((c.clone(), k.clone())),
            (None, None) => {}
            _ => {
                return Err(Problem::misconfigured(
                    "the client certificate needs both client_cert and client_key",
                ));
            }
        }
        let mut project = project_override
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                self.settings
                    .project
                    .as_deref()
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .map(str::to_owned)
            });
        // Through a computer to host:port without a URL: Incus' HTTPS API at that address.
        let routed_url = match (&url, &self.route) {
            (None, BackendRoute::ViaNode { target, .. }) => match parse_target(target) {
                Some(ForwardTarget::Tcp(hostport)) => Some(format!("https://{hostport}")),
                _ => None,
            },
            _ => None,
        };
        let url = url.or(routed_url.as_deref());
        let endpoint = match (url, &self.route) {
            (Some(u), _) => {
                if u.starts_with("https://") && tls.identity.is_none() {
                    return Err(Problem::misconfigured(
                        "Incus over HTTPS needs a client certificate (client_cert, client_key)",
                    ));
                }
                Endpoint::Url(u)
            }
            (None, BackendRoute::ViaNode { .. }) => Endpoint::Socket(PathBuf::new()),
            (None, BackendRoute::Direct) => {
                let (socket, implied) = match self.settings.socket.as_deref() {
                    Some(s) if !s.is_empty() => (PathBuf::from(s), None),
                    _ => resolve_socket(),
                };
                if !socket.exists() {
                    return Err(Problem::misconfigured(format!(
                        "no Incus socket at {} on the Hub: install Incus here, set a URL, \
                         or route through the computer that has it",
                        socket.display()
                    )));
                }
                project = project.or(implied);
                Endpoint::Socket(socket)
            }
        };
        let http = route::connect(&self.state, &self.route, endpoint, &tls).await?;
        Ok(Conn { http, project })
    }

    async fn conn(&self, project_override: Option<&str>) -> anyhow::Result<Conn> {
        self.connect(project_override)
            .await
            .map_err(|p| anyhow!(p.reason))
    }
}

impl Conn {
    fn path(&self, path: &str) -> String {
        match &self.project {
            Some(p) => {
                let sep = if path.contains('?') { '&' } else { '?' };
                format!("{path}{sep}project={}", urlencode(p))
            }
            None => path.to_owned(),
        }
    }

    async fn raw(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        timeout: Option<Duration>,
    ) -> anyhow::Result<(u16, Vec<u8>)> {
        let m = reqwest::Method::from_bytes(method.as_bytes())?;
        let mut req = self.http.client.request(m, self.http.url(&self.path(path)));
        if let Some(b) = body {
            req = req.json(b);
        }
        if let Some(t) = timeout {
            req = req.timeout(t);
        }
        let resp = req
            .send()
            .await
            .with_context(|| format!("incus {method} {path}"))?;
        let status = resp.status().as_u16();
        Ok((status, resp.bytes().await?.to_vec()))
    }

    /// One API call. Returns the response envelope; waits for async operations.
    async fn call(&self, method: &str, path: &str, body: Option<&Value>) -> anyhow::Result<Value> {
        let (status, bytes) = self.raw(method, path, body, None).await?;
        let v: Value = serde_json::from_slice(&bytes)
            .with_context(|| format!("incus {method} {path}: non-JSON response"))?;
        check_envelope(&v, status)?;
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
        let (status, bytes) = self
            .raw(
                "GET",
                &path,
                None,
                Some(Duration::from_secs(OP_TIMEOUT_SECS + 30)),
            )
            .await?;
        let v: Value = serde_json::from_slice(&bytes)?;
        check_envelope(&v, status)?;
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
        self.call(
            "PUT",
            &format!("/1.0/instances/{}/state", urlencode(instance)),
            Some(&state_body(action, force)),
        )
        .await?;
        Ok(())
    }

    /// Run a command in the instance and collect its output.
    async fn exec(&self, instance: &str, argv: &[&str]) -> anyhow::Result<ExecOutput> {
        let v = self
            .call(
                "POST",
                &format!("/1.0/instances/{}/exec", urlencode(instance)),
                Some(&exec_body(argv)),
            )
            .await?;
        let md = &v["metadata"]["metadata"];
        let mut out = ExecOutput {
            exit_code: md["return"].as_i64().unwrap_or(-1),
            stdout: String::new(),
            stderr: String::new(),
        };
        for (fd, slot) in [("1", &mut out.stdout), ("2", &mut out.stderr)] {
            if let Some(log) = md["output"][fd].as_str() {
                let (_, body) = self.raw("GET", log, None, None).await?;
                *slot = String::from_utf8_lossy(&body).into_owned();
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
        body: &[u8],
    ) -> anyhow::Result<()> {
        let url = self.http.url(&self.path(&format!(
            "/1.0/instances/{}/files?path={}",
            urlencode(instance),
            urlencode(path)
        )));
        let resp = self
            .http
            .client
            .post(url)
            .header("X-Incus-uid", "0")
            .header("X-Incus-gid", "0")
            .header("X-Incus-mode", mode)
            .header("X-Incus-type", "file")
            .header("X-Incus-write", "overwrite")
            .header("Content-Type", "application/octet-stream")
            .body(body.to_vec())
            .send()
            .await
            .with_context(|| format!("incus push {path}"))?;
        let status = resp.status().as_u16();
        let v: Value = serde_json::from_slice(&resp.bytes().await?)
            .with_context(|| format!("incus push {path}: non-JSON response"))?;
        check_envelope(&v, status).with_context(|| format!("incus push {path}"))
    }

    /// Run a shell script in the guest; an error carries the tail of its output.
    async fn sh(&self, instance: &str, what: &str, script: &str) -> anyhow::Result<()> {
        let out = self
            .exec(instance, &["sh", "-c", script])
            .await
            .with_context(|| what.to_owned())?;
        if out.exit_code != 0 {
            bail!("{what} failed ({}): {}", out.exit_code, out.tail());
        }
        Ok(())
    }

    async fn setup_guest(
        &self,
        instance: &str,
        spec: &CreateSpec,
        guest_daemon_dir: Option<&Path>,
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
        let probe_script = format!(
            "export PATH=\"{GUEST_PATH}:$PATH\"\n\
             {RESOLVE_DAEMON_SNIPPET}\n\
             if [ -d /run/systemd/system ] && command -v systemctl >/dev/null 2>&1; then s=1; else s=0; fi\n\
             printf 'ARCH=%s\\nBAKED=%s\\nSYSTEMD=%s\\n' \"$(uname -m 2>/dev/null || true)\" \"$TURNOUTD_BIN\" \"$s\"\n"
        );
        let probe = self
            .exec(instance, &["sh", "-c", &probe_script])
            .await
            .context("probing guest environment")?;
        let (arch, baked, has_systemd) = parse_probe_output(&probe.stdout);

        self.sh(
            instance,
            "creating guest directories",
            "mkdir -p /etc/turnout",
        )
        .await?;
        let env = spec.guest.env_file().map_err(|e| anyhow!(e))?;
        self.push(instance, GUEST_ENV_FILE, "0600", env.as_bytes())
            .await?;

        let git = git_config_snippet(spec);

        // 1. Baked daemon detected: never download or push turnoutd, just start it.
        if let Some(baked_bin) = baked {
            tracing::info!(
                instance,
                baked = %baked_bin,
                has_systemd,
                "using baked turnoutd in Incus guest"
            );
            if has_systemd {
                let unit = systemd_unit_for(&baked_bin);
                self.push(instance, GUEST_UNIT, "0644", unit.as_bytes())
                    .await?;
                let script = format!(
                    "set -e\n\
                     {git}\
                     systemctl daemon-reload\n\
                     systemctl enable --now turnoutd.service\n\
                     mkdir -p /var/lib/turnout\n\
                     touch {GUEST_DONE_MARKER}\n"
                );
                return self.sh(instance, "starting baked turnoutd", &script).await;
            }
            let bg = launch_bg_snippet(&baked_bin);
            let script = format!("set -e\n{git}{bg}");
            return self.sh(instance, "starting baked turnoutd", &script).await;
        }

        // 2. Direct push via Incus `/files` when the Hub has a daemon bundle for the guest arch
        //    (works even in minimal images without curl/wget).
        if let Some(ref arch_str) = arch
            && let Ok(tar) = guest::daemon_tar(guest_daemon_dir, arch_str).await
        {
            tracing::info!(
                instance,
                arch = %arch_str,
                has_systemd,
                "pushing turnoutd tar directly into Incus guest"
            );
            self.push(instance, "/tmp/turnoutd.tar", "0600", &tar)
                .await?;
            if has_systemd {
                let unit = systemd_unit_for("/usr/local/bin/turnoutd");
                self.push(instance, GUEST_UNIT, "0644", unit.as_bytes())
                    .await?;
            }
            let start = if has_systemd {
                format!(
                    "systemctl daemon-reload\n\
                     systemctl enable --now turnoutd.service\n\
                     mkdir -p /var/lib/turnout\n\
                     touch {GUEST_DONE_MARKER}\n"
                )
            } else {
                launch_bg_snippet("/usr/local/bin/turnoutd")
            };
            let unpack = format!(
                "set -e\n\
                 target_dir=\"{GUEST_DIR}\"\n\
                 if [ -L \"{GUEST_DIR}\" ]; then target_dir=\"$(readlink -f \"{GUEST_DIR}\")\"; fi\n\
                 mkdir -p \"$(dirname \"$target_dir\")\"\n\
                 rm -rf \"${{target_dir}}.new\" && mkdir -p \"${{target_dir}}.new\"\n\
                 tar -xf /tmp/turnoutd.tar -C \"${{target_dir}}.new\"\n\
                 rm -f /tmp/turnoutd.tar\n\
                 rm -rf \"$target_dir\" && mv \"${{target_dir}}.new\" \"$target_dir\"\n\
                 mkdir -p /usr/local/bin\n\
                 ln -sf \"{GUEST_DIR}/turnoutd\" /usr/local/bin/turnoutd\n\
                 {git}\
                 {start}"
            );
            return self
                .sh(instance, "installing pushed turnoutd", &unpack)
                .await;
        }

        // 3. Fallback: run `bootstrap_script` (downloads `turnoutd` from Hub HTTP endpoint).
        let use_systemd = has_systemd || arch.is_none();
        let start_mode = if use_systemd {
            GuestStart::Systemd
        } else {
            GuestStart::Caller
        };
        let script = bootstrap_script(&spec.guest, start_mode);
        if use_systemd {
            let unit = systemd_unit();
            self.push(instance, GUEST_UNIT, "0644", unit.as_bytes())
                .await?;
        }
        self.push(instance, GUEST_SCRIPT, "0700", script.as_bytes())
            .await?;
        self.sh(
            instance,
            "setting up the guest",
            &format!("sh {GUEST_SCRIPT}"),
        )
        .await?;
        if !use_systemd {
            let bg = launch_bg_snippet("/usr/local/bin/turnoutd");
            self.sh(instance, "starting turnoutd", &format!("set -e\n{bg}"))
                .await?;
        }
        Ok(())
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
}

#[async_trait::async_trait]
impl SandboxBackend for Incus {
    fn kind(&self) -> SandboxBackendKind {
        SandboxBackendKind::Incus
    }

    async fn probe(&self) -> Result<SandboxCapabilities, Problem> {
        let c = self.connect(None).await?;
        let v = c
            .call("GET", "/1.0", None)
            .await
            .map_err(|e| Problem::unreachable(format!("{e:#}")))?;
        let md = &v["metadata"];
        if md["auth"].as_str().is_some_and(|a| a != "trusted") {
            return Err(Problem::misconfigured(
                "Incus doesn't trust the Hub's client certificate: add it with \
                 `incus config trust add-certificate`",
            ));
        }
        // `"lxc | qemu"`: the drivers this server can run instances with.
        let drivers = md["environment"]["driver"].as_str().unwrap_or("lxc");
        Ok(SandboxCapabilities {
            containers: drivers.contains("lxc"),
            vms: drivers.contains("qemu"),
        })
    }

    /// Create + start the instance, then set the guest up. A guest that can't be set up is
    /// deleted again, so nothing half-made is left behind.
    async fn create(&self, spec: &CreateSpec) -> anyhow::Result<String> {
        spec.guest.env_vars().map_err(|e| anyhow!(e))?;
        validate_incus_extra_config(&self.settings.extra_config).map_err(|e| anyhow!(e))?;
        validate_incus_extra_config(&spec.incus.extra_config).map_err(|e| anyhow!(e))?;
        let project_override = spec
            .incus
            .project
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty());
        let c = self.conn(project_override).await?;
        let body = create_body(spec, &self.settings);
        let name = body["name"].as_str().unwrap_or_default().to_owned();
        c.call("POST", "/1.0/instances", Some(&body)).await?;
        tracing::info!(instance = %name, child = %spec.child, "incus instance created");
        if let Err(e) = c
            .setup_guest(&name, spec, self.state.config.guest_daemon_dir.as_deref())
            .await
        {
            tracing::warn!(instance = %name, error = format!("{e:#}"), "guest setup failed");
            if let Err(e) = c.destroy(&name).await {
                tracing::warn!(instance = %name, error = %e, "removing failed guest");
            }
            return Err(e.context(format!("setting up {name}")));
        }
        tracing::info!(instance = %name, child = %spec.child, "incus guest ready");
        let default_proj = self
            .settings
            .project
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty());
        Ok(match project_override {
            Some(p) if default_proj != Some(p) => format!("{name}@{p}"),
            _ => name,
        })
    }

    async fn start(&self, instance: &str) -> anyhow::Result<()> {
        let (inst, proj) = split_instance(instance);
        self.conn(proj).await?.set_state(inst, "start", false).await
    }

    async fn stop(&self, instance: &str) -> anyhow::Result<()> {
        let (inst, proj) = split_instance(instance);
        self.conn(proj).await?.set_state(inst, "stop", false).await
    }

    async fn destroy(&self, instance: &str) -> anyhow::Result<()> {
        let (inst, proj) = split_instance(instance);
        self.conn(proj).await?.destroy(inst).await
    }

    async fn status(&self, instance: &str) -> anyhow::Result<NodeStatus> {
        let (inst, proj) = split_instance(instance);
        let v = self
            .conn(proj)
            .await?
            .call(
                "GET",
                &format!("/1.0/instances/{}/state", urlencode(inst)),
                None,
            )
            .await?;
        Ok(map_status(v["metadata"]["status"].as_str().unwrap_or("")))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecOutput {
    pub exit_code: i64,
    pub stdout: String,
    pub stderr: String,
}

impl ExecOutput {
    pub fn tail(&self) -> String {
        let all = format!("{}\n{}", self.stdout.trim(), self.stderr.trim());
        let tail: Vec<&str> = all.trim().lines().rev().take(8).collect();
        tail.into_iter().rev().collect::<Vec<_>>().join("\n")
    }
}

/// The Incus socket on the Hub, and the project it implies (`incus-user` gives every user
/// their own).
fn resolve_socket() -> (PathBuf, Option<String>) {
    let dir = if Path::new("/run/incus/unix.socket").exists() {
        PathBuf::from("/run/incus")
    } else {
        PathBuf::from("/var/lib/incus")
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

fn split_instance(instance: &str) -> (&str, Option<&str>) {
    match instance.split_once('@') {
        Some((name, proj)) if !proj.is_empty() => (name, Some(proj)),
        _ => (instance, None),
    }
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn git_config_snippet(spec: &CreateSpec) -> String {
    format!(
        "if command -v git >/dev/null 2>&1; then\n\
         git config --file /root/.gitconfig user.name {name}\n\
         git config --file /root/.gitconfig user.email {email}\n\
         fi\n\
         {dotfiles}",
        name = sh_quote(&spec.guest.git_name),
        email = sh_quote(&spec.guest.git_email),
        dotfiles = turnout_protocol::sandboxes::dotfiles_snippet(
            spec.guest.dotfiles_repo.as_deref(),
            "/root",
        ),
    )
}

fn launch_bg_snippet(bin: &str) -> String {
    format!(
        "mkdir -p /var/lib/turnout /run/turnout\n\
         chmod 700 /run/turnout\n\
         set -a; . {GUEST_ENV_FILE}; set +a\n\
         export HOME=/root IS_SANDBOX=1 RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/usr/local/cargo\n\
         export PATH=\"{GUEST_PATH}:$PATH\"\n\
         nohup {bin} --host-sandboxes off >/var/log/turnoutd.log 2>&1 </dev/null &\n\
         touch {GUEST_DONE_MARKER}\n",
        bin = sh_quote(bin),
    )
}

pub(crate) fn parse_probe_output(stdout: &str) -> (Option<String>, Option<String>, bool) {
    let mut arch = None;
    let mut baked = None;
    let mut has_systemd = false;
    for line in stdout.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("ARCH=") {
            let v = v.trim();
            if !v.is_empty() {
                arch = Some(v.to_owned());
            }
        } else if let Some(v) = line.strip_prefix("BAKED=") {
            let v = v.trim();
            if !v.is_empty()
                && !v
                    .bytes()
                    .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
            {
                baked = Some(v.to_owned());
            }
        } else if let Some(v) = line.strip_prefix("SYSTEMD=") {
            has_systemd = v.trim() == "1";
        }
    }
    (arch, baked, has_systemd)
}

fn parse_oci_ref(raw: &str) -> (String, String) {
    let r = raw.trim();
    if let Some((first, rest)) = r.split_once('/')
        && !rest.is_empty()
        && (first.contains('.') || first.contains(':') || first == "localhost")
    {
        return (format!("https://{first}"), rest.to_owned());
    }
    let alias = if r.contains('/') {
        r.to_owned()
    } else {
        format!("library/{r}")
    };
    ("https://docker.io".to_owned(), alias)
}

/// Convert an image specifier into an Incus `POST /1.0/instances` `source` object.
pub(crate) fn image_source(tmpl: &str) -> Value {
    let tmpl = tmpl.trim();
    if let Some(src) = tmpl.strip_prefix("copy:") {
        json!({ "type": "copy", "source": src, "instance_only": true })
    } else if let Some(oci_ref) = tmpl.strip_prefix("oci:") {
        let (server, alias) = parse_oci_ref(oci_ref);
        json!({
            "type": "image",
            "protocol": "oci",
            "server": server,
            "alias": alias,
            "mode": "pull",
        })
    } else if let Some(alias) = tmpl.strip_prefix("images:") {
        json!({
            "type": "image",
            "alias": alias,
            "server": IMAGES_SERVER,
            "protocol": "simplestreams",
            "mode": "pull",
        })
    } else if tmpl.len() == 64 && tmpl.bytes().all(|b| b.is_ascii_hexdigit()) {
        json!({ "type": "image", "fingerprint": tmpl })
    } else if let Some((first, rest)) = tmpl.split_once('/')
        && !rest.is_empty()
        && (first.contains('.') || first == "localhost" || first.starts_with("localhost:"))
    {
        json!({
            "type": "image",
            "protocol": "oci",
            "server": format!("https://{first}"),
            "alias": rest,
            "mode": "pull",
        })
    } else {
        json!({ "type": "image", "alias": tmpl })
    }
}

/// `POST /1.0/instances` body.
pub(crate) fn create_body(spec: &CreateSpec, s: &IncusSettings) -> Value {
    let name = instance_name(&spec.name, spec.child);
    let want_vm = spec.vm.unwrap_or(s.default_vm);
    let non_empty = |v: &Option<String>| {
        v.as_deref()
            .map(str::trim)
            .filter(|i| !i.is_empty())
            .map(str::to_owned)
    };
    let default = if want_vm {
        non_empty(&s.vm_image)
            .or_else(|| non_empty(&spec.incus.default_vm_image))
            .unwrap_or_else(|| DEFAULT_VM_IMAGE.to_owned())
    } else {
        non_empty(&s.image)
            .or_else(|| non_empty(&spec.incus.default_container_image))
            .unwrap_or_else(|| DEFAULT_CONTAINER_IMAGE.to_owned())
    };
    let tmpl = non_empty(&spec.template).unwrap_or(default);
    let (vm, tmpl) = match tmpl.strip_prefix("vm:") {
        Some(rest) => (true, rest.to_owned()),
        None => (want_vm, tmpl),
    };
    let source = image_source(&tmpl);

    let mut config = serde_json::Map::new();
    // Apply backend extra_config first, then per-provision overrides on top.
    for (k, v) in s.extra_config.iter().chain(spec.incus.extra_config.iter()) {
        let k = k.trim();
        if !k.is_empty()
            && !k.starts_with("user.turnout.")
            && !k
                .bytes()
                .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
        {
            config.insert(k.to_owned(), json!(v));
        }
    }

    let mem_from_mib = spec.mem_mib.filter(|&m| m > 0).map(|m| format!("{m}MiB"));
    let memory = mem_from_mib
        .or_else(|| non_empty(&spec.incus.memory))
        .or_else(|| non_empty(&s.memory));
    let cpus = spec.cpus.or(s.cpus);

    if vm {
        let cpus = cpus.unwrap_or(DEFAULT_VM_CPUS).max(1);
        let mem = memory.unwrap_or_else(|| DEFAULT_VM_MEMORY.to_owned());
        config.insert("limits.cpu".into(), json!(cpus.to_string()));
        config.insert("limits.memory".into(), json!(mem));
    } else {
        if let Some(cpus) = cpus.filter(|&c| c > 0) {
            config.insert("limits.cpu".into(), json!(cpus.to_string()));
        }
        if let Some(mem) = memory {
            config.insert("limits.memory".into(), json!(mem));
        }
    }

    if let Some(sb) = spec.incus.secure_boot.or(s.secure_boot) {
        config.insert(
            "security.secureboot".into(),
            json!(if sb { "true" } else { "false" }),
        );
    }

    let cloud_init = spec
        .incus
        .cloud_init
        .as_deref()
        .filter(|c| !c.trim().is_empty())
        .or_else(|| s.cloud_init.as_deref().filter(|c| !c.trim().is_empty()));
    if let Some(ci) = cloud_init {
        config.insert("cloud-init.user-data".into(), json!(ci));
    }

    // Always set Turnout's own metadata LAST so extra_config can never clobber it.
    // The join token only travels in the guest's env file, never in instance config.
    config.insert("user.turnout.node_id".into(), json!(spec.child.to_string()));

    let profile = non_empty(&spec.incus.profile)
        .or_else(|| non_empty(&s.profile))
        .unwrap_or_else(|| "default".into());
    let mut body = json!({
        "name": name,
        "type": if vm { "virtual-machine" } else { "container" },
        "start": true,
        "source": source,
        "profiles": [profile],
        "config": Value::Object(config),
        "description": format!("turnout sandbox {}", spec.child),
    });

    let disk_size = non_empty(&spec.incus.disk_size).or_else(|| non_empty(&s.disk_size));
    let storage_pool = non_empty(&spec.incus.storage_pool).or_else(|| non_empty(&s.storage_pool));
    if vm {
        let disk = disk_size.unwrap_or_else(|| DEFAULT_VM_DISK.to_owned());
        let mut root = serde_json::Map::new();
        root.insert("path".into(), json!("/"));
        root.insert("type".into(), json!("disk"));
        root.insert("size".into(), json!(disk));
        if let Some(pool) = storage_pool {
            root.insert("pool".into(), json!(pool));
        }
        body["devices"] = json!({ "root": Value::Object(root) });
    } else if disk_size.is_some() || storage_pool.is_some() {
        let mut root = serde_json::Map::new();
        root.insert("path".into(), json!("/"));
        root.insert("type".into(), json!("disk"));
        if let Some(disk) = disk_size {
            root.insert("size".into(), json!(disk));
        }
        if let Some(pool) = storage_pool {
            root.insert("pool".into(), json!(pool));
        }
        body["devices"] = json!({ "root": Value::Object(root) });
    }
    body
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandboxes::IncusOverrides;
    use turnout_protocol::{ids::NodeId, sandboxes::GuestBootstrap};

    fn spec(template: Option<&str>, vm: Option<bool>) -> CreateSpec {
        CreateSpec {
            child: NodeId::new(),
            name: "Feat Auth / VM".into(),
            template: template.map(str::to_owned),
            vm,
            guest: GuestBootstrap {
                hub_url: "http://10.0.0.1:7878".into(),
                hub_endpoint_id: "f00dbeef".into(),
                join_token: "tok_ABC123-xyz".into(),
                name: "x".into(),
                git_name: "Turnout".into(),
                git_email: "t@x".into(),
                dotfiles_repo: None,
            },
            cpus: None,
            mem_mib: None,
            network: None,
            runtime: None,
            incus: IncusOverrides::default(),
        }
    }

    #[test]
    fn image_source_supports_all_six_formats() {
        // 1. copy:<instance>
        assert_eq!(
            image_source("copy:tmpl/base"),
            json!({"type": "copy", "source": "tmpl/base", "instance_only": true})
        );
        // 2. oci:<ref> (with registry, org/repo, and bare Docker Hub image)
        assert_eq!(
            image_source("oci:ghcr.io/acme/dev:latest"),
            json!({
                "type": "image",
                "protocol": "oci",
                "server": "https://ghcr.io",
                "alias": "acme/dev:latest",
                "mode": "pull",
            })
        );
        assert_eq!(
            image_source("oci:ubuntu:24.04"),
            json!({
                "type": "image",
                "protocol": "oci",
                "server": "https://docker.io",
                "alias": "library/ubuntu:24.04",
                "mode": "pull",
            })
        );
        assert_eq!(
            image_source("oci:myorg/tool:v2"),
            json!({
                "type": "image",
                "protocol": "oci",
                "server": "https://docker.io",
                "alias": "myorg/tool:v2",
                "mode": "pull",
            })
        );
        assert_eq!(
            image_source("oci:localhost:5000/app:dev"),
            json!({
                "type": "image",
                "protocol": "oci",
                "server": "https://localhost:5000",
                "alias": "app:dev",
                "mode": "pull",
            })
        );
        // 3. Direct registry OCI ref without `oci:` prefix
        assert_eq!(
            image_source("registry.fedoraproject.org/fedora:45"),
            json!({
                "type": "image",
                "protocol": "oci",
                "server": "https://registry.fedoraproject.org",
                "alias": "fedora:45",
                "mode": "pull",
            })
        );
        assert_eq!(
            image_source("ghcr.io/owner/img:tag"),
            json!({
                "type": "image",
                "protocol": "oci",
                "server": "https://ghcr.io",
                "alias": "owner/img:tag",
                "mode": "pull",
            })
        );
        assert_eq!(
            image_source("docker.io/library/ubuntu:24.04"),
            json!({
                "type": "image",
                "protocol": "oci",
                "server": "https://docker.io",
                "alias": "library/ubuntu:24.04",
                "mode": "pull",
            })
        );
        assert_eq!(
            image_source("localhost/my-dev:1"),
            json!({
                "type": "image",
                "protocol": "oci",
                "server": "https://localhost",
                "alias": "my-dev:1",
                "mode": "pull",
            })
        );
        // 4. images:<alias> (simplestreams)
        assert_eq!(
            image_source("images:fedora/45/cloud"),
            json!({
                "type": "image",
                "alias": "fedora/45/cloud",
                "server": IMAGES_SERVER,
                "protocol": "simplestreams",
                "mode": "pull",
            })
        );
        // 5. 64-hex fingerprint
        let fp = "a".repeat(64);
        assert_eq!(
            image_source(&fp),
            json!({"type": "image", "fingerprint": fp})
        );
        // 6. Local alias
        assert_eq!(
            image_source("my-local-image"),
            json!({"type": "image", "alias": "my-local-image"})
        );
        assert_eq!(
            image_source("team/local-alias"),
            json!({"type": "image", "alias": "team/local-alias"})
        );
    }

    #[test]
    fn create_body_defaults_and_overrides() {
        let s = IncusSettings::default();
        // Default: Fedora Cloud VM (simplestreams) with CPU, RAM, 30GiB disk, and Incus default Secure Boot.
        let b = create_body(&spec(None, None), &s);
        assert_eq!(b["type"], "virtual-machine");
        assert_eq!(b["start"], true);
        assert_eq!(b["source"]["protocol"], "simplestreams");
        assert_eq!(b["source"]["alias"], "fedora/45/cloud");
        assert_eq!(b["config"]["limits.cpu"], "4");
        assert_eq!(b["config"]["limits.memory"], "4GiB");
        assert!(b["config"].get("security.secureboot").is_none());
        assert_eq!(b["devices"]["root"]["size"], "30GiB");
        assert!(b["devices"]["root"].get("pool").is_none());
        assert!(
            !b.to_string().contains("tok_ABC123-xyz"),
            "no token in config"
        );

        // Explicit container uses default container image; no devices unless disk/pool set.
        let b = create_body(&spec(None, Some(false)), &s);
        assert_eq!(b["type"], "container");
        assert_eq!(b["source"]["protocol"], "simplestreams");
        assert_eq!(b["source"]["alias"], "fedora/45/cloud");
        assert!(b["config"].get("security.secureboot").is_none());
        assert!(b.get("devices").is_none());

        // Per-provision overrides + extra_config + cloud_init + storage_pool + secure_boot.
        let mut s_cfg = IncusSettings {
            storage_pool: Some("backend-pool".into()),
            cloud_init: Some("#cloud-config\npackages: [git]\n".into()),
            secure_boot: Some(false),
            extra_config: BTreeMap::from([
                ("security.nesting".into(), "false".into()),
                ("limits.cpu.allowance".into(), "50%".into()),
                ("user.turnout.node_id".into(), "evil".into()),
            ]),
            ..s.clone()
        };
        let mut sp = spec(Some("vm:copy:tmpl/base"), Some(false));
        sp.cpus = Some(8);
        sp.incus = IncusOverrides {
            memory: Some("16GiB".into()),
            disk_size: Some("80GiB".into()),
            storage_pool: Some("zfs-fast".into()),
            profile: Some("dev".into()),
            project: Some("work".into()),
            cloud_init: Some("#cloud-config\npackages: [ripgrep]\n".into()),
            secure_boot: Some(true),
            extra_config: BTreeMap::from([
                ("security.nesting".into(), "true".into()),
                ("user.turnout.node_id".into(), "also-evil".into()),
            ]),
            default_vm_image: Some("images:ubuntu/24.04/cloud".into()),
            default_container_image: None,
        };
        let b = create_body(&sp, &s_cfg);
        assert_eq!(b["type"], "virtual-machine");
        assert_eq!(
            b["source"],
            json!({"type": "copy", "source": "tmpl/base", "instance_only": true})
        );
        assert_eq!(b["profiles"], json!(["dev"]));
        assert_eq!(b["config"]["limits.cpu"], "8");
        assert_eq!(b["config"]["limits.memory"], "16GiB");
        assert_eq!(b["config"]["security.secureboot"], "true");
        assert_eq!(b["config"]["security.nesting"], "true");
        assert_eq!(b["config"]["limits.cpu.allowance"], "50%");
        assert_eq!(
            b["config"]["cloud-init.user-data"],
            "#cloud-config\npackages: [ripgrep]\n"
        );
        assert_eq!(b["config"]["user.turnout.node_id"], sp.child.to_string());
        assert_eq!(b["devices"]["root"]["size"], "80GiB");
        assert_eq!(b["devices"]["root"]["pool"], "zfs-fast");

        // Hub global default_vm_image applies when backend vm_image is unset.
        s_cfg.vm_image = None;
        let mut sp2 = spec(None, Some(true));
        sp2.incus.default_vm_image = Some("images:debian/13/cloud".into());
        let b2 = create_body(&sp2, &s_cfg);
        assert_eq!(b2["source"]["alias"], "debian/13/cloud");
        assert_eq!(b2["config"]["security.secureboot"], "false");
        assert_eq!(
            b2["config"]["cloud-init.user-data"],
            "#cloud-config\npackages: [git]\n"
        );
    }

    #[test]
    fn parses_probe_output_and_instance_project() {
        assert_eq!(
            parse_probe_output("ARCH=x86_64\nBAKED=/opt/turnout/turnoutd\nSYSTEMD=1\n"),
            (
                Some("x86_64".into()),
                Some("/opt/turnout/turnoutd".into()),
                true
            )
        );
        assert_eq!(
            parse_probe_output("ARCH=aarch64\nBAKED=\nSYSTEMD=0\n"),
            (Some("aarch64".into()), None, false)
        );
        assert_eq!(parse_probe_output(""), (None, None, false));
        assert_eq!(split_instance("tc-box-12345678"), ("tc-box-12345678", None));
        assert_eq!(
            split_instance("tc-box-12345678@work"),
            ("tc-box-12345678", Some("work"))
        );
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
}
