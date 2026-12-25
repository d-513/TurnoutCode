//! Connected Docker / Podman backend over the Engine HTTP API: local Unix socket
//! (`podman.sock` or `/var/run/docker.sock`), `http(s)://host:2375`, or either through a
//! computer (`via_node`).
//!
//! Uses the shared Fedora bootc base image (`localhost/turnout-sandbox:latest` by default) and
//! the same guest bootstrap (`turnout_protocol::sandboxes::bootstrap_script`) as built-in OCI
//! containers. Every container carries `dev.turnout.sandbox=1`; status, start, stop and destroy
//! refuse containers without that label.

use super::{
    CreateSpec, Problem, SandboxBackend,
    incus::urlencode,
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
        BackendRoute, DEFAULT_SANDBOX_OCI_IMAGE, ForwardTarget, GUEST_ENV_FILE, GUEST_PATH,
        GuestBootstrap, GuestStart, OciSettings, SandboxBackendKind, SandboxCapabilities,
        bootstrap_script, instance_name, parse_target, sanitize_label, secrets,
    },
};

pub const LABEL_SANDBOX: &str = "dev.turnout.sandbox";
pub const LABEL_NODE: &str = "dev.turnout.node";
const DONE_MARKER: &str = "/var/lib/turnout/.bootstrapped";
const DEFAULT_CPUS: u32 = 2;
const DEFAULT_MEM_MIB: u32 = 4096;
const PIDS_LIMIT: i64 = 4096;
const PULL_TIMEOUT: Duration = Duration::from_secs(10 * 60);

pub struct Docker {
    state: AppState,
    route: BackendRoute,
    settings: OciSettings,
    secrets: BTreeMap<String, String>,
}

struct Conn {
    http: Http,
    local_socket: bool,
}

impl Docker {
    pub fn new(
        state: AppState,
        route: BackendRoute,
        settings: OciSettings,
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
                    "TLS client authentication needs both client_cert and client_key",
                ));
            }
        }
        let routed_url = match (&url, &self.route) {
            (None, BackendRoute::ViaNode { target, .. }) => match parse_target(target) {
                Some(ForwardTarget::Tcp(hostport)) => {
                    let scheme = if tls.identity.is_some()
                        || tls
                            .server_cert
                            .as_deref()
                            .is_some_and(|c| !c.trim().is_empty())
                        || hostport.ends_with(":2376")
                    {
                        "https"
                    } else {
                        "http"
                    };
                    Some(format!("{scheme}://{hostport}"))
                }
                _ => None,
            },
            _ => None,
        };
        let url = url.or(routed_url.as_deref());
        let (endpoint, local_socket) = match (url, &self.route) {
            (Some(u), _) => (Endpoint::Url(u), false),
            (None, BackendRoute::ViaNode { .. }) => (Endpoint::Socket(PathBuf::new()), false),
            (None, BackendRoute::Direct) => {
                let socket = match self.settings.socket.as_deref() {
                    Some(s) if !s.trim().is_empty() => PathBuf::from(s.trim()),
                    _ => resolve_socket(),
                };
                if !socket.exists() {
                    return Err(Problem::misconfigured(format!(
                        "no Podman or Docker socket at {} on the Hub: start the Podman/Docker \
                         API socket, set a URL, or route through a computer that has it",
                        socket.display()
                    )));
                }
                (Endpoint::Socket(socket), true)
            }
        };
        if let Some(net) = self
            .settings
            .network
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            && (net == "host" || net == "none" || net.contains(':'))
        {
            return Err(Problem::misconfigured(format!(
                "network `{net}` is not allowed: sandboxes need their own network"
            )));
        }
        let http = route::connect(&self.state, &self.route, endpoint, &tls).await?;
        Ok(Conn { http, local_socket })
    }

    async fn conn(&self) -> anyhow::Result<Conn> {
        self.connect().await.map_err(|p| anyhow!(p.reason))
    }
}

impl Conn {
    async fn raw(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        timeout: Option<Duration>,
    ) -> anyhow::Result<(u16, Vec<u8>)> {
        let m = reqwest::Method::from_bytes(method.as_bytes())?;
        let mut req = self.http.client.request(m, self.http.url(path));
        if let Some(b) = body {
            req = req.json(b);
        }
        if let Some(t) = timeout {
            req = req.timeout(t);
        }
        let resp = req
            .send()
            .await
            .with_context(|| format!("docker/podman {method} {path}"))?;
        let status = resp.status().as_u16();
        Ok((status, resp.bytes().await?.to_vec()))
    }

    async fn call(&self, method: &str, path: &str, body: Option<&Value>) -> anyhow::Result<Value> {
        let (status, bytes) = self.raw(method, path, body, None).await?;
        if status >= 400 {
            let msg = serde_json::from_slice::<Value>(&bytes)
                .ok()
                .and_then(|v| v["message"].as_str().map(str::to_owned))
                .unwrap_or_else(|| String::from_utf8_lossy(&bytes).trim().to_owned());
            bail!("docker/podman {method} {path}: HTTP {status}: {msg}");
        }
        if bytes.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&bytes)
            .with_context(|| format!("docker/podman {method} {path}: non-JSON response"))
    }

    async fn inspect(&self, instance: &str) -> anyhow::Result<Option<Value>> {
        let path = format!("/containers/{}/json", urlencode(instance));
        let (status, bytes) = self.raw("GET", &path, None, None).await?;
        if status == 404 {
            return Ok(None);
        }
        if status >= 400 {
            bail!(
                "inspect {instance}: HTTP {status}: {}",
                String::from_utf8_lossy(&bytes).trim()
            );
        }
        let v: Value = serde_json::from_slice(&bytes).context("parsing container inspect")?;
        let ours = v
            .pointer("/Config/Labels")
            .and_then(|l| l.get(LABEL_SANDBOX))
            .and_then(Value::as_str)
            == Some("1");
        if !ours {
            bail!("container {instance} wasn't made by Turnout; leaving it alone");
        }
        Ok(Some(v))
    }

    async fn ensure_image(&self, image: &str) -> anyhow::Result<()> {
        let path = format!("/images/{}/json", urlencode(image));
        let (status, _) = self.raw("GET", &path, None, None).await?;
        if status == 200 {
            return Ok(());
        }
        let pull = format!("/images/create?fromImage={}", urlencode(image));
        let (status, bytes) = self.raw("POST", &pull, None, Some(PULL_TIMEOUT)).await?;
        if status >= 400 {
            let msg = String::from_utf8_lossy(&bytes);
            bail!(
                "image `{image}` not found locally and could not be pulled (HTTP {status}: {}). \
                 Build the shared Fedora bootc base with `make sandbox-image` or pick another image.",
                msg.trim()
            );
        }
        Ok(())
    }

    async fn is_podman(&self) -> bool {
        if let Ok(ver) = self.call("GET", "/version", None).await
            && version_is_podman(&ver)
        {
            return true;
        }
        let Ok(info) = self.call("GET", "/info", None).await else {
            return false;
        };
        info_is_podman(&info)
    }
}

#[async_trait::async_trait]
impl SandboxBackend for Docker {
    fn kind(&self) -> SandboxBackendKind {
        SandboxBackendKind::Oci
    }

    async fn probe(&self) -> Result<SandboxCapabilities, Problem> {
        let c = self.connect().await?;
        let (status, bytes) = c
            .raw("GET", "/_ping", None, None)
            .await
            .map_err(|e| Problem::unreachable(format!("{e:#}")))?;
        if status >= 400 {
            return Err(Problem::unreachable(format!(
                "HTTP {status}: {}",
                String::from_utf8_lossy(&bytes).trim()
            )));
        }
        Ok(SandboxCapabilities {
            containers: true,
            vms: false,
        })
    }

    async fn create(&self, spec: &CreateSpec) -> anyhow::Result<String> {
        if spec.vm == Some(true) {
            bail!("containers only: Docker / Podman can't make virtual machines");
        }
        spec.guest.env_vars().map_err(|e| anyhow!(e))?;
        let c = self.conn().await?;
        let image = spec
            .template
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.settings
                    .image
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or(DEFAULT_SANDBOX_OCI_IMAGE);
        c.ensure_image(image).await?;
        let name = instance_name(&spec.name, spec.child);
        let podman = c.is_podman().await;
        let mut guest = spec.guest.clone();
        if c.local_socket {
            guest.hub_url = rewrite_loopback_hub_url(&guest.hub_url, podman);
        }
        let script = container_script(&guest)?;
        let body = create_body(spec, &self.settings, image, &script, podman);
        c.call(
            "POST",
            &format!("/containers/create?name={}", urlencode(&name)),
            Some(&body),
        )
        .await?;
        if let Err(e) = c
            .call(
                "POST",
                &format!("/containers/{}/start", urlencode(&name)),
                None,
            )
            .await
        {
            let _ = c
                .raw(
                    "DELETE",
                    &format!("/containers/{}?force=true&v=true", urlencode(&name)),
                    None,
                    None,
                )
                .await;
            return Err(e.context(format!("starting container {name}")));
        }
        tracing::info!(instance = %name, child = %spec.child, %image, "connected OCI container started");
        Ok(name)
    }

    async fn start(&self, instance: &str) -> anyhow::Result<()> {
        let c = self.conn().await?;
        if c.inspect(instance).await?.is_none() {
            bail!("container {instance} not found");
        }
        let (status, bytes) = c
            .raw(
                "POST",
                &format!("/containers/{}/start", urlencode(instance)),
                None,
                None,
            )
            .await?;
        if status >= 400 && status != 304 {
            bail!(
                "start {instance}: HTTP {status}: {}",
                String::from_utf8_lossy(&bytes).trim()
            );
        }
        Ok(())
    }

    async fn stop(&self, instance: &str) -> anyhow::Result<()> {
        let c = self.conn().await?;
        if c.inspect(instance).await?.is_none() {
            return Ok(());
        }
        let (status, bytes) = c
            .raw(
                "POST",
                &format!("/containers/{}/stop?t=10", urlencode(instance)),
                None,
                None,
            )
            .await?;
        if status >= 400 && status != 304 && status != 404 {
            bail!(
                "stop {instance}: HTTP {status}: {}",
                String::from_utf8_lossy(&bytes).trim()
            );
        }
        Ok(())
    }

    async fn destroy(&self, instance: &str) -> anyhow::Result<()> {
        let c = self.conn().await?;
        if c.inspect(instance).await?.is_none() {
            return Ok(());
        }
        let (status, bytes) = c
            .raw(
                "DELETE",
                &format!("/containers/{}?force=true&v=true", urlencode(instance)),
                None,
                None,
            )
            .await?;
        if status >= 400 && status != 404 {
            bail!(
                "delete {instance}: HTTP {status}: {}",
                String::from_utf8_lossy(&bytes).trim()
            );
        }
        Ok(())
    }

    async fn status(&self, instance: &str) -> anyhow::Result<NodeStatus> {
        let c = self.conn().await?;
        let Some(v) = c.inspect(instance).await? else {
            bail!("container {instance} not found");
        };
        Ok(map_status(
            v.pointer("/State/Status")
                .and_then(Value::as_str)
                .unwrap_or(""),
        ))
    }
}

/// Container entrypoint script: writes the env file, runs `bootstrap_script` once, then execs `turnoutd`.
pub fn container_script(guest: &GuestBootstrap) -> anyhow::Result<String> {
    let env = guest.env_file().map_err(|e| anyhow!(e))?;
    let setup = bootstrap_script(guest, GuestStart::Caller);
    Ok(format!(
        r#"set -e
export PATH="{GUEST_PATH}:$PATH"
mkdir -p /etc/turnout /run/turnout /var/lib/turnout
chmod 700 /run/turnout /etc/turnout
cat > {GUEST_ENV_FILE} <<'TURNOUT_ENV_END'
{env}TURNOUT_ENV_END
chmod 600 {GUEST_ENV_FILE}
if [ ! -e {DONE_MARKER} ]; then
  if ! ( {setup} ); then
    echo "turnout: setting up the sandbox failed; trying again in 30 s" >&2
    sleep 30
    exit 1
  fi
  touch {DONE_MARKER}
fi
set -a; . {GUEST_ENV_FILE}; set +a
export HOME=/root IS_SANDBOX=1 RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/usr/local/cargo
exec /usr/local/bin/turnoutd --host-sandboxes off
"#
    ))
}

pub(crate) fn create_body(
    spec: &CreateSpec,
    s: &OciSettings,
    image: &str,
    script: &str,
    podman: bool,
) -> Value {
    let hostname = {
        let h = sanitize_label(&spec.name);
        if h.is_empty() { "sandbox".into() } else { h }
    };
    let cpus = spec.cpus.or(s.cpus).unwrap_or(DEFAULT_CPUS).max(1) as i64;
    let mem_mib = spec
        .mem_mib
        .or(s.mem_mib)
        .unwrap_or(DEFAULT_MEM_MIB)
        .max(256) as i64;
    let mut host_config = json!({
        "NanoCpus": cpus * 1_000_000_000,
        "Memory": mem_mib * 1024 * 1024,
        "PidsLimit": PIDS_LIMIT,
        "SecurityOpt": ["no-new-privileges"],
        "CapDrop": ["NET_RAW", "MKNOD"],
        "Init": true,
        "RestartPolicy": { "Name": "unless-stopped" },
    });
    if !podman {
        host_config["ExtraHosts"] = json!(["host.docker.internal:host-gateway"]);
    }
    if let Some(net) = spec
        .network
        .as_deref()
        .or(s.network.as_deref())
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        host_config["NetworkMode"] = json!(net);
    }
    json!({
        "Hostname": hostname,
        "Image": image,
        "Entrypoint": ["/bin/sh"],
        "Cmd": ["-c", script],
        "Labels": {
            LABEL_SANDBOX: "1",
            LABEL_NODE: spec.child.to_string(),
        },
        "HostConfig": host_config,
    })
}

pub(crate) fn map_status(state: &str) -> NodeStatus {
    match state.to_ascii_lowercase().as_str() {
        "running" => NodeStatus::Online,
        "created" | "configured" | "initialized" | "restarting" => NodeStatus::Provisioning,
        "removing" => NodeStatus::Destroying,
        _ => NodeStatus::Offline,
    }
}

fn version_is_podman(ver: &Value) -> bool {
    ver.pointer("/Components")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter().any(|c| {
                c.get("Name")
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.to_ascii_lowercase().contains("podman"))
            })
        })
        || ver
            .pointer("/Platform/Name")
            .and_then(Value::as_str)
            .is_some_and(|s| s.to_ascii_lowercase().contains("podman"))
}

fn info_is_podman(info: &Value) -> bool {
    info.pointer("/host/security/rootless").is_some()
        || info
            .pointer("/ServerVersion")
            .and_then(Value::as_str)
            .is_some_and(|s| s.to_ascii_lowercase().contains("podman"))
        || info
            .pointer("/Name")
            .and_then(Value::as_str)
            .is_some_and(|s| s.to_ascii_lowercase().contains("podman"))
}

/// When talking to a local socket on the Hub host, rewrite loopback Hub URLs to the container
/// runtime's host alias so the container reaches the Hub instead of itself.
pub(crate) fn rewrite_loopback_hub_url(url: &str, podman: bool) -> String {
    let Ok(mut u) = reqwest::Url::parse(url) else {
        return url.to_owned();
    };
    let is_loopback = match u.host_str() {
        Some(h) if h.eq_ignore_ascii_case("localhost") => true,
        Some(h) => h
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified()),
        None => false,
    };
    if !is_loopback {
        return url.to_owned();
    }
    let alias = if podman {
        "host.containers.internal"
    } else {
        "host.docker.internal"
    };
    if u.set_host(Some(alias)).is_err() {
        return url.to_owned();
    }
    u.as_str().trim_end_matches('/').to_owned()
}

fn resolve_socket() -> PathBuf {
    if let Ok(rt) = std::env::var("XDG_RUNTIME_DIR") {
        let p = PathBuf::from(rt).join("podman/podman.sock");
        if p.exists() {
            return p;
        }
    }
    for p in ["/run/podman/podman.sock", "/var/run/docker.sock"] {
        if Path::new(p).exists() {
            return PathBuf::from(p);
        }
    }
    PathBuf::from("/var/run/docker.sock")
}

#[cfg(test)]
mod tests {
    use super::*;
    use turnout_protocol::ids::NodeId;

    fn spec() -> CreateSpec {
        CreateSpec {
            child: NodeId::new(),
            name: "my-project".into(),
            template: None,
            vm: Some(false),
            guest: GuestBootstrap {
                hub_url: "http://127.0.0.1:7878".into(),
                hub_endpoint_id: "f00d".into(),
                join_token: "tj_tok".into(),
                name: "my-project".into(),
                git_name: "Turnout".into(),
                git_email: "t@x".into(),
            },
            cpus: None,
            mem_mib: None,
            network: None,
        }
    }

    #[test]
    fn create_body_applies_limits_and_labels() {
        let s = OciSettings {
            cpus: Some(4),
            mem_mib: Some(8192),
            network: Some("turnout-net".into()),
            ..Default::default()
        };
        let b = create_body(&spec(), &s, DEFAULT_SANDBOX_OCI_IMAGE, "echo hi", false);
        assert_eq!(b["Image"], DEFAULT_SANDBOX_OCI_IMAGE);
        assert_eq!(b["Labels"][LABEL_SANDBOX], "1");
        assert_eq!(b["HostConfig"]["NanoCpus"], 4_000_000_000i64);
        assert_eq!(b["HostConfig"]["Memory"], 8192i64 * 1024 * 1024);
        assert_eq!(b["HostConfig"]["NetworkMode"], "turnout-net");
        assert_eq!(b["HostConfig"]["Init"], true);
        assert_eq!(
            b["HostConfig"]["ExtraHosts"],
            json!(["host.docker.internal:host-gateway"])
        );
        let bp = create_body(&spec(), &s, DEFAULT_SANDBOX_OCI_IMAGE, "echo hi", true);
        assert!(bp["HostConfig"].get("ExtraHosts").is_none());
    }

    #[test]
    fn detects_podman_from_version_components() {
        assert!(version_is_podman(&json!({
            "Components": [{"Name": "Podman Engine", "Version": "5.8.11"}]
        })));
        assert!(!version_is_podman(&json!({
            "Components": [{"Name": "Engine", "Version": "27.0.0"}]
        })));
    }

    #[test]
    fn rewrites_loopback_urls_for_local_containers() {
        assert_eq!(
            rewrite_loopback_hub_url("http://127.0.0.1:7878", true),
            "http://host.containers.internal:7878"
        );
        assert_eq!(
            rewrite_loopback_hub_url("http://localhost:7878", false),
            "http://host.docker.internal:7878"
        );
        assert_eq!(
            rewrite_loopback_hub_url("http://10.0.0.5:7878", true),
            "http://10.0.0.5:7878"
        );
    }

    #[test]
    fn maps_container_status() {
        assert_eq!(map_status("running"), NodeStatus::Online);
        assert_eq!(map_status("created"), NodeStatus::Provisioning);
        assert_eq!(map_status("removing"), NodeStatus::Destroying);
        assert_eq!(map_status("exited"), NodeStatus::Offline);
    }
}
