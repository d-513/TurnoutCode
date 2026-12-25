//! Incus over its REST API: the local Unix socket, `https://host:8443` with a client
//! certificate, or either through a computer (`via_node`).
//!
//! * Without `url` and `socket` on a `direct` route the socket is found like the `incus` CLI
//!   does: `/run/incus` or `/var/lib/incus`, and the `incus-user` socket (project
//!   `user-<uid>`) when only that one is writable.
//! * Opinionated default: Fedora bootc VMs (`turnout-sandbox`, built with `make sandbox-vm-image`)
//!   when the server has the `qemu` driver and `default_vm` is true; containers use
//!   `turnout-sandbox-container` (`make sandbox-container-image`), or any `images:<alias>`,
//!   `copy:<instance>[/<snapshot>]`, local alias or 64-hex fingerprint.
//! * Guest setup: once the instance answers, the env file, the unit and the bootstrap script
//!   (`turnout_protocol::sandboxes::bootstrap_script`) are pushed into it and the script runs.

use super::{
    CreateSpec, Problem, SandboxBackend,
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
        GUEST_ENV_FILE, GUEST_SCRIPT, GUEST_UNIT, GuestStart, IncusSettings, SandboxBackendKind,
        SandboxCapabilities, bootstrap_script, instance_name, parse_target, secrets, systemd_unit,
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

    async fn connect(&self) -> Result<Conn, Problem> {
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
        let mut project = self.settings.project.clone().filter(|p| !p.is_empty());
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

    async fn conn(&self) -> anyhow::Result<Conn> {
        self.connect().await.map_err(|p| anyhow!(p.reason))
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

    async fn setup_guest(&self, instance: &str, spec: &CreateSpec) -> anyhow::Result<()> {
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
            "mkdir -p /etc/turnout",
        )
        .await?;
        let env = spec.guest.env_file().map_err(|e| anyhow!(e))?;
        let script = bootstrap_script(&spec.guest, GuestStart::Systemd);
        let unit = systemd_unit();
        for (path, mode, text) in [
            (GUEST_ENV_FILE, "0600", env.as_str()),
            (GUEST_UNIT, "0644", unit.as_str()),
            (GUEST_SCRIPT, "0700", script.as_str()),
        ] {
            self.push(instance, path, mode, text.as_bytes()).await?;
        }
        self.sh(
            instance,
            "setting up the guest",
            &format!("sh {GUEST_SCRIPT}"),
        )
        .await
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
        let c = self.connect().await?;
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
        let c = self.conn().await?;
        let body = create_body(spec, &self.settings);
        let name = body["name"].as_str().unwrap_or_default().to_owned();
        if let Err(e) = c.call("POST", "/1.0/instances", Some(&body)).await {
            let msg = format!("{e:#}");
            if msg.to_ascii_lowercase().contains("not found")
                && body["source"]["alias"]
                    .as_str()
                    .is_some_and(|a| a == DEFAULT_VM_IMAGE || a == DEFAULT_CONTAINER_IMAGE)
            {
                let cmd = if body["type"] == "virtual-machine" {
                    "make sandbox-vm-image"
                } else {
                    "make sandbox-container-image"
                };
                bail!(
                    "{msg}. Import the Fedora bootc image with `{cmd}` or set a different image \
                     in this backend's settings."
                );
            }
            return Err(e);
        }
        tracing::info!(instance = %name, child = %spec.child, "incus instance created");
        if let Err(e) = c.setup_guest(&name, spec).await {
            tracing::warn!(instance = %name, error = format!("{e:#}"), "guest setup failed");
            if let Err(e) = c.destroy(&name).await {
                tracing::warn!(instance = %name, error = %e, "removing failed guest");
            }
            return Err(e.context(format!("setting up {name}")));
        }
        tracing::info!(instance = %name, child = %spec.child, "incus guest ready");
        Ok(name)
    }

    async fn start(&self, instance: &str) -> anyhow::Result<()> {
        self.conn().await?.set_state(instance, "start", false).await
    }

    async fn stop(&self, instance: &str) -> anyhow::Result<()> {
        self.conn().await?.set_state(instance, "stop", false).await
    }

    async fn destroy(&self, instance: &str) -> anyhow::Result<()> {
        self.conn().await?.destroy(instance).await
    }

    async fn status(&self, instance: &str) -> anyhow::Result<NodeStatus> {
        let v = self
            .conn()
            .await?
            .call(
                "GET",
                &format!("/1.0/instances/{}/state", urlencode(instance)),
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

/// `POST /1.0/instances` body.
pub(crate) fn create_body(spec: &CreateSpec, s: &IncusSettings) -> Value {
    let name = instance_name(&spec.name, spec.child);
    let want_vm = spec.vm.unwrap_or(s.default_vm);
    let image = |v: &Option<String>| v.clone().filter(|i| !i.trim().is_empty());
    let default = if want_vm {
        image(&s.vm_image)
            .or_else(|| image(&s.image))
            .unwrap_or_else(|| DEFAULT_VM_IMAGE.to_owned())
    } else {
        image(&s.image).unwrap_or_else(|| DEFAULT_CONTAINER_IMAGE.to_owned())
    };
    let tmpl = spec
        .template
        .clone()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or(default);
    let (vm, tmpl) = match tmpl.strip_prefix("vm:") {
        Some(rest) => (true, rest.to_owned()),
        None => (want_vm, tmpl),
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
    let mut config = json!({ "user.turnout.node_id": spec.child.to_string() });
    if vm {
        let cpus = s.cpus.unwrap_or(DEFAULT_VM_CPUS).max(1);
        let memory = s
            .memory
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .unwrap_or(DEFAULT_VM_MEMORY);
        config["limits.cpu"] = json!(cpus.to_string());
        config["limits.memory"] = json!(memory);
        // Fedora bootc qcow2 images built with bootc-image-builder may not carry Incus's
        // OVMF Secure Boot keys; disable Secure Boot on VMs so they always boot cleanly.
        config["security.secureboot"] = json!("false");
    } else {
        if let Some(cpus) = s.cpus.filter(|&c| c > 0) {
            config["limits.cpu"] = json!(cpus.to_string());
        }
        if let Some(mem) = s.memory.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
            config["limits.memory"] = json!(mem);
        }
    }
    let profile = s
        .profile
        .clone()
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| "default".into());
    let mut body = json!({
        "name": name,
        "type": if vm { "virtual-machine" } else { "container" },
        "start": true,
        "source": source,
        "profiles": [profile],
        "config": config,
        "description": format!("turnout sandbox {}", spec.child),
    });
    if vm {
        let disk = s
            .disk_size
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .unwrap_or(DEFAULT_VM_DISK);
        body["devices"] = json!({
            "root": {
                "path": "/",
                "type": "disk",
                "size": disk,
            }
        });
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
            },
            cpus: None,
            mem_mib: None,
            network: None,
        }
    }

    #[test]
    fn create_body_defaults_to_fedora_bootc_vm_and_supports_containers() {
        let s = IncusSettings::default();
        // Default: Fedora bootc VM with CPU, RAM, and 30GiB root disk.
        let b = create_body(&spec(None, None), &s);
        assert_eq!(b["type"], "virtual-machine");
        assert_eq!(b["start"], true);
        assert_eq!(
            b["source"],
            json!({"type": "image", "alias": DEFAULT_VM_IMAGE})
        );
        assert_eq!(b["config"]["limits.cpu"], "4");
        assert_eq!(b["config"]["limits.memory"], "4GiB");
        assert_eq!(b["config"]["security.secureboot"], "false");
        assert_eq!(b["devices"]["root"]["size"], "30GiB");
        assert!(
            !b.to_string().contains("tok_ABC123-xyz"),
            "no token in config"
        );

        // Explicit container uses shared container alias.
        let b = create_body(&spec(None, Some(false)), &s);
        assert_eq!(b["type"], "container");
        assert_eq!(
            b["source"],
            json!({"type": "image", "alias": DEFAULT_CONTAINER_IMAGE})
        );
        assert!(b["config"].get("security.secureboot").is_none());
        assert!(b.get("devices").is_none());

        // Copy + vm prefix + simplestreams + fingerprint.
        let b = create_body(&spec(Some("vm:copy:tmpl/base"), Some(false)), &s);
        assert_eq!(b["type"], "virtual-machine");
        assert_eq!(
            b["source"],
            json!({"type":"copy","source":"tmpl/base","instance_only":true})
        );
        let vm = IncusSettings {
            vm_image: Some("images:fedora/42/cloud".into()),
            cpus: Some(6),
            memory: Some("8GiB".into()),
            disk_size: Some("50GiB".into()),
            ..s.clone()
        };
        let b = create_body(&spec(None, Some(true)), &vm);
        assert_eq!(b["source"]["alias"], "fedora/42/cloud");
        assert_eq!(b["source"]["protocol"], "simplestreams");
        assert_eq!(b["config"]["limits.cpu"], "6");
        assert_eq!(b["config"]["limits.memory"], "8GiB");
        assert_eq!(b["devices"]["root"]["size"], "50GiB");

        let fp = "a".repeat(64);
        let b = create_body(&spec(Some(&fp), Some(false)), &s);
        assert_eq!(b["source"]["fingerprint"], fp);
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
