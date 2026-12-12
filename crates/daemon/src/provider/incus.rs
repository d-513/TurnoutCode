//! Incus via local Unix socket `/var/lib/incus/unix.socket` (`incus-client`), ZFS snapshot clones, join token via `user.*` config / cloud-init.
//! OWNER: W1.
//!
//! * Socket discovery reuses `incus_client::unix_socket::resolve_socket_path` (honours
//!   `INCUS_SOCKET`, `INCUS_DIR`, `/run/incus`, `/var/lib/incus`, `incus-user` sockets).
//! * Requests go over a tiny HTTP/1.1-over-UDS client ([`uds`]) so request construction is
//!   plain JSON and unit-testable against a fake socket.
//! * `template` syntax (`ProvisionSpec::template`, default [`DEFAULT_IMAGE`]):
//!   - `copy:<instance>[/<snapshot>]` — CoW copy of an instance/snapshot (ZFS clone on
//!     ZFS pools), the fast path for pre-baked templates;
//!   - `images:<alias>` — image from `https://images.linuxcontainers.org` (simplestreams);
//!   - `<alias-or-fingerprint>` — local image.
//!   - Prefix `vm:` (e.g. `vm:images:debian/12/cloud`) creates a `virtual-machine` instead
//!     of a container.
//! * Guest bootstrap: `cloud-init.user-data` writes `/etc/turnout/turnoutd.env` + a systemd
//!   unit (see [`bootstrap`]); the same values are mirrored into `user.turnout.*` config for
//!   images without cloud-init. The template must ship `turnoutd` at
//!   [`bootstrap::GUEST_TURNOUTD`].

use super::{ComputeProvider, ProvisionSpec};
use anyhow::{Context, anyhow, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;
use turnout_protocol::model::{NodeStatus, ProviderCapability, ProviderKind};

pub const DEFAULT_IMAGE: &str = "images:debian/12/cloud";
const IMAGES_SERVER: &str = "https://images.linuxcontainers.org";
const OP_TIMEOUT_SECS: u64 = 600;

#[derive(Clone, Debug)]
pub struct IncusProvider {
    socket: PathBuf,
    project: Option<String>,
    /// Extra Incus profiles to apply (default: `["default"]`).
    profiles: Vec<String>,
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
        }
    }

    /// Probe the local Incus socket; `None` if absent or not answering.
    pub async fn detect() -> Option<Self> {
        let (socket, project) = incus_client::unix_socket::resolve_socket_path(None);
        if !socket.exists() {
            return None;
        }
        let p = Self::new(socket, project);
        match tokio::time::timeout(Duration::from_secs(3), p.call("GET", "/1.0", None)).await {
            Ok(Ok(_)) => Some(p),
            Ok(Err(e)) => {
                tracing::debug!(error = %e, "incus socket present but not usable");
                None
            }
            Err(_) => None,
        }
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

    async fn provision(&self, spec: &ProvisionSpec) -> anyhow::Result<String> {
        let body = create_body(spec, &self.profiles)?;
        let name = body["name"].as_str().unwrap_or_default().to_owned();
        self.call("POST", "/1.0/instances", Some(&body)).await?;
        tracing::info!(instance = %name, child = %spec.child_node_id, "incus instance provisioned");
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
    let env = bootstrap::GuestEnv::from_spec(spec)?;
    let config = json!({
        "user.turnout.node_id": spec.child_node_id.to_string(),
        "user.turnout.hub_endpoint_id": spec.hub_endpoint_id,
        "user.turnout.join_token": spec.join_token,
        "cloud-init.user-data": env.cloud_init_user_data(),
        "security.nesting": "false",
    });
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
    use anyhow::bail;

    /// Where provider templates must install the daemon.
    pub const GUEST_TURNOUTD: &str = "/usr/local/bin/turnoutd";
    pub const GUEST_ENV_FILE: &str = "/etc/turnout/turnoutd.env";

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
             EnvironmentFile={GUEST_ENV_FILE}\n\
             ExecStart={GUEST_TURNOUTD} --no-provider\n\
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

/// Minimal HTTP/1.1 client over a Unix domain socket (`Connection: close`; handles
/// `Content-Length`, chunked, and read-to-EOF bodies). Used for Incus and the Firecracker API.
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
        let mut raw = Vec::new();
        s.read_to_end(&mut raw).await?;
        parse_response(&raw)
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
        assert_eq!(b["source"]["alias"], "debian/12/cloud");
        assert_eq!(b["source"]["protocol"], "simplestreams");
        assert_eq!(b["config"]["user.turnout.join_token"], "tok_ABC123-xyz");
        let ud = b["config"]["cloud-init.user-data"].as_str().unwrap();
        assert!(ud.starts_with("#cloud-config\n"));
        assert!(ud.contains("TURNOUT_JOIN_TOKEN=tok_ABC123-xyz"));
        assert!(ud.contains("ExecStart=/usr/local/bin/turnoutd --no-provider"));

        let b = create_body(&spec(Some("vm:copy:tmpl/base")), &[]).unwrap();
        assert_eq!(b["type"], "virtual-machine");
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
        assert!(create_body(&s, &[]).is_err());
    }

    #[test]
    fn cloud_init_is_valid_yaml_shape() {
        let env = bootstrap::GuestEnv::from_spec(&spec(None)).unwrap();
        let ud = env.cloud_init_user_data();
        // Every content line is indented under its `content: |` block.
        assert!(ud.contains("    content: |\n      TURNOUT_HOME=/var/lib/turnout\n"));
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

    #[cfg(unix)]
    #[tokio::test]
    async fn provision_waits_for_operation() {
        let (_d, sock, h) = fake_incus(vec![
            (
                202,
                json!({"type":"async","status_code":100,"operation":"/1.0/operations/op1"}),
            ),
            (
                200,
                json!({"type":"sync","metadata":{"status":"Success","err":""}}),
            ),
        ])
        .await;
        let p = IncusProvider::new(&sock, Some("user-1000".into()));
        let s = spec(Some("images:alpine/3.20"));
        let name = p.provision(&s).await.unwrap();
        assert!(name.starts_with("tc-feat-auth-vm-"));
        let reqs = h.await.unwrap();
        assert!(reqs[0].starts_with("POST /1.0/instances?project=user-1000 HTTP/1.1"));
        assert!(reqs[0].contains("\"alias\":\"alpine/3.20\""));
        assert!(
            reqs[1]
                .starts_with("GET /1.0/operations/op1/wait?timeout=600&project=user-1000 HTTP/1.1")
        );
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
