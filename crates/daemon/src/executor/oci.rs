//! Built-in OCI containers and KVM microVMs: one long-lived container or microVM per sandbox,
//! run with Podman (preferred, rootless) or Docker on this computer.
//!
//! Configuration (env or `node.toml`, read by [`OciConfig::from_lookup`]):
//!
//! | Var | Meaning |
//! |---|---|
//! | `TURNOUT_OCI_RUNTIME` | `podman`, `docker`, a path to either, or `off` (default: `podman`, else `docker` on `$PATH`) |
//! | `TURNOUT_OCI_MICROVM_RUNTIME` | OCI microVM runtime (`krun`, `crun-krun`, `kata-runtime`, a path, or `off`/`none`/`0`/`false`; unset = auto-detect on Linux with `/dev/kvm`) |
//! | `TURNOUT_OCI_CPUS` / `TURNOUT_OCI_MEM_MIB` | limits per sandbox (default 2 / 4096) |
//! | `TURNOUT_OCI_NETWORK` | a network of the runtime to attach to (default: the runtime's own per-container network; `host` is refused) |
//!
//! What a sandbox gets: its own network namespace (it dials out to the Hub like any node), no
//! host mounts, no `--privileged`, `no-new-privileges`, CPU / memory / process limits, an init
//! process that reaps orphans, and `--restart unless-stopped`. Its command is
//! [`turnout_protocol::sandboxes::container_script`]: write the guest env file, run the shared
//! guest bootstrap once (skipping any download when `turnoutd` is baked into the image), then
//! `exec "$TURNOUTD_BIN"`. The join token is part of that command, so it shows in `inspect` to
//! whoever runs the runtime on this computer (the same user as `turnoutd`); it is single-use.
//!
//! Standard containers share this computer's kernel; rootless Podman keeps an escape inside an
//! unprivileged user. On Linux with `/dev/kvm` and `krun`/`crun-krun` or `kata-runtime`, setting
//! `vm = true` runs the same OCI image inside a KVM microVM with its own kernel.
//!
//! Turnout's containers carry the label [`LABEL_SANDBOX`]; status, stop and destroy refuse any
//! container without it, so a user's container with the same name is never touched.

use super::{Executor, ProvisionSpec, Unavailable, which};
use anyhow::{Context, anyhow, bail};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;
use turnout_protocol::{
    model::NodeStatus,
    sandboxes::{
        DEFAULT_SANDBOX_OCI_IMAGE, SandboxBackendKind, SandboxCapabilities, container_script,
        instance_name, sanitize_label,
    },
};

/// On every container Turnout makes.
pub const LABEL_SANDBOX: &str = "dev.turnout.sandbox";
/// The sandbox's node id.
pub const LABEL_NODE: &str = "dev.turnout.node";
const PIDS_LIMIT: u32 = 4096;
/// How long a CLI call may take (pulls are part of `run`, so that one has more).
const CALL_TIMEOUT: Duration = Duration::from_secs(60);
const RUN_TIMEOUT: Duration = Duration::from_secs(15 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flavor {
    Podman,
    Docker,
}

impl Flavor {
    fn name(self) -> &'static str {
        match self {
            Self::Podman => "Podman",
            Self::Docker => "Docker",
        }
    }

    /// The name a container reaches this computer by.
    fn host_alias(self) -> &'static str {
        match self {
            Self::Podman => "host.containers.internal",
            Self::Docker => "host.docker.internal",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OciConfig {
    pub runtime: PathBuf,
    pub microvm_runtime: Option<String>,
    pub cpus: u32,
    pub mem_mib: u32,
    pub network: Option<String>,
}

/// Resolve the microVM OCI runtime from `TURNOUT_OCI_MICROVM_RUNTIME`, or auto-detect on Linux
/// when `/dev/kvm` exists and the setting is unset/empty.
pub fn resolve_microvm_runtime(
    raw: Option<&str>,
    flavor: Flavor,
    has_kvm: bool,
    find_bin: impl Fn(&str) -> Option<PathBuf>,
) -> Option<String> {
    if let Some(val) = raw.map(str::trim).filter(|s| !s.is_empty()) {
        if matches!(
            val.to_ascii_lowercase().as_str(),
            "off" | "none" | "0" | "false"
        ) {
            return None;
        }
        return Some(val.to_owned());
    }
    if !has_kvm {
        return None;
    }
    match flavor {
        Flavor::Podman => {
            if find_bin("krun").is_some() {
                Some("krun".into())
            } else if find_bin("crun-krun").is_some() {
                Some("crun-krun".into())
            } else if find_bin("kata-runtime").is_some() {
                Some("kata-runtime".into())
            } else {
                None
            }
        }
        Flavor::Docker => {
            if find_bin("kata-runtime").is_some() {
                Some("kata-runtime".into())
            } else {
                None
            }
        }
    }
}

impl OciConfig {
    /// `Ok(None)` when switched off or no runtime is found; `Err` for a setting that is wrong.
    pub fn from_lookup(
        get: impl Fn(&str) -> Option<String>,
        find_bin: impl Fn(&str) -> Option<PathBuf>,
    ) -> Result<Option<Self>, String> {
        let get = |k: &str| {
            get(k)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let num = |k: &str, d: u32| -> Result<u32, String> {
            match get(k) {
                None => Ok(d),
                Some(v) => v
                    .parse()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or_else(|| format!("{k} must be a positive number, not `{v}`")),
            }
        };
        let runtime = match get("TURNOUT_OCI_RUNTIME").as_deref() {
            Some("off" | "none" | "0") => return Ok(None),
            Some(p) if p.contains('/') => Some(PathBuf::from(p)),
            Some(name @ ("podman" | "docker")) => find_bin(name),
            Some(other) => {
                return Err(format!(
                    "TURNOUT_OCI_RUNTIME must be podman, docker, a path or off, not `{other}`"
                ));
            }
            None => find_bin("podman").or_else(|| find_bin("docker")),
        };
        let Some(runtime) = runtime else {
            return Ok(None);
        };
        let network = get("TURNOUT_OCI_NETWORK");
        if let Some(n) = &network
            && (n == "host" || n.contains(':') || n == "none")
        {
            return Err(format!(
                "TURNOUT_OCI_NETWORK `{n}` is not allowed: sandboxes need their own network that \
                 reaches the Hub"
            ));
        }
        let flavor = flavor_of(&runtime.display().to_string());
        let has_kvm = cfg!(target_os = "linux") && Path::new("/dev/kvm").exists();
        let microvm_runtime = resolve_microvm_runtime(
            get("TURNOUT_OCI_MICROVM_RUNTIME").as_deref(),
            flavor,
            has_kvm,
            &find_bin,
        );
        if let Some(rt) = &microvm_runtime
            && (rt.starts_with('-')
                || rt
                    .bytes()
                    .any(|b| b.is_ascii_control() || b.is_ascii_whitespace()))
        {
            return Err(format!(
                "TURNOUT_OCI_MICROVM_RUNTIME `{rt}` is not a valid runtime name or path"
            ));
        }
        Ok(Some(Self {
            runtime,
            microvm_runtime,
            cpus: num("TURNOUT_OCI_CPUS", 2)?,
            mem_mib: num("TURNOUT_OCI_MEM_MIB", 4096)?,
            network,
        }))
    }
}

/// What `<runtime> version` says about itself.
pub fn flavor_of(version_output: &str) -> Flavor {
    if version_output.to_ascii_lowercase().contains("podman") {
        Flavor::Podman
    } else {
        Flavor::Docker
    }
}

/// Rootless or not, from `<runtime> info --format '{{json .}}'` (Podman: `host.security.rootless`;
/// Docker: `SecurityOptions` has `name=rootless`).
pub fn rootless_from_info(info: &Value) -> bool {
    info.pointer("/host/security/rootless")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| {
            info.get("SecurityOptions")
                .and_then(Value::as_array)
                .is_some_and(|o| o.iter().any(|s| s.as_str() == Some("name=rootless")))
        })
}

/// Determine the effective `--runtime` value for `spec`.
pub fn effective_runtime<'a>(
    cfg: &'a OciConfig,
    spec: &'a ProvisionSpec,
) -> anyhow::Result<Option<&'a str>> {
    let requested = spec
        .runtime
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(rt) = requested
        && (rt.starts_with('-')
            || rt
                .bytes()
                .any(|b| b.is_ascii_control() || b.is_ascii_whitespace()))
    {
        bail!("invalid OCI runtime {rt:?}");
    }
    if spec.vm {
        let rt = requested
            .or(cfg.microvm_runtime.as_deref())
            .ok_or_else(|| {
                anyhow!(
                    "OCI microVMs require a KVM runtime (`krun`, `crun-krun`, or `kata-runtime`): \
                     install one on a Linux host with /dev/kvm, or set \
                     `TURNOUT_OCI_MICROVM_RUNTIME` / `[sandbox].runtime` in `.turnout.toml`"
                )
            })?;
        Ok(Some(rt))
    } else {
        Ok(requested)
    }
}

/// The Hub URL as the container must use it: a Hub on this very computer (loopback or a local
/// interface IP) is reached through the runtime's host alias (`host.containers.internal` for
/// Podman, `host.docker.internal` for Docker).
pub fn guest_hub_url(url: &str, flavor: Flavor, hub_is_here: bool) -> String {
    if !hub_is_here {
        return url.to_owned();
    }
    let Ok(mut u) = reqwest::Url::parse(url) else {
        return url.to_owned();
    };
    if u.set_host(Some(flavor.host_alias())).is_err() {
        return url.to_owned();
    }
    u.as_str().trim_end_matches('/').to_owned()
}

/// Is the URL's host loopback or one of this computer's own addresses?
async fn hub_is_here(url: &str) -> bool {
    let Ok(u) = reqwest::Url::parse(url) else {
        return false;
    };
    let Some(host) = u.host_str() else {
        return false;
    };
    let host = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned();
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let port = u.port_or_known_default().unwrap_or(80);
    let Ok(addrs) = tokio::net::lookup_host((host.as_str(), port)).await else {
        return false;
    };
    // Loopback or any address this computer owns (binding only works on local addresses).
    addrs.into_iter().any(|a| {
        a.ip().is_loopback()
            || a.ip().is_unspecified()
            || std::net::UdpSocket::bind((a.ip(), 0)).is_ok()
    })
}

/// `run` arguments for a new sandbox container or microVM.
pub fn run_args(
    cfg: &OciConfig,
    flavor: Flavor,
    spec: &ProvisionSpec,
    instance: &str,
    script: &str,
) -> anyhow::Result<Vec<String>> {
    let oci_runtime = effective_runtime(cfg, spec)?;
    if let Some(rt) = oci_runtime
        && (rt.starts_with('-')
            || rt
                .bytes()
                .any(|b| b.is_ascii_control() || b.is_ascii_whitespace()))
    {
        anyhow::bail!("invalid OCI runtime `{rt}`");
    }
    let image = spec
        .template
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_SANDBOX_OCI_IMAGE)
        .to_owned();
    if image.starts_with('-')
        || image
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        anyhow::bail!("invalid OCI image reference `{image}`");
    }
    let cpus = spec.cpus.filter(|&c| c > 0).unwrap_or(cfg.cpus);
    let mem_mib = spec.mem_mib.filter(|&m| m > 0).unwrap_or(cfg.mem_mib);
    let network = spec
        .network
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "host" && *s != "none" && !s.contains(':'))
        .or(cfg.network.as_deref());
    let hostname = {
        let h = sanitize_label(&spec.name);
        if h.is_empty() { "sandbox".into() } else { h }
    };
    let mut a: Vec<String> = Vec::new();
    if flavor == Flavor::Podman
        && let Some(rt) = oci_runtime
    {
        // Podman accepts `--runtime` as a global flag before `run`.
        a.extend(["--runtime".into(), rt.to_owned()]);
    }
    a.extend(
        [
            "run",
            "--detach",
            "--name",
            instance,
            "--hostname",
            &hostname,
            "--label",
            &format!("{LABEL_SANDBOX}=1"),
            "--label",
            &format!("{LABEL_NODE}={}", spec.child_node_id),
            "--cpus",
            &cpus.to_string(),
            "--memory",
            &format!("{mem_mib}m"),
            "--pids-limit",
            &PIDS_LIMIT.to_string(),
            "--security-opt",
            "no-new-privileges",
            "--cap-drop",
            "NET_RAW",
            "--cap-drop",
            "MKNOD",
            "--init",
            "--restart",
            "unless-stopped",
            "--pull",
            "missing",
        ]
        .iter()
        .map(|s| s.to_string()),
    );
    if flavor == Flavor::Docker
        && let Some(rt) = oci_runtime
    {
        a.extend(["--runtime".into(), rt.to_owned()]);
    }
    if let Some(n) = network {
        a.extend(["--network".into(), n.to_owned()]);
    }
    if flavor == Flavor::Docker {
        // Podman adds its host name itself; Docker only on request.
        a.extend([
            "--add-host".into(),
            format!("{}:host-gateway", flavor.host_alias()),
        ]);
    }
    a.extend([
        "--entrypoint".into(),
        "/bin/sh".into(),
        image,
        "-c".into(),
        script.to_owned(),
    ]);
    Ok(a)
}

/// What `inspect` says about one container.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inspected {
    pub ours: bool,
    pub status: NodeStatus,
    /// The runtime's own word (`running`, `exited`, …).
    pub state: String,
}

/// Parses `<runtime> container inspect <name>` (a JSON array, the same shape for both).
pub fn parse_inspect(json: &str) -> anyhow::Result<Inspected> {
    let v: Value = serde_json::from_str(json).context("parsing inspect output")?;
    let c = v
        .as_array()
        .and_then(|a| a.first())
        .ok_or_else(|| anyhow!("inspect returned no container"))?;
    let ours = c
        .pointer("/Config/Labels")
        .and_then(|l| l.get(LABEL_SANDBOX))
        .and_then(Value::as_str)
        == Some("1");
    let state = c
        .pointer("/State/Status")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_ascii_lowercase();
    let status = match state.as_str() {
        "running" => NodeStatus::Online,
        "created" | "configured" | "initialized" | "restarting" => NodeStatus::Provisioning,
        "removing" => NodeStatus::Destroying,
        _ => NodeStatus::Offline, // exited, stopped, paused, dead
    };
    Ok(Inspected {
        ours,
        status,
        state,
    })
}

/// Did the runtime say the container doesn't exist?
fn is_missing(stderr: &str) -> bool {
    let s = stderr.to_ascii_lowercase();
    s.contains("no such container") || s.contains("no such object") || s.contains("not found")
}

/// Instance ids are [`instance_name`]s; anything else is refused before it reaches the CLI.
fn check_instance(id: &str) -> anyhow::Result<()> {
    if id.is_empty()
        || id.len() > 63
        || !id.starts_with("tc-")
        || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        bail!("invalid container sandbox id {id:?}");
    }
    Ok(())
}

pub struct OciProvider {
    cfg: OciConfig,
    flavor: Flavor,
    rootless: bool,
    version: String,
}

struct Output {
    ok: bool,
    stdout: String,
    stderr: String,
}

impl OciProvider {
    /// A runtime that answers `version` and `info`. `Err` says what is missing.
    pub async fn detect() -> Result<Self, Unavailable> {
        let cfg = match OciConfig::from_lookup(crate::config::var_by_env, which) {
            Ok(Some(c)) => c,
            Ok(None) => {
                return Err(Unavailable::absent(
                    "Neither Podman nor Docker is installed on this computer (or \
                     TURNOUT_OCI_RUNTIME is off)",
                    "Install Podman (rootless is the safer choice) or Docker, or set \
                     TURNOUT_OCI_RUNTIME to its path.",
                ));
            }
            Err(e) => {
                return Err(Unavailable::broken(
                    e,
                    "Fix the setting and restart turnoutd.",
                ));
            }
        };
        Self::open(cfg).await
    }

    /// Ask the runtime who it is and whether it works.
    pub async fn open(cfg: OciConfig) -> Result<Self, Unavailable> {
        let broken = |what: String| {
            Unavailable::broken(
                what,
                "Check that the runtime works for the user turnoutd runs as (`podman info` or \
                 `docker info`).",
            )
        };
        let call = |args: &'static [&'static str]| {
            let rt = cfg.runtime.clone();
            async move { call(&rt, args.iter().map(|s| s.to_string()), CALL_TIMEOUT).await }
        };
        let v = call(&["version", "--format", "{{.Client.Version}}"])
            .await
            .map_err(|e| broken(format!("{} can't be run: {e:#}", cfg.runtime.display())))?;
        let long = call(&["--version"])
            .await
            .map(|o| o.stdout)
            .unwrap_or_default();
        let flavor = flavor_of(&format!("{long} {}", cfg.runtime.display()));
        let info = call(&["info", "--format", "{{json .}}"])
            .await
            .map_err(|e| broken(format!("{}: {e:#}", flavor.name())))?;
        if !info.ok {
            return Err(broken(format!(
                "{} doesn't answer: {}",
                flavor.name(),
                info.stderr.trim()
            )));
        }
        let info: Value = serde_json::from_str(&info.stdout).unwrap_or(Value::Null);
        Ok(Self {
            rootless: rootless_from_info(&info),
            version: v.stdout.trim().to_owned(),
            flavor,
            cfg,
        })
    }

    async fn cli(&self, args: Vec<String>, timeout: Duration) -> anyhow::Result<Output> {
        call(&self.cfg.runtime, args, timeout).await
    }

    /// `inspect`, or `None` when there is no such container.
    async fn inspect(&self, instance: &str) -> anyhow::Result<Option<Inspected>> {
        check_instance(instance)?;
        let o = self
            .cli(
                vec!["container".into(), "inspect".into(), instance.into()],
                CALL_TIMEOUT,
            )
            .await?;
        if !o.ok {
            if is_missing(&o.stderr) {
                return Ok(None);
            }
            bail!("inspect {instance}: {}", o.stderr.trim());
        }
        let i = parse_inspect(&o.stdout)?;
        if !i.ours {
            bail!("container {instance} wasn't made by Turnout; leaving it alone");
        }
        Ok(Some(i))
    }

    async fn simple(&self, args: &[&str], instance: &str) -> anyhow::Result<()> {
        let mut a: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        a.push(instance.into());
        let o = self.cli(a, CALL_TIMEOUT).await?;
        if !o.ok && !is_missing(&o.stderr) {
            bail!("{} {instance}: {}", args.join(" "), o.stderr.trim());
        }
        Ok(())
    }

    /// Start a container or microVM with `script` as its command (`provision` passes
    /// [`turnout_protocol::sandboxes::container_script`]).
    pub async fn run(
        &self,
        spec: &ProvisionSpec,
        instance: &str,
        script: &str,
    ) -> anyhow::Result<()> {
        check_instance(instance)?;
        if self.inspect(instance).await?.is_some() {
            bail!("a sandbox container {instance} already exists");
        }
        let args = run_args(&self.cfg, self.flavor, spec, instance, script)?;
        let o = self.cli(args, RUN_TIMEOUT).await?;
        if !o.ok {
            // `run` may have made the container before failing to start it.
            let _ = self.simple(&["rm", "--force", "--volumes"], instance).await;
            let err = o.stderr.trim();
            bail!(
                "{} couldn't start the container: {}",
                self.flavor.name(),
                if err.is_empty() {
                    "no reason given"
                } else {
                    err
                }
            );
        }
        Ok(())
    }
}

/// Run the runtime's CLI (stdin closed, killed on timeout).
async fn call(
    runtime: &Path,
    args: impl IntoIterator<Item = String>,
    timeout: Duration,
) -> anyhow::Result<Output> {
    let mut cmd = tokio::process::Command::new(runtime);
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(timeout, cmd.output())
        .await
        .map_err(|_| {
            anyhow!(
                "{} took longer than {}s",
                runtime.display(),
                timeout.as_secs()
            )
        })?
        .with_context(|| format!("running {}", runtime.display()))?;
    Ok(Output {
        ok: out.status.success(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

#[async_trait::async_trait]
impl Executor for OciProvider {
    fn kind(&self) -> SandboxBackendKind {
        SandboxBackendKind::Oci
    }

    fn capabilities(&self) -> SandboxCapabilities {
        SandboxCapabilities {
            containers: true,
            vms: self.cfg.microvm_runtime.is_some(),
        }
    }

    fn detail(&self) -> String {
        let mode = if self.rootless {
            "rootless"
        } else {
            "runs as root: a container escape is root on this computer"
        };
        match &self.cfg.microvm_runtime {
            Some(rt) => format!(
                "{} {} ({mode}, microVM: {rt}) at {}",
                self.flavor.name(),
                self.version,
                self.cfg.runtime.display()
            ),
            None => format!(
                "{} {} ({mode}) at {}",
                self.flavor.name(),
                self.version,
                self.cfg.runtime.display()
            ),
        }
    }

    async fn provision(&self, spec: &ProvisionSpec) -> anyhow::Result<String> {
        let oci_runtime = effective_runtime(&self.cfg, spec)?;
        let id = instance_name(&spec.name, spec.child_node_id);
        let mut guest = spec.guest.clone();
        guest.hub_url = guest_hub_url(
            &guest.hub_url,
            self.flavor,
            hub_is_here(&guest.hub_url).await,
        );
        let script = container_script(&guest).map_err(anyhow::Error::msg)?;
        self.run(spec, &id, &script).await?;
        tracing::info!(
            instance = %id,
            child = %spec.child_node_id,
            runtime = self.flavor.name(),
            vm = spec.vm,
            ?oci_runtime,
            "sandbox container started"
        );
        Ok(id)
    }

    async fn start(&self, instance: &str) -> anyhow::Result<()> {
        if self.inspect(instance).await?.is_none() {
            bail!("sandbox container {instance} not found");
        }
        self.simple(&["start"], instance).await
    }

    async fn stop(&self, instance: &str) -> anyhow::Result<()> {
        if self.inspect(instance).await?.is_none() {
            return Ok(());
        }
        self.simple(&["stop", "--time", "10"], instance).await
    }

    async fn destroy(&self, instance: &str) -> anyhow::Result<()> {
        if self.inspect(instance).await?.is_none() {
            return Ok(());
        }
        self.simple(&["rm", "--force", "--volumes"], instance).await
    }

    async fn status(&self, instance: &str) -> anyhow::Result<NodeStatus> {
        match self.inspect(instance).await? {
            Some(i) => Ok(i.status),
            None => Err(anyhow!("sandbox container {instance} not found")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use turnout_protocol::ids::NodeId;
    use turnout_protocol::sandboxes::GuestBootstrap;

    fn spec(template: Option<&str>) -> ProvisionSpec {
        ProvisionSpec {
            child_node_id: "0193a0b0-0000-7000-8000-00000a0b0c0d".parse().unwrap(),
            name: "Feat / Auth".into(),
            template: template.map(str::to_owned),
            vm: false,
            guest: GuestBootstrap {
                hub_url: "http://10.0.0.1:7878".into(),
                hub_endpoint_id: "f00d".into(),
                join_token: "tj_tok-1".into(),
                name: "Feat / Auth".into(),
                git_name: "Ada".into(),
                git_email: "ada@x".into(),
                dotfiles_repo: None,
            },
            cpus: None,
            mem_mib: None,
            network: None,
            runtime: None,
        }
    }

    fn cfg(env: &[(&str, &str)]) -> Result<Option<OciConfig>, String> {
        let env: HashMap<&str, &str> = env.iter().copied().collect();
        OciConfig::from_lookup(
            |k| env.get(k).map(|v| v.to_string()),
            |b| (b == "docker").then(|| PathBuf::from("/usr/bin/docker")),
        )
    }

    #[test]
    fn config_finds_a_runtime_and_checks_settings() {
        let c = cfg(&[]).unwrap().unwrap();
        assert_eq!(
            c.runtime,
            PathBuf::from("/usr/bin/docker"),
            "docker when no podman"
        );
        assert_eq!(
            (c.cpus, c.mem_mib, c.microvm_runtime.as_deref()),
            (2, 4096, None)
        );
        assert_eq!(cfg(&[("TURNOUT_OCI_RUNTIME", "off")]), Ok(None));
        assert_eq!(
            cfg(&[("TURNOUT_OCI_RUNTIME", "podman")]),
            Ok(None),
            "asked for, not found"
        );
        let c = cfg(&[
            ("TURNOUT_OCI_RUNTIME", "/opt/podman/bin/podman"),
            ("TURNOUT_OCI_MICROVM_RUNTIME", "krun"),
            ("TURNOUT_OCI_CPUS", "4"),
            ("TURNOUT_OCI_MEM_MIB", "8192"),
            ("TURNOUT_OCI_NETWORK", "sandboxes"),
        ])
        .unwrap()
        .unwrap();
        assert_eq!(c.runtime, PathBuf::from("/opt/podman/bin/podman"));
        assert_eq!(c.microvm_runtime.as_deref(), Some("krun"));
        assert_eq!((c.cpus, c.mem_mib), (4, 8192));
        assert_eq!(c.network.as_deref(), Some("sandboxes"));
        assert!(cfg(&[("TURNOUT_OCI_RUNTIME", "lxc")]).is_err());
        assert!(cfg(&[("TURNOUT_OCI_CPUS", "0")]).is_err());
        assert!(cfg(&[("TURNOUT_OCI_MICROVM_RUNTIME", "--bad")]).is_err());
        for n in ["host", "container:x", "none"] {
            assert!(cfg(&[("TURNOUT_OCI_NETWORK", n)]).is_err(), "{n}");
        }
    }

    #[test]
    fn microvm_runtime_parsing_and_autodetect() {
        let has = |bins: &'static [&'static str]| {
            move |b: &str| {
                bins.contains(&b)
                    .then(|| PathBuf::from(format!("/usr/bin/{b}")))
            }
        };
        for off in ["off", "OFF", "none", "None", "0", "false", "FALSE"] {
            assert_eq!(
                resolve_microvm_runtime(Some(off), Flavor::Podman, true, has(&["krun"])),
                None,
                "{off}"
            );
        }
        assert_eq!(
            resolve_microvm_runtime(Some("kata"), Flavor::Docker, false, has(&[])),
            Some("kata".into())
        );
        assert_eq!(
            resolve_microvm_runtime(
                Some("  /usr/bin/crun-krun  "),
                Flavor::Podman,
                false,
                has(&[])
            ),
            Some("/usr/bin/crun-krun".into())
        );
        // Without /dev/kvm, unset/empty auto-detect yields None.
        assert_eq!(
            resolve_microvm_runtime(None, Flavor::Podman, false, has(&["krun", "kata-runtime"])),
            None
        );
        assert_eq!(
            resolve_microvm_runtime(Some("  "), Flavor::Docker, false, has(&["kata-runtime"])),
            None
        );
        // Podman on Linux + /dev/kvm: krun > crun-krun > kata-runtime.
        assert_eq!(
            resolve_microvm_runtime(
                None,
                Flavor::Podman,
                true,
                has(&["krun", "crun-krun", "kata-runtime"])
            ),
            Some("krun".into())
        );
        assert_eq!(
            resolve_microvm_runtime(
                None,
                Flavor::Podman,
                true,
                has(&["crun-krun", "kata-runtime"])
            ),
            Some("crun-krun".into())
        );
        assert_eq!(
            resolve_microvm_runtime(None, Flavor::Podman, true, has(&["kata-runtime"])),
            Some("kata-runtime".into())
        );
        assert_eq!(
            resolve_microvm_runtime(None, Flavor::Podman, true, has(&[])),
            None
        );
        // Docker on Linux + /dev/kvm: kata-runtime only.
        assert_eq!(
            resolve_microvm_runtime(None, Flavor::Docker, true, has(&["krun", "crun-krun"])),
            None
        );
        assert_eq!(
            resolve_microvm_runtime(None, Flavor::Docker, true, has(&["kata-runtime"])),
            Some("kata-runtime".into())
        );
    }

    #[test]
    fn run_args_isolate_and_label() {
        let c = cfg(&[]).unwrap().unwrap();
        let a = run_args(&c, Flavor::Podman, &spec(None), "tc-x-0a0b0c0d", "echo hi").unwrap();
        let s = a.join(" ");
        assert!(s.starts_with("run --detach --name tc-x-0a0b0c0d --hostname feat-auth "));
        assert!(s.contains("--label dev.turnout.sandbox=1"));
        assert!(s.contains("--label dev.turnout.node=0193a0b0-0000-7000-8000-00000a0b0c0d"));
        assert!(s.contains("--cpus 2 --memory 4096m --pids-limit 4096"));
        assert!(s.contains("--security-opt no-new-privileges"));
        assert!(s.contains("--init --restart unless-stopped"));
        for bad in [
            "--privileged",
            "--volume",
            "-v",
            "--mount",
            "--network",
            "--runtime",
            "host",
        ] {
            assert!(!a.iter().any(|x| x == bad), "{bad}");
        }
        assert!(!s.contains("--add-host"), "podman names the host itself");
        assert_eq!(
            &a[a.len() - 5..],
            [
                "--entrypoint",
                "/bin/sh",
                DEFAULT_SANDBOX_OCI_IMAGE,
                "-c",
                "echo hi"
            ]
        );
        let a = run_args(
            &c,
            Flavor::Docker,
            &spec(Some("localhost/img:2")),
            "tc-x-1",
            "x",
        )
        .unwrap();
        assert!(
            a.join(" ")
                .contains("--add-host host.docker.internal:host-gateway")
        );
        assert!(a.contains(&"localhost/img:2".to_owned()));
    }

    #[test]
    fn run_args_runtime_and_microvm_behaviour() {
        let mut c = cfg(&[]).unwrap().unwrap();
        // vm = true without any runtime errors clearly.
        let mut vm_spec = spec(None);
        vm_spec.vm = true;
        let err = run_args(&c, Flavor::Podman, &vm_spec, "tc-x-1", "x").unwrap_err();
        assert!(
            err.to_string().contains("TURNOUT_OCI_MICROVM_RUNTIME"),
            "{err}"
        );

        // Configured microvm_runtime is used only when vm = true.
        c.microvm_runtime = Some("krun".into());
        let ctr = run_args(&c, Flavor::Podman, &spec(None), "tc-x-1", "x").unwrap();
        assert!(!ctr.iter().any(|x| x == "--runtime"));

        let vm_podman = run_args(&c, Flavor::Podman, &vm_spec, "tc-x-1", "x").unwrap();
        assert_eq!(&vm_podman[..3], ["--runtime", "krun", "run"]);

        // Docker receives --runtime after `run`.
        let vm_docker = run_args(&c, Flavor::Docker, &vm_spec, "tc-x-1", "x").unwrap();
        assert_eq!(vm_docker[0], "run");
        assert!(vm_docker.windows(2).any(|w| w == ["--runtime", "krun"]));

        // Explicit spec.runtime overrides microvm_runtime, and works for vm = false too.
        vm_spec.runtime = Some("kata-runtime".into());
        let overridden = run_args(&c, Flavor::Podman, &vm_spec, "tc-x-1", "x").unwrap();
        assert_eq!(&overridden[..3], ["--runtime", "kata-runtime", "run"]);

        let mut ctr_with_rt = spec(None);
        ctr_with_rt.runtime = Some("crun".into());
        let a = run_args(&c, Flavor::Docker, &ctr_with_rt, "tc-x-1", "x").unwrap();
        assert!(a.windows(2).any(|w| w == ["--runtime", "crun"]));
    }

    #[test]
    fn script_writes_env_bootstraps_once_and_execs() {
        let s = container_script(&spec(None).guest).unwrap();
        assert!(s.contains("TURNOUT_JOIN_TOKEN=tj_tok-1\n"));
        assert!(s.contains("TURNOUT_HUB_URL=http://10.0.0.1:7878\n"));
        assert!(s.contains("TURNOUT_ENV_END\nchmod 600 /etc/turnout/turnoutd.env"));
        assert!(s.contains("/etc/turnout/baked-daemon"));
        assert!(s.contains("api/v1/guest/turnoutd?arch=$(uname -m)"));
        assert!(s.contains("user.name 'Ada'"));
        assert!(!s.contains("systemctl"), "containers have no systemd");
        assert!(s.contains("if [ ! -e /var/lib/turnout/.bootstrapped ]"));
        assert!(
            s.trim_end()
                .ends_with("exec \"$TURNOUTD_BIN\" --host-sandboxes off")
        );
        let syntax = std::process::Command::new("sh")
            .args(["-n", "-c", &s])
            .output()
            .unwrap();
        assert!(
            syntax.status.success(),
            "{}",
            String::from_utf8_lossy(&syntax.stderr)
        );
        let mut g = spec(None).guest;
        g.join_token = "x\nTURNOUT_ENV_END\nrm -rf /".into();
        assert!(container_script(&g).is_err());
    }

    #[test]
    fn hub_on_this_computer_is_reached_by_the_host_alias() {
        let u = "http://192.168.10.5:7878";
        assert_eq!(
            guest_hub_url(u, Flavor::Podman, true),
            "http://host.containers.internal:7878"
        );
        assert_eq!(guest_hub_url(u, Flavor::Podman, false), u);
        assert_eq!(
            guest_hub_url(u, Flavor::Docker, true),
            "http://host.docker.internal:7878"
        );
        assert_eq!(
            guest_hub_url("http://127.0.0.1:7878", Flavor::Docker, true),
            "http://host.docker.internal:7878"
        );
        assert_eq!(
            guest_hub_url("https://hub.lan/base", Flavor::Podman, true),
            "https://host.containers.internal/base"
        );
    }

    #[test]
    fn inspect_output_of_both_runtimes() {
        let podman = r#"[{"Id":"abc","State":{"Status":"running","Running":true},
            "Config":{"Labels":{"dev.turnout.sandbox":"1","dev.turnout.node":"n"}}}]"#;
        let i = parse_inspect(podman).unwrap();
        assert!(i.ours);
        assert_eq!(i.status, NodeStatus::Online);
        let docker = r#"[{"State":{"Status":"exited","ExitCode":1},"Config":{"Labels":null}}]"#;
        let i = parse_inspect(docker).unwrap();
        assert!(!i.ours, "not ours without the label");
        assert_eq!(
            (i.status, i.state.as_str()),
            (NodeStatus::Offline, "exited")
        );
        let created =
            r#"[{"State":{"Status":"created"},"Config":{"Labels":{"dev.turnout.sandbox":"1"}}}]"#;
        assert_eq!(
            parse_inspect(created).unwrap().status,
            NodeStatus::Provisioning
        );
        assert!(parse_inspect("[]").is_err());
        assert!(is_missing("Error: no such container tc-x"));
        assert!(is_missing(
            "Error response from daemon: No such object: tc-x"
        ));
    }

    #[test]
    fn flavors_and_rootless() {
        assert_eq!(flavor_of("podman version 5.8.11"), Flavor::Podman);
        assert_eq!(
            flavor_of("Docker version 27.3.1, build ce12230"),
            Flavor::Docker
        );
        assert!(rootless_from_info(
            &serde_json::json!({"host": {"security": {"rootless": true}}})
        ));
        assert!(rootless_from_info(
            &serde_json::json!({"SecurityOptions": ["name=seccomp,profile=builtin", "name=rootless"]})
        ));
        assert!(!rootless_from_info(
            &serde_json::json!({"SecurityOptions": ["name=seccomp,profile=builtin"]})
        ));
    }

    #[test]
    fn only_instance_names_reach_the_cli() {
        assert!(check_instance(&instance_name("x", NodeId::new())).is_ok());
        for bad in ["", "user-db", "tc-a;rm", "tc-../x", "--all"] {
            assert!(check_instance(bad).is_err(), "{bad}");
        }
    }

    /// Real containers with the runtime on this computer (rootless Podman here). Without one,
    /// it checks that detection says so instead. The image is made offline from this computer's
    /// own `sh` and `sleep` with their libraries, and removed afterwards with every container.
    #[tokio::test]
    async fn real_containers_with_podman() {
        let Some(podman) = which("podman").filter(|_| cfg!(target_os = "linux")) else {
            assert_eq!(OciConfig::from_lookup(|_| None, |_| None), Ok(None));
            let missing = OciConfig {
                runtime: "/nonexistent/podman".into(),
                microvm_runtime: None,
                cpus: 1,
                mem_mib: 256,
                network: None,
            };
            let u = OciProvider::open(missing).await.err().expect("must fail");
            assert!(u.broken && u.reason.contains("can't be run"), "{u:?}");
            return;
        };
        let cfg = OciConfig {
            runtime: podman.clone(),
            microvm_runtime: None,
            cpus: 1,
            mem_mib: 256,
            network: None,
        };
        let p = OciProvider::open(cfg).await.expect("podman answers");
        assert_eq!(p.flavor, Flavor::Podman);
        assert!(p.detail().contains("Podman"), "{}", p.detail());

        let tag = format!("localhost/turnout-oci-test:{}", NodeId::new());
        let mut spec = spec(Some(&tag));
        spec.child_node_id = NodeId::new();
        let id = instance_name("oci test", spec.child_node_id);
        let foreign = instance_name("not ours", NodeId::new());
        let _cleanup = Cleanup {
            podman: podman.clone(),
            containers: vec![id.clone(), foreign.clone()],
            image: tag.clone(),
        };
        let dir = tempfile::tempdir().unwrap();
        make_image(&podman, dir.path(), &tag).await;

        p.run(&spec, &id, "exec /bin/sleep 600").await.unwrap();
        assert_eq!(p.status(&id).await.unwrap(), NodeStatus::Online);
        assert!(p.run(&spec, &id, "true").await.is_err(), "names are unique");
        let labels = podman_out(
            &podman,
            &["inspect", "--format", "{{json .Config.Labels}}", &id],
        )
        .await;
        assert!(labels.contains(&spec.child_node_id.to_string()), "{labels}");
        let net = podman_out(
            &podman,
            &[
                "inspect",
                "--format",
                "{{.HostConfig.NetworkMode}} {{.HostConfig.Privileged}} {{len .Mounts}}",
                &id,
            ],
        )
        .await;
        assert!(
            !net.starts_with("host") && net.trim().ends_with("false 0"),
            "{net}"
        );

        p.stop(&id).await.unwrap();
        assert_eq!(p.status(&id).await.unwrap(), NodeStatus::Offline);
        p.start(&id).await.unwrap();
        assert_eq!(p.status(&id).await.unwrap(), NodeStatus::Online);
        p.destroy(&id).await.unwrap();
        assert!(p.status(&id).await.is_err(), "gone");
        p.destroy(&id).await.unwrap(); // again: nothing to do

        // A container Turnout didn't make is never touched, even with a fitting name.
        podman_out(
            &podman,
            &["create", "--name", &foreign, &tag, "/bin/sleep", "1"],
        )
        .await;
        assert!(p.destroy(&foreign).await.is_err());
        assert!(p.status(&foreign).await.is_err());
        assert!(
            podman_out(&podman, &["container", "exists", &foreign])
                .await
                .is_empty()
        );
    }

    struct Cleanup {
        podman: PathBuf,
        containers: Vec<String>,
        image: String,
    }

    impl Drop for Cleanup {
        fn drop(&mut self) {
            let rm = |args: &[&str]| {
                let _ = std::process::Command::new(&self.podman)
                    .args(args)
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
            };
            for c in &self.containers {
                rm(&["rm", "--force", "--volumes", c]);
            }
            rm(&["rmi", "--force", &self.image]);
        }
    }

    async fn podman_out(podman: &Path, args: &[&str]) -> String {
        let o = tokio::process::Command::new(podman)
            .args(args)
            .output()
            .await
            .unwrap();
        assert!(
            o.status.success(),
            "podman {args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8_lossy(&o.stdout).into_owned()
    }

    /// An image with only `/bin/sh` and `/bin/sleep` from this computer, plus the libraries
    /// they load, at the same paths.
    async fn make_image(podman: &Path, dir: &Path, tag: &str) {
        let root = dir.join("root");
        for (name, at) in [("sh", "bin/sh"), ("sleep", "bin/sleep")] {
            let bin = std::fs::canonicalize(which(name).expect(name)).unwrap();
            let dst = root.join(at);
            std::fs::create_dir_all(dst.parent().unwrap()).unwrap();
            std::fs::copy(&bin, &dst).unwrap();
            let out = tokio::process::Command::new(&bin)
                .env("LD_TRACE_LOADED_OBJECTS", "1")
                .arg("--version")
                .output()
                .await
                .unwrap();
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let line = line.trim();
                let (left, right) = line.split_once(" => ").unwrap_or((line, line));
                for path in [left, right] {
                    let path = path.split(" (").next().unwrap_or("").trim();
                    let dst = root.join(path.trim_start_matches('/'));
                    if !path.starts_with('/') || !Path::new(path).exists() || dst.exists() {
                        continue;
                    }
                    std::fs::create_dir_all(dst.parent().unwrap()).unwrap();
                    std::fs::copy(path, &dst).unwrap();
                }
            }
        }
        let tar = dir.join("rootfs.tar");
        let st = tokio::process::Command::new("tar")
            .arg("-cf")
            .arg(&tar)
            .arg("-C")
            .arg(&root)
            .arg(".")
            .status()
            .await
            .unwrap();
        assert!(st.success());
        podman_out(podman, &["import", "--quiet", tar.to_str().unwrap(), tag]).await;
    }
}
