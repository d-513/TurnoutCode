//! Firecracker MicroVMs: `/dev/kvm`, Jailer (chroot/cgroups/seccomp), CoW rootfs (ZFS/reflink), TAP/netns or virtio-vsock, MMDS join-token injection. Linux only.
//!
//! Configuration (env, read by [`FirecrackerConfig::from_lookup`]):
//!
//! | Var | Meaning |
//! |---|---|
//! | `TURNOUT_FC_KERNEL` | **required** uncompressed guest kernel (`vmlinux`) |
//! | `TURNOUT_FC_ROOTFS` | **required** template ext4 rootfs (cloned per VM; `ProvisionSpec::template` may override with another absolute path) |
//! | `TURNOUT_FC_BIN` / `TURNOUT_FC_JAILER` | binaries (default: `firecracker` / `jailer` on `$PATH`) |
//! | `TURNOUT_FC_USE_JAILER` | `1` to launch through the Jailer (requires root) |
//! | `TURNOUT_FC_UID` / `TURNOUT_FC_GID` | Jailer uid/gid (default 10000) |
//! | `TURNOUT_FC_CHROOT_BASE` | Jailer chroot base (default `/var/lib/turnout/jailer`) |
//! | `TURNOUT_FC_VCPUS` / `TURNOUT_FC_MEM_MIB` | machine size (default 2 / 2048) |
//!
//! Per-VM state lives in `<state_dir>/firecracker/<instance>/` (`rootfs.ext4` CoW clone via
//! `cp --reflink=auto`, `vm.json`, `mmds.json`, `firecracker.{sock,pid,log}`).
//! Networking: one TAP device `tc<8hex>` per VM with a /30 in `172.16.0.0/16`; host NAT /
//! forwarding is host configuration. The join token is **not** on the kernel cmdline: it is
//! served via MMDS v2 under `/turnout` (keys = `turnoutd` env vars), and the rootfs is
//! expected to fetch it into `/etc/turnout/turnoutd.env` before starting `turnoutd`.

use super::{Executor, ProvisionSpec, Unavailable};
use anyhow::{Context, anyhow, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;
use turnout_protocol::{
    model::NodeStatus,
    sandboxes::{SandboxBackendKind, SandboxCapabilities, instance_name, sanitize_label},
};

/// Find an executable on `$PATH`.
pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| is_executable(p))
}

fn is_executable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        p.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FirecrackerConfig {
    pub firecracker_bin: PathBuf,
    pub jailer_bin: Option<PathBuf>,
    pub use_jailer: bool,
    pub kernel: PathBuf,
    pub rootfs: PathBuf,
    pub state_dir: PathBuf,
    pub chroot_base: PathBuf,
    pub uid: u32,
    pub gid: u32,
    pub vcpus: u32,
    pub mem_mib: u32,
    pub boot_args: String,
}

impl FirecrackerConfig {
    /// `None` when the required kernel/rootfs or the firecracker binary are not configured.
    pub fn from_lookup(
        get: impl Fn(&str) -> Option<String>,
        find_bin: impl Fn(&str) -> Option<PathBuf>,
        state: &Path,
    ) -> Option<Self> {
        let get = |k: &str| get(k).filter(|v| !v.trim().is_empty());
        let num = |k: &str, d: u32| get(k).and_then(|v| v.parse().ok()).unwrap_or(d);
        let firecracker_bin = get("TURNOUT_FC_BIN")
            .map(PathBuf::from)
            .or_else(|| find_bin("firecracker"))?;
        Some(Self {
            firecracker_bin,
            jailer_bin: get("TURNOUT_FC_JAILER")
                .map(PathBuf::from)
                .or_else(|| find_bin("jailer")),
            use_jailer: get("TURNOUT_FC_USE_JAILER")
                .is_some_and(|v| turnout_protocol::layered::parse_switch(&v) == Ok(true)),
            kernel: PathBuf::from(get("TURNOUT_FC_KERNEL")?),
            rootfs: PathBuf::from(get("TURNOUT_FC_ROOTFS")?),
            state_dir: state.join("firecracker"),
            chroot_base: get("TURNOUT_FC_CHROOT_BASE")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/var/lib/turnout/jailer")),
            uid: num("TURNOUT_FC_UID", 10000),
            gid: num("TURNOUT_FC_GID", 10000),
            vcpus: num("TURNOUT_FC_VCPUS", 2),
            mem_mib: num("TURNOUT_FC_MEM_MIB", 2048),
            boot_args: "console=ttyS0 reboot=k panic=1 pci=off".into(),
        })
    }
}

/// Per-instance derived names / addresses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstanceLayout {
    pub id: String,
    pub dir: PathBuf,
    pub tap: String,
    pub mac: String,
    pub host_ip: String,
    pub guest_ip: String,
}

impl InstanceLayout {
    pub fn new(cfg: &FirecrackerConfig, id: &str) -> anyhow::Result<Self> {
        if id.is_empty()
            || id.len() > 64
            || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            bail!("invalid firecracker instance id {id:?}");
        }
        let suffix = &id[id.len().saturating_sub(8)..];
        let n = u32::from_str_radix(suffix, 16).unwrap_or_else(|_| {
            suffix
                .bytes()
                .fold(0u32, |a, b| a.wrapping_mul(31) ^ b as u32)
        });
        let (a, b) = ((n >> 8) & 0xff, (n & 0x3f) * 4);
        Ok(Self {
            id: id.to_owned(),
            dir: cfg.state_dir.join(id),
            tap: format!("tc{suffix}"),
            mac: format!(
                "06:00:{:02x}:{:02x}:{:02x}:{:02x}",
                (n >> 24) & 0xff,
                (n >> 16) & 0xff,
                (n >> 8) & 0xff,
                n & 0xff
            ),
            host_ip: format!("172.16.{a}.{}", b + 1),
            guest_ip: format!("172.16.{a}.{}", b + 2),
        })
    }

    fn chroot_root(&self, cfg: &FirecrackerConfig) -> PathBuf {
        cfg.chroot_base
            .join("firecracker")
            .join(&self.id)
            .join("root")
    }
}

/// Firecracker `--config-file` JSON. `kernel` / `rootfs` / `vsock` are paths as seen by the
/// firecracker process (relative inside the Jailer chroot).
pub fn vm_config(cfg: &FirecrackerConfig, l: &InstanceLayout, kernel: &str, rootfs: &str) -> Value {
    let boot_args = format!(
        "{} ip={}::{}:255.255.255.252::eth0:off",
        cfg.boot_args, l.guest_ip, l.host_ip
    );
    json!({
        "boot-source": { "kernel_image_path": kernel, "boot_args": boot_args },
        "drives": [{
            "drive_id": "rootfs", "path_on_host": rootfs,
            "is_root_device": true, "is_read_only": false
        }],
        "machine-config": { "vcpu_count": cfg.vcpus, "mem_size_mib": cfg.mem_mib, "smt": false },
        "network-interfaces": [{
            "iface_id": "eth0", "guest_mac": l.mac, "host_dev_name": l.tap
        }],
        "mmds-config": { "version": "V2", "network_interfaces": ["eth0"] },
    })
}

/// MMDS (`--metadata`) document: guest fetches `/turnout` with an MMDS v2 session token.
pub fn mmds_document(spec: &ProvisionSpec) -> anyhow::Result<Value> {
    let env = spec.guest.env_vars().map_err(|e| anyhow!(e))?;
    let mut env: serde_json::Map<String, Value> = env
        .into_iter()
        .map(|(k, v)| (k, Value::String(v)))
        .collect();
    env.insert(
        "TURNOUT_GIT_NAME".into(),
        Value::String(spec.guest.git_name.clone()),
    );
    env.insert(
        "TURNOUT_GIT_EMAIL".into(),
        Value::String(spec.guest.git_email.clone()),
    );
    Ok(json!({
        "turnout": env,
        "latest": { "meta-data": {
            "instance-id": spec.child_node_id.to_string(),
            "local-hostname": sanitize_label(&spec.name),
        }},
    }))
}

/// `(program, args)` to launch the VM.
pub fn launch_command(cfg: &FirecrackerConfig, l: &InstanceLayout) -> (PathBuf, Vec<String>) {
    if cfg.use_jailer
        && let Some(jailer) = &cfg.jailer_bin
    {
        let args = vec![
            "--id".into(),
            l.id.clone(),
            "--exec-file".into(),
            cfg.firecracker_bin.display().to_string(),
            "--uid".into(),
            cfg.uid.to_string(),
            "--gid".into(),
            cfg.gid.to_string(),
            "--chroot-base-dir".into(),
            cfg.chroot_base.display().to_string(),
            "--daemonize".into(),
            "--".into(),
            "--api-sock".into(),
            "/run/firecracker.socket".into(),
            "--config-file".into(),
            "vm.json".into(),
            "--metadata".into(),
            "mmds.json".into(),
        ];
        return (jailer.clone(), args);
    }
    let d = |f: &str| l.dir.join(f).display().to_string();
    (
        cfg.firecracker_bin.clone(),
        vec![
            "--api-sock".into(),
            d("firecracker.sock"),
            "--config-file".into(),
            d("vm.json"),
            "--metadata".into(),
            d("mmds.json"),
        ],
    )
}

/// `ip` invocations creating the TAP device.
pub fn tap_up_commands(l: &InstanceLayout) -> Vec<Vec<String>> {
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    vec![
        s(&["tuntap", "add", "dev", &l.tap, "mode", "tap"]),
        s(&["addr", "add", &format!("{}/30", l.host_ip), "dev", &l.tap]),
        s(&["link", "set", "dev", &l.tap, "up"]),
    ]
}

pub fn tap_down_command(l: &InstanceLayout) -> Vec<String> {
    vec!["link".into(), "del".into(), l.tap.clone()]
}

pub struct FirecrackerProvider {
    cfg: FirecrackerConfig,
}

impl FirecrackerProvider {
    pub fn new(cfg: FirecrackerConfig) -> Self {
        Self { cfg }
    }

    /// Linux + `/dev/kvm` + firecracker binary + kernel/rootfs configured and present.
    /// `Err` names the first missing piece.
    pub async fn detect(state: &Path) -> Result<Self, Unavailable> {
        let set = crate::config::var_by_env;
        if !cfg!(target_os = "linux") || !Path::new("/dev/kvm").exists() {
            return Err(Unavailable::absent(
                "Needs a Linux host with hardware virtualization (/dev/kvm)",
                "Enable virtualization in the firmware, or use another node.",
            ));
        }
        if set("TURNOUT_FC_BIN").is_none() && which("firecracker").is_none() {
            return Err(Unavailable::absent(
                "The `firecracker` program is not installed on this node",
                "Put `firecracker` on PATH or set TURNOUT_FC_BIN. You also have to supply a \
                 guest kernel and root filesystem; Turnout does not ship them.",
            ));
        }
        let missing: Vec<&str> = ["TURNOUT_FC_KERNEL", "TURNOUT_FC_ROOTFS"]
            .into_iter()
            .filter(|k| set(k).is_none_or(|p| !Path::new(&p).is_file()))
            .collect();
        if !missing.is_empty() {
            return Err(Unavailable::broken(
                format!(
                    "Firecracker is installed, but {} is not set to an existing file",
                    missing.join(" and ")
                ),
                "Point them at an uncompressed kernel and an ext4 root filesystem that starts \
                 `turnoutd` with the settings it reads from MMDS.",
            ));
        }
        FirecrackerConfig::from_lookup(crate::config::var_by_env, which, state)
            .map(Self::new)
            .ok_or_else(|| Unavailable::broken("Firecracker configuration is incomplete", ""))
    }

    fn host_supported() -> anyhow::Result<()> {
        if !cfg!(target_os = "linux") {
            bail!("firecracker requires a Linux host with KVM");
        }
        if !Path::new("/dev/kvm").exists() {
            bail!("/dev/kvm not available on this host");
        }
        Ok(())
    }

    /// Firecracker has no exec channel; guests are driven by their own `turnoutd`.
    pub async fn exec(&self, _instance: &str, _argv: &[&str]) -> anyhow::Result<()> {
        bail!("exec is not supported for firecracker microVMs (use the guest turnoutd/PTY)")
    }

    fn pid_file(&self, l: &InstanceLayout) -> PathBuf {
        if self.cfg.use_jailer && self.cfg.jailer_bin.is_some() {
            l.chroot_root(&self.cfg).join("firecracker.pid")
        } else {
            l.dir.join("firecracker.pid")
        }
    }

    fn api_socket(&self, l: &InstanceLayout) -> PathBuf {
        if self.cfg.use_jailer && self.cfg.jailer_bin.is_some() {
            l.chroot_root(&self.cfg).join("run/firecracker.socket")
        } else {
            l.dir.join("firecracker.sock")
        }
    }

    async fn running_pid(&self, l: &InstanceLayout) -> Option<u32> {
        let pid: u32 = tokio::fs::read_to_string(self.pid_file(l))
            .await
            .ok()?
            .trim()
            .parse()
            .ok()?;
        pid_alive(pid).await.then_some(pid)
    }

    async fn prepare_files(&self, l: &InstanceLayout, spec: &ProvisionSpec) -> anyhow::Result<()> {
        let src_rootfs = match spec.template.as_deref() {
            Some(t) if Path::new(t).is_absolute() => PathBuf::from(t),
            Some(t) => bail!("firecracker template must be an absolute rootfs path, got {t:?}"),
            None => self.cfg.rootfs.clone(),
        };
        tokio::fs::create_dir_all(&l.dir).await?;
        let rootfs = l.dir.join("rootfs.ext4");
        clone_rootfs(&src_rootfs, &rootfs).await?;
        let mmds = serde_json::to_vec_pretty(&mmds_document(spec)?)?;
        write_private(&l.dir.join("mmds.json"), &mmds).await?;

        if self.cfg.use_jailer && self.cfg.jailer_bin.is_some() {
            let root = l.chroot_root(&self.cfg);
            tokio::fs::create_dir_all(root.join("run")).await?;
            tokio::fs::copy(&self.cfg.kernel, root.join("vmlinux")).await?;
            tokio::fs::rename(&rootfs, root.join("rootfs.ext4"))
                .await
                .or_else(|_| std::fs::copy(&rootfs, root.join("rootfs.ext4")).map(|_| ()))?;
            tokio::fs::copy(l.dir.join("mmds.json"), root.join("mmds.json")).await?;
            let cfg = vm_config(&self.cfg, l, "vmlinux", "rootfs.ext4");
            tokio::fs::write(root.join("vm.json"), serde_json::to_vec_pretty(&cfg)?).await?;
            #[cfg(unix)]
            for f in ["rootfs.ext4", "vmlinux", "run", "mmds.json", "vm.json"] {
                std::os::unix::fs::chown(root.join(f), Some(self.cfg.uid), Some(self.cfg.gid))
                    .with_context(|| format!("chown {f} for jailer (needs root)"))?;
            }
        } else {
            let cfg = vm_config(
                &self.cfg,
                l,
                &self.cfg.kernel.display().to_string(),
                &rootfs.display().to_string(),
            );
            tokio::fs::write(l.dir.join("vm.json"), serde_json::to_vec_pretty(&cfg)?).await?;
        }
        Ok(())
    }

    async fn launch(&self, l: &InstanceLayout) -> anyhow::Result<()> {
        let _ = tokio::fs::remove_file(self.api_socket(l)).await;
        let (prog, args) = launch_command(&self.cfg, l);
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(l.dir.join("firecracker.log"))?;
        let mut cmd = std::process::Command::new(&prog);
        cmd.args(&args)
            .stdin(std::process::Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log);
        if self.cfg.use_jailer && self.cfg.jailer_bin.is_some() {
            // --daemonize: jailer forks and writes <chroot>/firecracker.pid itself.
            let st = tokio::task::spawn_blocking(move || cmd.status()).await??;
            if !st.success() {
                bail!("jailer exited with {st}");
            }
        } else {
            #[cfg(unix)]
            std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
            let mut child = cmd
                .spawn()
                .with_context(|| format!("spawning {}", prog.display()))?;
            let pid = child.id();
            tokio::fs::write(self.pid_file(l), pid.to_string()).await?;
            // Reap the child in the background so it never becomes a zombie when it exits.
            std::thread::Builder::new()
                .name(format!("fc-reap-{pid}"))
                .spawn(move || {
                    let _ = child.wait();
                })
                .ok();
        }
        // Give firecracker a moment to fail fast on a bad config.
        tokio::time::sleep(Duration::from_millis(300)).await;
        if self.running_pid(l).await.is_none() {
            let tail = tokio::fs::read_to_string(l.dir.join("firecracker.log"))
                .await
                .unwrap_or_default();
            let tail: String = tail.lines().rev().take(5).collect::<Vec<_>>().join(" | ");
            bail!("firecracker exited immediately: {tail}");
        }
        Ok(())
    }

    async fn ensure_tap(&self, l: &InstanceLayout) -> anyhow::Result<()> {
        if Path::new("/sys/class/net").join(&l.tap).exists() {
            return Ok(());
        }
        for args in tap_up_commands(l) {
            run("ip", &args)
                .await
                .context("creating TAP device (needs CAP_NET_ADMIN)")?;
        }
        Ok(())
    }

    async fn teardown(&self, l: &InstanceLayout) {
        let _ = run("ip", &tap_down_command(l)).await;
        let _ = tokio::fs::remove_dir_all(&l.dir).await;
        if self.cfg.use_jailer {
            let _ = tokio::fs::remove_dir_all(l.chroot_root(&self.cfg).parent().unwrap_or(&l.dir))
                .await;
        }
    }
}

#[async_trait::async_trait]
impl Executor for FirecrackerProvider {
    fn kind(&self) -> SandboxBackendKind {
        SandboxBackendKind::Firecracker
    }

    fn capabilities(&self) -> SandboxCapabilities {
        SandboxCapabilities {
            containers: false,
            vms: true,
        }
    }

    fn detail(&self) -> String {
        self.cfg.firecracker_bin.display().to_string()
    }

    async fn provision(&self, spec: &ProvisionSpec) -> anyhow::Result<String> {
        Self::host_supported()?;
        let id = instance_name(&spec.name, spec.child_node_id);
        let l = InstanceLayout::new(&self.cfg, &id)?;
        if l.dir.exists() {
            bail!("firecracker instance {id} already exists");
        }
        let res = async {
            self.prepare_files(&l, spec).await?;
            self.ensure_tap(&l).await?;
            self.launch(&l).await
        }
        .await;
        if let Err(e) = res {
            self.teardown(&l).await;
            return Err(e);
        }
        tracing::info!(instance = %id, child = %spec.child_node_id, "firecracker microVM provisioned");
        Ok(id)
    }

    async fn start(&self, instance: &str) -> anyhow::Result<()> {
        Self::host_supported()?;
        let l = InstanceLayout::new(&self.cfg, instance)?;
        if !l.dir.exists() {
            bail!("firecracker instance {instance} not found");
        }
        if self.running_pid(&l).await.is_some() {
            return Ok(());
        }
        // A firecracker process cannot reboot a VM; ensure the TAP exists (e.g. after a host
        // reboot) and relaunch against the persisted rootfs.
        self.ensure_tap(&l).await?;
        self.launch(&l).await
    }

    async fn stop(&self, instance: &str) -> anyhow::Result<()> {
        let l = InstanceLayout::new(&self.cfg, instance)?;
        let Some(pid) = self.running_pid(&l).await else {
            return Ok(());
        };
        let body = json!({ "action_type": "SendCtrlAltDel" });
        let _ = super::uds::request(&self.api_socket(&l), "PUT", "/actions", Some(&body)).await;
        for _ in 0..50 {
            if !pid_alive(pid).await {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let _ = run("kill", &["-TERM".into(), pid.to_string()]).await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        if pid_alive(pid).await {
            run("kill", &["-KILL".into(), pid.to_string()]).await?;
        }
        Ok(())
    }

    async fn destroy(&self, instance: &str) -> anyhow::Result<()> {
        let l = InstanceLayout::new(&self.cfg, instance)?;
        self.stop(instance).await?;
        self.teardown(&l).await;
        Ok(())
    }

    async fn status(&self, instance: &str) -> anyhow::Result<NodeStatus> {
        let l = InstanceLayout::new(&self.cfg, instance)?;
        if !l.dir.exists() {
            return Err(anyhow!("firecracker instance {instance} not found"));
        }
        Ok(if self.running_pid(&l).await.is_some() {
            NodeStatus::Online
        } else {
            NodeStatus::Offline
        })
    }
}

async fn run(prog: &str, args: &[String]) -> anyhow::Result<()> {
    let out = tokio::process::Command::new(prog)
        .args(args)
        .output()
        .await
        .with_context(|| format!("running {prog}"))?;
    if !out.status.success() {
        bail!(
            "{prog} {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

async fn pid_alive(pid: u32) -> bool {
    if Path::new("/proc").join(pid.to_string()).exists() {
        return true;
    }
    if cfg!(target_os = "linux") {
        return false;
    }
    tokio::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .await
        .is_ok_and(|s| s.success())
}

/// CoW clone (reflink on btrfs/xfs, plain sparse copy otherwise).
async fn clone_rootfs(src: &Path, dst: &Path) -> anyhow::Result<()> {
    if !src.is_file() {
        bail!("rootfs template {} not found", src.display());
    }
    let reflink = run(
        "cp",
        &[
            "--reflink=auto".into(),
            "--sparse=always".into(),
            src.display().to_string(),
            dst.display().to_string(),
        ],
    )
    .await;
    if reflink.is_err() {
        tokio::fs::copy(src, dst).await?;
    }
    Ok(())
}

async fn write_private(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    tokio::fs::write(path, bytes).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use turnout_protocol::ids::NodeId;

    fn cfg(jailer: bool) -> FirecrackerConfig {
        let env: HashMap<&str, &str> = [
            ("TURNOUT_FC_KERNEL", "/k/vmlinux"),
            ("TURNOUT_FC_ROOTFS", "/k/rootfs.ext4"),
            ("TURNOUT_FC_USE_JAILER", if jailer { "1" } else { "0" }),
            ("TURNOUT_FC_VCPUS", "4"),
        ]
        .into();
        FirecrackerConfig::from_lookup(
            |k| env.get(k).map(|v| v.to_string()),
            |b| Some(PathBuf::from(format!("/usr/bin/{b}"))),
            Path::new("/home/u/.local/state/turnout"),
        )
        .unwrap()
    }

    #[test]
    fn config_requires_kernel_rootfs_and_binary() {
        assert!(FirecrackerConfig::from_lookup(|_| None, |_| None, Path::new("/h")).is_none());
        let no_bin = FirecrackerConfig::from_lookup(
            |k| (k == "TURNOUT_FC_KERNEL" || k == "TURNOUT_FC_ROOTFS").then(|| "/x".into()),
            |_| None,
            Path::new("/h"),
        );
        assert!(no_bin.is_none());
        let c = cfg(false);
        assert_eq!(c.vcpus, 4);
        assert_eq!(c.mem_mib, 2048);
        assert_eq!(
            c.state_dir,
            PathBuf::from("/home/u/.local/state/turnout/firecracker")
        );
    }

    #[test]
    fn layout_is_deterministic_and_valid() {
        let c = cfg(false);
        let l = InstanceLayout::new(&c, "tc-dev-0a0b0c0d").unwrap();
        assert_eq!(l.tap, "tc0a0b0c0d");
        assert!(l.tap.len() <= 15);
        assert_eq!(l.mac, "06:00:0a:0b:0c:0d");
        assert_eq!(l.host_ip, "172.16.12.53");
        assert_eq!(l.guest_ip, "172.16.12.54");
        assert!(InstanceLayout::new(&c, "../etc").is_err());
        assert!(InstanceLayout::new(&c, "").is_err());
    }

    #[test]
    fn vm_config_and_mmds() {
        let c = cfg(false);
        let l = InstanceLayout::new(&c, "tc-a-00000001").unwrap();
        let v = vm_config(&c, &l, "/k/vmlinux", "/s/rootfs.ext4");
        assert_eq!(v["machine-config"]["vcpu_count"], 4);
        assert_eq!(v["drives"][0]["is_root_device"], true);
        assert_eq!(v["network-interfaces"][0]["host_dev_name"], "tc00000001");
        assert_eq!(v["mmds-config"]["version"], "V2");
        let args = v["boot-source"]["boot_args"].as_str().unwrap();
        assert!(args.contains("ip=172.16.0.6::172.16.0.5:255.255.255.252::eth0:off"));
        assert!(
            !args.contains("tok"),
            "join token must not be on the cmdline"
        );

        let spec = ProvisionSpec {
            child_node_id: NodeId::new(),
            name: "My VM".into(),
            template: None,
            vm: true,
            guest: turnout_protocol::sandboxes::GuestBootstrap {
                hub_url: "http://10.0.0.1:7878".into(),
                hub_endpoint_id: "hub".into(),
                join_token: "tok_1".into(),
                name: "vm".into(),
                git_name: "Turnout".into(),
                git_email: "t@x".into(),
            },
            cpus: None,
            mem_mib: None,
            network: None,
        };
        let m = mmds_document(&spec).unwrap();
        assert_eq!(m["turnout"]["TURNOUT_JOIN_TOKEN"], "tok_1");
        assert_eq!(m["turnout"]["TURNOUT_ISOLATION_TIER"], "sandboxed");
        assert_eq!(m["turnout"]["TURNOUT_GIT_NAME"], "Turnout");
        assert_eq!(m["turnout"]["TURNOUT_GIT_EMAIL"], "t@x");
        assert_eq!(m["latest"]["meta-data"]["local-hostname"], "my-vm");
    }

    #[test]
    fn launch_commands() {
        let c = cfg(false);
        let l = InstanceLayout::new(&c, "tc-a-00000001").unwrap();
        let (prog, args) = launch_command(&c, &l);
        assert_eq!(prog, PathBuf::from("/usr/bin/firecracker"));
        assert_eq!(
            args,
            [
                "--api-sock",
                "/home/u/.local/state/turnout/firecracker/tc-a-00000001/firecracker.sock",
                "--config-file",
                "/home/u/.local/state/turnout/firecracker/tc-a-00000001/vm.json",
                "--metadata",
                "/home/u/.local/state/turnout/firecracker/tc-a-00000001/mmds.json",
            ]
        );

        let c = cfg(true);
        let (prog, args) = launch_command(&c, &l);
        assert_eq!(prog, PathBuf::from("/usr/bin/jailer"));
        let s = args.join(" ");
        assert!(s.starts_with("--id tc-a-00000001 --exec-file /usr/bin/firecracker --uid 10000"));
        assert!(s.contains("--chroot-base-dir /var/lib/turnout/jailer --daemonize -- --api-sock"));
        assert_eq!(
            l.chroot_root(&c),
            PathBuf::from("/var/lib/turnout/jailer/firecracker/tc-a-00000001/root")
        );

        let tap = tap_up_commands(&l);
        assert_eq!(
            tap[0],
            ["tuntap", "add", "dev", "tc00000001", "mode", "tap"]
        );
        assert_eq!(tap[1][2], "172.16.0.5/30");
        assert_eq!(tap_down_command(&l), ["link", "del", "tc00000001"]);
    }

    #[tokio::test]
    async fn graceful_errors_on_unsupported_host() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = cfg(false);
        c.state_dir = dir.path().to_path_buf();
        let p = FirecrackerProvider::new(c);
        assert!(p.status("tc-x-00000001").await.is_err());
        assert!(p.exec("tc-x-00000001", &["true"]).await.is_err());
        p.stop("tc-x-00000001").await.unwrap(); // not running: no-op
        if !cfg!(target_os = "linux") || !Path::new("/dev/kvm").exists() {
            let spec = ProvisionSpec {
                child_node_id: NodeId::new(),
                name: "x".into(),
                template: None,
                vm: true,
                guest: turnout_protocol::sandboxes::GuestBootstrap {
                    hub_url: "http://10.0.0.1:7878".into(),
                    hub_endpoint_id: "h".into(),
                    join_token: "t".into(),
                    name: "vm".into(),
                    git_name: "Turnout".into(),
                    git_email: "t@x".into(),
                },
                cpus: None,
                mem_mib: None,
                network: None,
            };
            let err = p.provision(&spec).await.unwrap_err();
            assert!(err.to_string().contains("KVM") || err.to_string().contains("kvm"));
            assert!(FirecrackerProvider::detect(dir.path()).await.is_err());
        }
    }
}
