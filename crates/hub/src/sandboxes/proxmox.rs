//! Proxmox VE over its REST API (`PVEAPIToken`), directly or through a computer.
//!
//! Provision: `GET /cluster/nextid` → `POST …/qemu/{template}/clone` → wait for the task →
//! `PUT …/config` (DHCP, guest agent) → start → wait for the QEMU guest agent → write the env
//! file, the unit and the bootstrap script with `agent/file-write` → run the script with
//! `agent/exec`. The template needs cloud-init (for the network) and `qemu-guest-agent`. The
//! API can't upload cloud-init snippets, which is why the guest agent does the setup.

use super::{
    CreateSpec, Problem, SandboxBackend,
    incus::urlencode,
    route::{self, Endpoint, Http, Tls},
};
use crate::state::AppState;
use anyhow::{Context, anyhow, bail};
use serde_json::Value;
use std::{collections::BTreeMap, time::Duration};
use turnout_protocol::{
    model::NodeStatus,
    sandboxes::{
        BackendRoute, GUEST_ENV_FILE, GUEST_SCRIPT, GUEST_UNIT, GuestStart, ProxmoxSettings,
        SandboxBackendKind, SandboxCapabilities, bootstrap_script, instance_name, secrets,
        systemd_unit,
    },
};

pub type Params = Vec<(String, String)>;

fn p(k: &str, v: impl ToString) -> (String, String) {
    (k.to_owned(), v.to_string())
}

pub struct Proxmox {
    state: AppState,
    route: BackendRoute,
    settings: ProxmoxSettings,
    secrets: BTreeMap<String, String>,
    poll: Duration,
}

struct Api {
    http: Http,
    auth: String,
    node: String,
    poll: Duration,
}

impl Proxmox {
    pub fn new(
        state: AppState,
        route: BackendRoute,
        settings: ProxmoxSettings,
        secrets: BTreeMap<String, String>,
    ) -> Self {
        Self {
            state,
            route,
            settings,
            secrets,
            poll: Duration::from_secs(1),
        }
    }

    async fn connect(&self) -> Result<Api, Problem> {
        let s = &self.settings;
        let missing: Vec<&str> = [
            ("url", s.url.trim().is_empty()),
            ("token_id", s.token_id.trim().is_empty()),
            ("node", s.node.trim().is_empty()),
            (
                secrets::PROXMOX_TOKEN_SECRET,
                !self.secrets.contains_key(secrets::PROXMOX_TOKEN_SECRET),
            ),
        ]
        .into_iter()
        .filter_map(|(k, missing)| missing.then_some(k))
        .collect();
        if !missing.is_empty() {
            return Err(Problem::misconfigured(format!(
                "missing {}",
                missing.join(", ")
            )));
        }
        let tls = Tls {
            insecure: s.insecure_tls,
            ..Default::default()
        };
        let http =
            route::connect(&self.state, &self.route, Endpoint::Url(s.url.trim()), &tls).await?;
        Ok(Api {
            http,
            auth: format!(
                "PVEAPIToken={}={}",
                s.token_id.trim(),
                self.secrets[secrets::PROXMOX_TOKEN_SECRET].trim()
            ),
            node: s.node.trim().to_owned(),
            poll: self.poll,
        })
    }

    async fn api(&self) -> anyhow::Result<Api> {
        self.connect().await.map_err(|p| anyhow!(p.reason))
    }
}

impl Api {
    /// One call; returns the `data` member.
    async fn call(&self, method: &str, path: &str, params: &Params) -> anyhow::Result<Value> {
        let url = self.http.url(&format!("/api2/json{path}"));
        let m = reqwest::Method::from_bytes(method.as_bytes())?;
        let mut req = self
            .http
            .client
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

    fn vm_path(&self, vmid: &str) -> anyhow::Result<String> {
        if vmid.is_empty() || !vmid.bytes().all(|b| b.is_ascii_digit()) {
            bail!("invalid proxmox vmid {vmid:?}");
        }
        Ok(format!("/nodes/{}/qemu/{vmid}", urlencode(&self.node)))
    }

    /// Wait for a task UPID to finish; error unless `exitstatus == "OK"`.
    async fn wait_task(&self, upid: &Value) -> anyhow::Result<()> {
        let Some(upid) = upid.as_str().filter(|u| u.starts_with("UPID:")) else {
            return Ok(()); // synchronous endpoint
        };
        let path = format!(
            "/nodes/{}/tasks/{}/status",
            urlencode(&self.node),
            urlencode(upid)
        );
        let deadline = tokio::time::Instant::now() + Duration::from_secs(600);
        loop {
            let st = self.call("GET", &path, &vec![]).await?;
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

    /// Run a command through the QEMU guest agent and wait for it.
    async fn exec(&self, vmid: &str, argv: &[&str]) -> anyhow::Result<(i64, String)> {
        let base = self.vm_path(vmid)?;
        let params: Params = argv.iter().map(|a| p("command", a)).collect();
        let r = self
            .call("POST", &format!("{base}/agent/exec"), &params)
            .await?;
        let pid = r["pid"]
            .as_i64()
            .ok_or_else(|| anyhow!("guest agent returned no pid: {r}"))?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(900);
        loop {
            let st = self
                .call(
                    "GET",
                    &format!("{base}/agent/exec-status"),
                    &vec![p("pid", pid)],
                )
                .await?;
            if st["exited"].as_i64() == Some(1) || st["exited"] == true {
                let out = format!(
                    "{}\n{}",
                    st["out-data"].as_str().unwrap_or("").trim(),
                    st["err-data"].as_str().unwrap_or("").trim()
                );
                return Ok((st["exitcode"].as_i64().unwrap_or(-1), out));
            }
            if tokio::time::Instant::now() > deadline {
                bail!("guest exec timed out");
            }
            tokio::time::sleep(self.poll).await;
        }
    }

    async fn setup_guest(&self, vmid: &str, spec: &CreateSpec) -> anyhow::Result<()> {
        let base = self.vm_path(vmid)?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
        while self
            .call("POST", &format!("{base}/agent/ping"), &vec![])
            .await
            .is_err()
        {
            if tokio::time::Instant::now() > deadline {
                bail!(
                    "the guest agent didn't answer within 5 minutes (is qemu-guest-agent in the template?)"
                );
            }
            tokio::time::sleep(self.poll.max(Duration::from_millis(10))).await;
        }
        let (code, out) = self.exec(vmid, &["mkdir", "-p", "/etc/turnout"]).await?;
        if code != 0 {
            bail!("creating guest directories failed ({code}): {out}");
        }
        let env = spec.guest.env_file().map_err(|e| anyhow!(e))?;
        for (path, text) in [
            (GUEST_ENV_FILE, env),
            (GUEST_UNIT, systemd_unit()),
            (
                GUEST_SCRIPT,
                bootstrap_script(&spec.guest, GuestStart::Systemd),
            ),
        ] {
            self.call(
                "POST",
                &format!("{base}/agent/file-write"),
                &vec![p("file", path), p("content", text)],
            )
            .await
            .with_context(|| format!("writing {path}"))?;
        }
        let (code, out) = self.exec(vmid, &["sh", GUEST_SCRIPT]).await?;
        if code != 0 {
            let tail: Vec<&str> = out.trim().lines().rev().take(8).collect();
            let tail: Vec<&str> = tail.into_iter().rev().collect();
            bail!("setting up the guest failed ({code}): {}", tail.join("\n"));
        }
        Ok(())
    }

    async fn destroy(&self, vmid: &str) -> anyhow::Result<()> {
        let base = self.vm_path(vmid)?;
        if let Ok(upid) = self
            .call("POST", &format!("{base}/status/stop"), &vec![])
            .await
        {
            let _ = self.wait_task(&upid).await;
        }
        let upid = self
            .call(
                "DELETE",
                &base,
                &vec![p("purge", 1), p("destroy-unreferenced-disks", 1)],
            )
            .await?;
        self.wait_task(&upid).await
    }
}

pub(crate) fn clone_params(spec: &CreateSpec, newid: &str, full: bool) -> Params {
    vec![
        p("newid", newid),
        p("name", instance_name(&spec.name, spec.child)),
        p("full", if full { 1 } else { 0 }),
        p("description", format!("turnout sandbox {}", spec.child)),
    ]
}

pub(crate) fn config_params() -> Params {
    vec![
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
impl SandboxBackend for Proxmox {
    fn kind(&self) -> SandboxBackendKind {
        SandboxBackendKind::Proxmox
    }

    async fn probe(&self) -> Result<SandboxCapabilities, Problem> {
        let api = self.connect().await?;
        api.call("GET", "/version", &vec![])
            .await
            .map_err(|e| Problem::unreachable(format!("{e:#}")))?;
        if self.settings.template.trim().is_empty() {
            return Err(Problem::misconfigured("no template VMID"));
        }
        Ok(SandboxCapabilities {
            containers: false,
            vms: true,
        })
    }

    async fn create(&self, spec: &CreateSpec) -> anyhow::Result<String> {
        spec.guest.env_vars().map_err(|e| anyhow!(e))?;
        let api = self.api().await?;
        let template = spec
            .template
            .clone()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| self.settings.template.clone());
        let template = template.trim();
        if template.is_empty() || !template.bytes().all(|b| b.is_ascii_digit()) {
            bail!("the Proxmox template must be a VMID, got {template:?}");
        }
        let nextid = api.call("GET", "/cluster/nextid", &vec![]).await?;
        let vmid = match &nextid {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            v => bail!("unexpected /cluster/nextid response {v}"),
        };
        let upid = api
            .call(
                "POST",
                &format!("{}/clone", api.vm_path(template)?),
                &clone_params(spec, &vmid, self.settings.full_clone),
            )
            .await?;
        api.wait_task(&upid).await?;
        let base = api.vm_path(&vmid)?;
        let configured = async {
            api.call("PUT", &format!("{base}/config"), &config_params())
                .await?;
            let upid = api
                .call("POST", &format!("{base}/status/start"), &vec![])
                .await?;
            api.wait_task(&upid).await?;
            api.setup_guest(&vmid, spec).await
        }
        .await;
        if let Err(e) = configured {
            // Roll back the half-provisioned clone.
            let _ = api.destroy(&vmid).await;
            return Err(e.context(format!("setting up VM {vmid}")));
        }
        tracing::info!(vmid = %vmid, child = %spec.child, "proxmox VM ready");
        Ok(vmid)
    }

    async fn destroy(&self, instance: &str) -> anyhow::Result<()> {
        self.api().await?.destroy(instance).await
    }

    async fn status(&self, instance: &str) -> anyhow::Result<NodeStatus> {
        let api = self.api().await?;
        let cur = api
            .call(
                "GET",
                &format!("{}/status/current", api.vm_path(instance)?),
                &vec![],
            )
            .await?;
        Ok(map_status(&cur))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn status_mapping() {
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

    #[test]
    fn params() {
        let c = config_params();
        assert!(c.contains(&p("agent", "enabled=1")));
        assert!(!c.iter().any(|(k, _)| k == "cicustom"));
    }
}
