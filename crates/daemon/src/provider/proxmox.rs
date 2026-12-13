//! Proxmox via LAN REST API (`PVEAPIToken`, reqwest) or `pvesh`; linked-clone cloud-init templates.
//! OWNER: W1.
//!
//! Configuration (env, read by [`ProxmoxConfig::from_lookup`]):
//!
//! | Var | Meaning |
//! |---|---|
//! | `TURNOUT_PROXMOX_URL` | API base, e.g. `https://pve.lan:8006` (unset ⇒ `pvesh` if on a PVE host) |
//! | `TURNOUT_PROXMOX_TOKEN_ID` / `TURNOUT_PROXMOX_TOKEN_SECRET` | API token `user@realm!name` + UUID |
//! | `TURNOUT_PROXMOX_NODE` | PVE node name (default: local hostname) |
//! | `TURNOUT_PROXMOX_TEMPLATE` | default cloud-init template VMID (overridden by `ProvisionSpec::template`) |
//! | `TURNOUT_PROXMOX_SNIPPETS` | `<storage>:<local dir>` for cloud-init snippets (default `local:/var/lib/vz/snippets`) |
//! | `TURNOUT_PROXMOX_FULL_CLONE` | `1` for full clones (default: linked clone) |
//! | `TURNOUT_PROXMOX_INSECURE_TLS` | `1` to accept the self-signed PVE certificate |
//!
//! Provision flow: `GET /cluster/nextid` → `POST …/qemu/{tmpl}/clone` (linked) → wait task →
//! write cloud-init user snippet (join token) → `PUT …/config cicustom=…` → `POST …/status/start`.
//! The snippet directory must be reachable from this host (provider runs on the PVE host,
//! or the snippets storage is shared).

use super::incus::{bootstrap, urlencode};
use super::{ComputeProvider, ProvisionSpec, Unavailable};
use anyhow::{Context, anyhow, bail};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use turnout_protocol::model::{NodeStatus, ProviderCapability, ProviderKind};

pub type Params = Vec<(String, String)>;

fn p(k: &str, v: impl ToString) -> (String, String) {
    (k.to_owned(), v.to_string())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProxmoxConfig {
    pub api_url: Option<String>,
    pub token_id: Option<String>,
    pub token_secret: Option<String>,
    pub node: String,
    pub default_template: Option<u32>,
    pub snippets_storage: String,
    pub snippets_dir: PathBuf,
    pub full_clone: bool,
    pub insecure_tls: bool,
}

impl ProxmoxConfig {
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>, hostname: &str) -> Self {
        let get = |k: &str| get(k).filter(|v| !v.trim().is_empty());
        let truthy = |k: &str| get(k).is_some_and(|v| matches!(v.as_str(), "1" | "true" | "yes"));
        let (storage, dir) = get("TURNOUT_PROXMOX_SNIPPETS")
            .and_then(|s| s.split_once(':').map(|(a, b)| (a.to_owned(), b.to_owned())))
            .unwrap_or_else(|| ("local".into(), "/var/lib/vz/snippets".into()));
        Self {
            api_url: get("TURNOUT_PROXMOX_URL").map(|u| u.trim_end_matches('/').to_owned()),
            token_id: get("TURNOUT_PROXMOX_TOKEN_ID"),
            token_secret: get("TURNOUT_PROXMOX_TOKEN_SECRET"),
            node: get("TURNOUT_PROXMOX_NODE").unwrap_or_else(|| hostname.to_owned()),
            default_template: get("TURNOUT_PROXMOX_TEMPLATE").and_then(|t| t.parse().ok()),
            snippets_storage: storage,
            snippets_dir: PathBuf::from(dir),
            full_clone: truthy("TURNOUT_PROXMOX_FULL_CLONE"),
            insecure_tls: truthy("TURNOUT_PROXMOX_INSECURE_TLS"),
        }
    }

    /// `Authorization` header value for API tokens.
    pub fn auth_header(&self) -> Option<String> {
        Some(format!(
            "PVEAPIToken={}={}",
            self.token_id.as_ref()?,
            self.token_secret.as_ref()?
        ))
    }
}

/// Transport to the PVE API: returns the `data` member of the response.
#[async_trait::async_trait]
pub trait PveApi: Send + Sync + 'static {
    async fn call(&self, method: &str, path: &str, params: &Params) -> anyhow::Result<Value>;
    fn describe(&self) -> String;
}

/// HTTPS REST API with `PVEAPIToken` auth.
pub struct RestApi {
    base: String,
    auth: String,
    http: reqwest::Client,
}

impl RestApi {
    pub fn new(cfg: &ProxmoxConfig) -> anyhow::Result<Self> {
        let base = cfg
            .api_url
            .clone()
            .ok_or_else(|| anyhow!("TURNOUT_PROXMOX_URL unset"))?;
        let auth = cfg
            .auth_header()
            .ok_or_else(|| anyhow!("TURNOUT_PROXMOX_TOKEN_ID / _SECRET unset"))?;
        let http = reqwest::Client::builder()
            .danger_accept_invalid_certs(cfg.insecure_tls)
            .timeout(Duration::from_secs(60))
            .build()?;
        Ok(Self { base, auth, http })
    }
}

#[async_trait::async_trait]
impl PveApi for RestApi {
    async fn call(&self, method: &str, path: &str, params: &Params) -> anyhow::Result<Value> {
        let url = format!("{}/api2/json{path}", self.base);
        let m = reqwest::Method::from_bytes(method.as_bytes())?;
        let mut req = self
            .http
            .request(m, &url)
            .header("Authorization", &self.auth);
        req = match method {
            "GET" | "DELETE" => req.query(params),
            _ => req.form(params),
        };
        let resp = req
            .send()
            .await
            .with_context(|| format!("proxmox {method} {path}"))?;
        let status = resp.status();
        let body: Value = resp.json().await.unwrap_or(Value::Null);
        if !status.is_success() {
            bail!(
                "proxmox {method} {path}: HTTP {status}: {}",
                body.get("errors")
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| body.to_string())
            );
        }
        Ok(body.get("data").cloned().unwrap_or(Value::Null))
    }

    fn describe(&self) -> String {
        self.base.clone()
    }
}

/// Local `pvesh` CLI (provider running as root on the PVE host).
pub struct PveshApi;

/// `pvesh <get|create|set|delete> <path> --k v … --output-format json`.
pub fn pvesh_args(method: &str, path: &str, params: &Params) -> anyhow::Result<Vec<String>> {
    let verb = match method {
        "GET" => "get",
        "POST" => "create",
        "PUT" => "set",
        "DELETE" => "delete",
        m => bail!("unsupported method {m}"),
    };
    let mut args = vec![verb.to_owned(), path.to_owned()];
    for (k, v) in params {
        args.push(format!("--{k}"));
        args.push(v.clone());
    }
    args.extend(["--output-format".into(), "json".into()]);
    Ok(args)
}

#[async_trait::async_trait]
impl PveApi for PveshApi {
    async fn call(&self, method: &str, path: &str, params: &Params) -> anyhow::Result<Value> {
        let args = pvesh_args(method, path, params)?;
        let out = tokio::process::Command::new("pvesh")
            .args(&args)
            .kill_on_drop(true)
            .output()
            .await
            .context("running pvesh")?;
        if !out.status.success() {
            bail!(
                "pvesh {method} {path}: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        let s = String::from_utf8_lossy(&out.stdout);
        let s = s.trim();
        if s.is_empty() {
            return Ok(Value::Null);
        }
        // pvesh prints bare strings (UPIDs, nextid) unquoted for some endpoints.
        Ok(serde_json::from_str(s).unwrap_or_else(|_| Value::String(s.to_owned())))
    }

    fn describe(&self) -> String {
        "pvesh".into()
    }
}

pub struct ProxmoxProvider {
    cfg: ProxmoxConfig,
    api: Arc<dyn PveApi>,
    poll: Duration,
}

/// Result of [`ProxmoxProvider::exec`] (QEMU guest agent).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecOutput {
    pub exit_code: i64,
    pub stdout: String,
    pub stderr: String,
}

impl ProxmoxProvider {
    pub fn new(cfg: ProxmoxConfig, api: Arc<dyn PveApi>) -> Self {
        Self {
            cfg,
            api,
            poll: Duration::from_secs(1),
        }
    }

    /// REST if `TURNOUT_PROXMOX_URL` + token are set and `/version` answers; otherwise
    /// `pvesh` when running on a PVE host (`/etc/pve` + `pvesh` on `$PATH`).
    pub async fn detect() -> Result<Self, Unavailable> {
        let host = hostname().await;
        let cfg = ProxmoxConfig::from_lookup(|k| std::env::var(k).ok(), &host);
        if cfg.api_url.is_some() {
            let api = match RestApi::new(&cfg) {
                Ok(a) => a,
                Err(e) => {
                    return Err(Unavailable::broken(
                        format!("Proxmox is configured but not usable: {e:#}"),
                        "Check the TURNOUT_PROXMOX_* settings.",
                    ));
                }
            };
            return match tokio::time::timeout(
                Duration::from_secs(5),
                api.call("GET", "/version", &vec![]),
            )
            .await
            {
                Ok(Ok(_)) => Ok(Self::new(cfg, Arc::new(api))),
                Ok(Err(e)) => Err(Unavailable::broken(
                    format!("The Proxmox API refused the request: {e:#}"),
                    "Check TURNOUT_PROXMOX_URL and the API token.",
                )),
                Err(_) => Err(Unavailable::broken(
                    "The Proxmox API did not answer within 5s",
                    "Check TURNOUT_PROXMOX_URL.",
                )),
            };
        }
        if std::path::Path::new("/etc/pve").is_dir() && super::firecracker::which("pvesh").is_some()
        {
            return Ok(Self::new(cfg, Arc::new(PveshApi)));
        }
        Err(Unavailable::absent(
            "No Proxmox server is configured for this node",
            "Set TURNOUT_PROXMOX_URL, _TOKEN_ID and _TOKEN_SECRET, or run the node on the \
             Proxmox host itself.",
        ))
    }

    fn vm_path(&self, vmid: &str) -> anyhow::Result<String> {
        if vmid.is_empty() || !vmid.bytes().all(|b| b.is_ascii_digit()) {
            bail!("invalid proxmox vmid {vmid:?}");
        }
        Ok(format!("/nodes/{}/qemu/{vmid}", urlencode(&self.cfg.node)))
    }

    fn snippet_name(vmid: &str) -> String {
        format!("turnout-{vmid}.yaml")
    }

    /// Wait for a task UPID to finish; error unless `exitstatus == "OK"`.
    async fn wait_task(&self, upid: &Value) -> anyhow::Result<()> {
        let Some(upid) = upid.as_str().filter(|u| u.starts_with("UPID:")) else {
            return Ok(()); // synchronous endpoint
        };
        let path = format!(
            "/nodes/{}/tasks/{}/status",
            urlencode(&self.cfg.node),
            urlencode(upid)
        );
        let deadline = tokio::time::Instant::now() + Duration::from_secs(600);
        loop {
            let st = self.api.call("GET", &path, &vec![]).await?;
            if st["status"] == "stopped" {
                let exit = st["exitstatus"].as_str().unwrap_or("");
                if exit == "OK" {
                    return Ok(());
                }
                bail!("proxmox task {upid} failed: {exit}");
            }
            if tokio::time::Instant::now() > deadline {
                bail!("proxmox task {upid} timed out");
            }
            tokio::time::sleep(self.poll).await;
        }
    }

    /// Run a command via the QEMU guest agent (`agent=1` + qemu-guest-agent in template).
    pub async fn exec(&self, instance: &str, argv: &[&str]) -> anyhow::Result<ExecOutput> {
        let base = self.vm_path(instance)?;
        let params: Params = argv.iter().map(|a| p("command", a)).collect();
        let r = self
            .api
            .call("POST", &format!("{base}/agent/exec"), &params)
            .await?;
        let pid = r["pid"]
            .as_i64()
            .ok_or_else(|| anyhow!("guest agent returned no pid: {r}"))?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(600);
        loop {
            let st = self
                .api
                .call(
                    "GET",
                    &format!("{base}/agent/exec-status"),
                    &vec![p("pid", pid)],
                )
                .await?;
            if st["exited"].as_i64() == Some(1) || st["exited"] == true {
                return Ok(ExecOutput {
                    exit_code: st["exitcode"].as_i64().unwrap_or(-1),
                    stdout: st["out-data"].as_str().unwrap_or("").to_owned(),
                    stderr: st["err-data"].as_str().unwrap_or("").to_owned(),
                });
            }
            if tokio::time::Instant::now() > deadline {
                bail!("guest exec timed out");
            }
            tokio::time::sleep(self.poll).await;
        }
    }
}

pub(crate) fn clone_params(spec: &ProvisionSpec, newid: &str, full: bool) -> Params {
    vec![
        p("newid", newid),
        p(
            "name",
            bootstrap::instance_name(&spec.name, &spec.child_node_id.to_string()),
        ),
        p("full", if full { 1 } else { 0 }),
        p(
            "description",
            format!("turnout child node {}", spec.child_node_id),
        ),
    ]
}

pub(crate) fn config_params(storage: &str, snippet: &str) -> Params {
    vec![
        p("cicustom", format!("user={storage}:snippets/{snippet}")),
        p("ipconfig0", "ip=dhcp"),
        p("agent", "enabled=1"),
        p("tags", "turnout"),
    ]
}

pub(crate) fn map_status(current: &Value) -> NodeStatus {
    if current["lock"].is_string() {
        return match current["lock"].as_str() {
            Some("destroyed") => NodeStatus::Destroying,
            _ => NodeStatus::Provisioning,
        };
    }
    match current["status"].as_str() {
        Some("running") => NodeStatus::Online,
        _ => NodeStatus::Offline,
    }
}

#[async_trait::async_trait]
impl ComputeProvider for ProxmoxProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Proxmox
    }

    fn capability(&self) -> ProviderCapability {
        ProviderCapability {
            kind: ProviderKind::Proxmox,
            detail: Some(format!("{} (node {})", self.api.describe(), self.cfg.node)),
        }
    }

    async fn provision(&self, spec: &ProvisionSpec) -> anyhow::Result<String> {
        let template: u32 = match spec.template.as_deref() {
            Some(t) => t
                .parse()
                .with_context(|| format!("proxmox template must be a VMID, got {t:?}"))?,
            None => self
                .cfg
                .default_template
                .ok_or_else(|| anyhow!("no template VMID (set TURNOUT_PROXMOX_TEMPLATE)"))?,
        };
        let env = bootstrap::GuestEnv::from_spec(spec)?;
        let nextid = self.api.call("GET", "/cluster/nextid", &vec![]).await?;
        let vmid = match &nextid {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            v => bail!("unexpected /cluster/nextid response {v}"),
        };
        let tmpl_path = self.vm_path(&template.to_string())?;
        let upid = self
            .api
            .call(
                "POST",
                &format!("{tmpl_path}/clone"),
                &clone_params(spec, &vmid, self.cfg.full_clone),
            )
            .await?;
        self.wait_task(&upid).await?;

        let base = self.vm_path(&vmid)?;
        let snippet = Self::snippet_name(&vmid);
        let snippet_path = self.cfg.snippets_dir.join(&snippet);
        let configured = async {
            tokio::fs::write(&snippet_path, env.cloud_init_user_data())
                .await
                .with_context(|| {
                    format!(
                        "writing cloud-init snippet {} (is the snippets storage local?)",
                        snippet_path.display()
                    )
                })?;
            self.api
                .call(
                    "PUT",
                    &format!("{base}/config"),
                    &config_params(&self.cfg.snippets_storage, &snippet),
                )
                .await?;
            let upid = self
                .api
                .call("POST", &format!("{base}/status/start"), &vec![])
                .await?;
            self.wait_task(&upid).await
        }
        .await;
        if let Err(e) = configured {
            // Roll back the half-provisioned clone.
            let _ = self.destroy(&vmid).await;
            return Err(e);
        }
        tracing::info!(vmid = %vmid, child = %spec.child_node_id, "proxmox VM provisioned");
        Ok(vmid)
    }

    async fn start(&self, instance: &str) -> anyhow::Result<()> {
        let base = self.vm_path(instance)?;
        let upid = self
            .api
            .call("POST", &format!("{base}/status/start"), &vec![])
            .await?;
        self.wait_task(&upid).await
    }

    async fn stop(&self, instance: &str) -> anyhow::Result<()> {
        let base = self.vm_path(instance)?;
        let upid = self
            .api
            .call(
                "POST",
                &format!("{base}/status/shutdown"),
                &vec![p("timeout", 60), p("forceStop", 1)],
            )
            .await?;
        self.wait_task(&upid).await
    }

    async fn destroy(&self, instance: &str) -> anyhow::Result<()> {
        let base = self.vm_path(instance)?;
        if let Ok(upid) = self
            .api
            .call("POST", &format!("{base}/status/stop"), &vec![])
            .await
        {
            let _ = self.wait_task(&upid).await;
        }
        let upid = self
            .api
            .call(
                "DELETE",
                &base,
                &vec![p("purge", 1), p("destroy-unreferenced-disks", 1)],
            )
            .await?;
        self.wait_task(&upid).await?;
        let _ =
            tokio::fs::remove_file(self.cfg.snippets_dir.join(Self::snippet_name(instance))).await;
        Ok(())
    }

    async fn status(&self, instance: &str) -> anyhow::Result<NodeStatus> {
        let base = self.vm_path(instance)?;
        let cur = self
            .api
            .call("GET", &format!("{base}/status/current"), &vec![])
            .await?;
        Ok(map_status(&cur))
    }
}

async fn hostname() -> String {
    if let Ok(h) = std::env::var("HOSTNAME")
        && !h.is_empty()
    {
        return h;
    }
    match tokio::process::Command::new("hostname")
        .arg("-s")
        .output()
        .await
    {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().to_owned(),
        _ => "localhost".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, VecDeque};
    use std::sync::Mutex;
    use turnout_protocol::ids::NodeId;

    /// Records calls; answers from a queue (FIFO).
    #[derive(Default)]
    struct FakeApi {
        calls: Mutex<Vec<(String, String, Params)>>,
        answers: Mutex<VecDeque<anyhow::Result<Value>>>,
    }

    #[async_trait::async_trait]
    impl PveApi for FakeApi {
        async fn call(&self, method: &str, path: &str, params: &Params) -> anyhow::Result<Value> {
            self.calls
                .lock()
                .unwrap()
                .push((method.into(), path.into(), params.clone()));
            self.answers
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(Ok(Value::Null))
        }
        fn describe(&self) -> String {
            "fake".into()
        }
    }

    fn spec() -> ProvisionSpec {
        ProvisionSpec {
            child_node_id: NodeId::new(),
            name: "vm one".into(),
            template: Some("9000".into()),
            join_token: "jt_123".into(),
            hub_endpoint_id: "hubid".into(),
        }
    }

    fn cfg(dir: &std::path::Path) -> ProxmoxConfig {
        let env: HashMap<&str, String> = [
            ("TURNOUT_PROXMOX_URL", "https://pve:8006/".into()),
            ("TURNOUT_PROXMOX_TOKEN_ID", "root@pam!turnout".into()),
            ("TURNOUT_PROXMOX_TOKEN_SECRET", "uuid-secret".into()),
            (
                "TURNOUT_PROXMOX_SNIPPETS",
                format!("snip:{}", dir.display()),
            ),
        ]
        .into();
        ProxmoxConfig::from_lookup(|k| env.get(k).cloned(), "pve1")
    }

    #[test]
    fn config_from_env() {
        let c = cfg(std::path::Path::new("/s"));
        assert_eq!(c.api_url.as_deref(), Some("https://pve:8006"));
        assert_eq!(c.node, "pve1");
        assert_eq!(c.snippets_storage, "snip");
        assert_eq!(c.snippets_dir, PathBuf::from("/s"));
        assert!(!c.full_clone);
        assert_eq!(
            c.auth_header().unwrap(),
            "PVEAPIToken=root@pam!turnout=uuid-secret"
        );
        let empty = ProxmoxConfig::from_lookup(|_| None, "h");
        assert!(empty.api_url.is_none() && empty.auth_header().is_none());
        assert_eq!(empty.snippets_dir, PathBuf::from("/var/lib/vz/snippets"));
    }

    #[test]
    fn pvesh_command_construction() {
        let a = pvesh_args(
            "POST",
            "/nodes/pve1/qemu/9000/clone",
            &vec![p("newid", 101), p("full", 0)],
        )
        .unwrap();
        assert_eq!(
            a,
            [
                "create",
                "/nodes/pve1/qemu/9000/clone",
                "--newid",
                "101",
                "--full",
                "0",
                "--output-format",
                "json"
            ]
        );
        assert_eq!(pvesh_args("DELETE", "/x", &vec![]).unwrap()[0], "delete");
        assert!(pvesh_args("PATCH", "/x", &vec![]).is_err());
    }

    #[test]
    fn status_mapping() {
        use serde_json::json;
        assert_eq!(map_status(&json!({"status":"running"})), NodeStatus::Online);
        assert_eq!(
            map_status(&json!({"status":"stopped"})),
            NodeStatus::Offline
        );
        assert_eq!(
            map_status(&json!({"status":"stopped","lock":"clone"})),
            NodeStatus::Provisioning
        );
    }

    #[tokio::test]
    async fn provision_flow() {
        use serde_json::json;
        let dir = tempfile::tempdir().unwrap();
        let api = Arc::new(FakeApi::default());
        api.answers.lock().unwrap().extend([
            Ok(json!("101")),                                  // nextid
            Ok(json!("UPID:pve1:clone")),                      // clone
            Ok(json!({"status":"running"})),                   // task poll
            Ok(json!({"status":"stopped","exitstatus":"OK"})), // task done
            Ok(Value::Null),                                   // config
            Ok(json!("UPID:pve1:start")),                      // start
            Ok(json!({"status":"stopped","exitstatus":"OK"})), // task done
        ]);
        let mut prov = ProxmoxProvider::new(cfg(dir.path()), api.clone());
        prov.poll = Duration::from_millis(1);
        let s = spec();
        let vmid = prov.provision(&s).await.unwrap();
        assert_eq!(vmid, "101");

        let calls = api.calls.lock().unwrap().clone();
        let paths: Vec<_> = calls.iter().map(|c| format!("{} {}", c.0, c.1)).collect();
        assert_eq!(
            paths,
            [
                "GET /cluster/nextid",
                "POST /nodes/pve1/qemu/9000/clone",
                "GET /nodes/pve1/tasks/UPID%3Apve1%3Aclone/status",
                "GET /nodes/pve1/tasks/UPID%3Apve1%3Aclone/status",
                "PUT /nodes/pve1/qemu/101/config",
                "POST /nodes/pve1/qemu/101/status/start",
                "GET /nodes/pve1/tasks/UPID%3Apve1%3Astart/status",
            ]
        );
        assert!(calls[1].2.contains(&p("newid", "101")));
        assert!(calls[1].2.contains(&p("full", 0)));
        assert!(
            calls[4]
                .2
                .contains(&p("cicustom", "user=snip:snippets/turnout-101.yaml"))
        );
        let snippet = std::fs::read_to_string(dir.path().join("turnout-101.yaml")).unwrap();
        assert!(snippet.contains("TURNOUT_JOIN_TOKEN=jt_123"));
    }

    #[tokio::test]
    async fn failed_clone_task_errors_and_bad_vmid_rejected() {
        use serde_json::json;
        let dir = tempfile::tempdir().unwrap();
        let api = Arc::new(FakeApi::default());
        api.answers.lock().unwrap().extend([
            Ok(json!(102)),
            Ok(json!("UPID:x")),
            Ok(json!({"status":"stopped","exitstatus":"clone failed: no space"})),
        ]);
        let prov = ProxmoxProvider::new(cfg(dir.path()), api);
        let err = prov.provision(&spec()).await.unwrap_err();
        assert!(err.to_string().contains("no space"), "{err}");
        assert!(prov.status("../../etc").await.is_err());
        let mut no_tmpl = spec();
        no_tmpl.template = None;
        assert!(prov.provision(&no_tmpl).await.is_err());
    }

    #[tokio::test]
    async fn guest_agent_exec() {
        use serde_json::json;
        let dir = tempfile::tempdir().unwrap();
        let api = Arc::new(FakeApi::default());
        api.answers.lock().unwrap().extend([
            Ok(json!({"pid": 7})),
            Ok(json!({"exited": 1, "exitcode": 0, "out-data": "hi\n"})),
        ]);
        let prov = ProxmoxProvider::new(cfg(dir.path()), api.clone());
        let out = prov.exec("101", &["echo", "hi"]).await.unwrap();
        assert_eq!(out.stdout, "hi\n");
        assert_eq!(out.exit_code, 0);
        let calls = api.calls.lock().unwrap();
        assert_eq!(calls[0].2, vec![p("command", "echo"), p("command", "hi")]);
        assert_eq!(calls[1].2, vec![p("pid", 7)]);
    }
}
