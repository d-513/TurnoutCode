//! Tart macOS (and Linux) VM sandboxes on Apple Silicon Macs (`Apple Virtualization.framework`).
//!
//! Configuration (env or `node.toml`, read by [`TartConfig::from_lookup`]):
//!
//! | Var | Meaning |
//! |---|---|
//! | `TURNOUT_TART_BIN` | `tart` executable (default: `tart` on `$PATH`) |
//! | `TURNOUT_TART_CPUS` | default vCPUs per VM (default `4`; overridable from Hub UI) |
//! | `TURNOUT_TART_MEM_MIB` | default RAM in MiB per VM (default `4096`; overridable from Hub UI) |
//! | `TURNOUT_TART_SSH_USER` | guest SSH username for bootstrap (default `"admin"`, Cirrus Labs images) |
//! | `TURNOUT_TART_SSH_PASSWORD` | guest SSH password when no key is set (default `"admin"`) |
//! | `TURNOUT_TART_SSH_KEY` | optional SSH private key path (disables password askpass when set) |
//!
//! Each sandbox is an instant APFS copy-on-write clone (`tart clone <image> <instance>`) booted
//! headlessly via `tart run --no-graphics --dir=turnout-bootstrap:<dir>:ro <instance>`. On macOS
//! guests the host's own `turnoutd` binary is shared read-only over VirtioFS and started as a
//! sandboxed daemon (`turnoutd --host-sandboxes off`), so agents run natively inside the VM.

use super::{Executor, ProvisionSpec, Unavailable, which};
use anyhow::{Context, anyhow, bail};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::process::Command;
use turnout_protocol::{
    model::NodeStatus,
    sandboxes::{
        DEFAULT_TART_IMAGE, GuestBootstrap, SandboxBackendKind, SandboxCapabilities, instance_name,
        sanitize_label,
    },
};

const BOOT_IP_WAIT_SECS: u32 = 90;
const SSH_WAIT_TIMEOUT: Duration = Duration::from_secs(60);
const SSH_POLL_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TartConfig {
    pub tart_bin: PathBuf,
    pub cpus: u32,
    pub mem_mib: u32,
    pub ssh_user: String,
    pub ssh_password: String,
    pub ssh_key: Option<PathBuf>,
    pub state_dir: PathBuf,
}

impl TartConfig {
    pub fn from_lookup(
        get: impl Fn(&str) -> Option<String>,
        find_bin: impl Fn(&str) -> Option<PathBuf>,
        state: &Path,
    ) -> Option<Self> {
        let get = |k: &str| get(k).filter(|v| !v.trim().is_empty());
        let num = |k: &str, d: u32| get(k).and_then(|v| v.parse().ok()).unwrap_or(d);
        let tart_bin = get("TURNOUT_TART_BIN")
            .map(PathBuf::from)
            .or_else(|| find_bin("tart"))?;
        Some(Self {
            tart_bin,
            cpus: num("TURNOUT_TART_CPUS", 4),
            mem_mib: num("TURNOUT_TART_MEM_MIB", 4096),
            ssh_user: get("TURNOUT_TART_SSH_USER").unwrap_or_else(|| "admin".into()),
            ssh_password: get("TURNOUT_TART_SSH_PASSWORD").unwrap_or_else(|| "admin".into()),
            ssh_key: get("TURNOUT_TART_SSH_KEY").map(PathBuf::from),
            state_dir: state.join("tart"),
        })
    }
}

pub struct TartProvider {
    cfg: TartConfig,
}

impl TartProvider {
    pub fn new(cfg: TartConfig) -> Self {
        Self { cfg }
    }

    pub async fn detect(state: &Path) -> Result<Self, Unavailable> {
        if !cfg!(target_os = "macos") {
            return Err(Unavailable::absent(
                "Tart requires macOS on Apple Silicon",
                "Use Incus or Docker/Podman on Linux hosts.",
            ));
        }
        if !cfg!(target_arch = "aarch64") {
            return Err(Unavailable::absent(
                "Tart macOS VMs require Apple Silicon (arm64)",
                "Apple Virtualization.framework only runs macOS guests on Apple Silicon Macs.",
            ));
        }
        let Some(cfg) = TartConfig::from_lookup(crate::config::var_by_env, which, state) else {
            return Err(Unavailable::absent(
                "Tart is not installed",
                "Install it with `brew install cirruslabs/cli/tart` and restart Turnout.",
            ));
        };
        let out = Command::new(&cfg.tart_bin)
            .arg("--version")
            .output()
            .await
            .map_err(|e| {
                Unavailable::broken(
                    format!("`{}` could not be started: {e}", cfg.tart_bin.display()),
                    "Verify Tart is executable (`tart --version`).",
                )
            })?;
        if !out.status.success() {
            return Err(Unavailable::broken(
                format!(
                    "`{} --version` exited with {}",
                    cfg.tart_bin.display(),
                    out.status
                ),
                "Reinstall or update Tart (`brew upgrade cirruslabs/cli/tart`).",
            ));
        }
        Ok(Self::new(cfg))
    }

    fn instance_dir(&self, instance: &str) -> anyhow::Result<PathBuf> {
        validate_instance_id(instance)?;
        Ok(self.cfg.state_dir.join(instance))
    }

    fn bootstrap_dir(&self, instance: &str) -> anyhow::Result<PathBuf> {
        Ok(self.instance_dir(instance)?.join("bootstrap"))
    }

    async fn run_tart(&self, args: &[&str]) -> anyhow::Result<String> {
        let out = Command::new(&self.cfg.tart_bin)
            .args(args)
            .output()
            .await
            .with_context(|| format!("running `tart {}`", args.join(" ")))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            let msg = if !stderr.is_empty() { stderr } else { stdout };
            bail!("`tart {}` failed ({}): {msg}", args.join(" "), out.status);
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }

    async fn spawn_vm(&self, instance: &str) -> anyhow::Result<()> {
        let dir = self.instance_dir(instance)?;
        let bootstrap = self.bootstrap_dir(instance)?;
        tokio::fs::create_dir_all(&bootstrap).await?;
        let log_path = dir.join("tart.log");
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .with_context(|| format!("opening {}", log_path.display()))?;
        let log_err = log.try_clone()?;

        let dir_flag = format!("--dir=turnout-bootstrap:{}:ro", bootstrap.display());
        let mut cmd = Command::new(&self.cfg.tart_bin);
        cmd.args(["run", "--no-graphics", &dir_flag, instance])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::from(log))
            .stderr(std::process::Stdio::from(log_err));
        let mut child = cmd
            .spawn()
            .with_context(|| format!("spawning `tart run {instance}`"))?;
        if let Some(pid) = child.id() {
            let _ = tokio::fs::write(dir.join("vm.pid"), format!("{pid}\n")).await;
        }
        // Reap the background child so exiting VMs never stay as zombies.
        let name = instance.to_owned();
        tokio::spawn(async move {
            let status = child.wait().await;
            tracing::debug!(instance = %name, ?status, "tart run process exited");
        });
        Ok(())
    }

    async fn wait_for_ip(&self, instance: &str) -> anyhow::Result<String> {
        let wait_s = BOOT_IP_WAIT_SECS.to_string();
        let ip = self
            .run_tart(&["ip", "--wait", &wait_s, instance])
            .await
            .with_context(|| format!("waiting for Tart VM `{instance}` IP address"))?;
        let ip = ip
            .lines()
            .last()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow!("`tart ip` returned no address for `{instance}`"))?;
        Ok(ip.to_owned())
    }

    async fn wait_for_ssh(&self, ip: &str) -> anyhow::Result<()> {
        let deadline = tokio::time::Instant::now() + SSH_WAIT_TIMEOUT;
        let addr = format!("{ip}:22");
        while tokio::time::Instant::now() < deadline {
            if tokio::time::timeout(
                Duration::from_secs(2),
                tokio::net::TcpStream::connect(&addr),
            )
            .await
            .is_ok_and(|r| r.is_ok())
            {
                return Ok(());
            }
            tokio::time::sleep(SSH_POLL_INTERVAL).await;
        }
        bail!("timed out waiting for SSH on Tart VM at {addr}")
    }

    async fn run_ssh(&self, instance: &str, ip: &str, remote_cmd: &str) -> anyhow::Result<()> {
        let target = format!("{}@{ip}", self.cfg.ssh_user);
        let mut cmd = Command::new("ssh");
        cmd.args([
            "-o",
            "StrictHostKeyChecking=no",
            "-o",
            "UserKnownHostsFile=/dev/null",
            "-o",
            "ConnectTimeout=10",
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "LogLevel=ERROR",
        ]);
        let mut askpass_path: Option<PathBuf> = None;
        if let Some(key) = &self.cfg.ssh_key {
            cmd.arg("-i")
                .arg(key)
                .args(["-o", "BatchMode=yes", "-o", "PubkeyAuthentication=yes"]);
        } else {
            // Avoid external `sshpass`: use OpenSSH's built-in SSH_ASKPASS mechanism.
            let dir = self.instance_dir(instance)?;
            let script = dir.join(format!("askpass-{}.sh", std::process::id()));
            let body = format!(
                "#!/bin/sh\nprintf '%s\\n' {}\n",
                shell_quote(&self.cfg.ssh_password)
            );
            tokio::fs::write(&script, body).await?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                tokio::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).await?;
            }
            cmd.env("SSH_ASKPASS", &script)
                .env("SSH_ASKPASS_REQUIRE", "force")
                .env("DISPLAY", ":0")
                .args([
                    "-o",
                    "PreferredAuthentications=password,keyboard-interactive,publickey",
                ]);
            askpass_path = Some(script);
        }
        cmd.stdin(std::process::Stdio::null())
            .arg(&target)
            .arg(remote_cmd);
        let out = cmd
            .output()
            .await
            .with_context(|| format!("running SSH bootstrap against {target}"))?;
        if let Some(p) = askpass_path {
            let _ = tokio::fs::remove_file(p).await;
        }
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            bail!(
                "Tart guest bootstrap over SSH failed ({}): {stderr}{}",
                out.status,
                if stdout.is_empty() {
                    String::new()
                } else {
                    format!(" | stdout: {stdout}")
                }
            );
        }
        Ok(())
    }

    async fn stage_host_daemon(&self, bootstrap: &Path) {
        // On macOS Apple Silicon hosts, the running `turnoutd` executable can run directly inside
        // macOS Apple Silicon Tart VMs via VirtioFS without requiring a separate guest download.
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let is_daemon = exe
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == "turnoutd");
        let src = if is_daemon {
            Some(exe)
        } else {
            let sibling = exe.with_file_name("turnoutd");
            sibling.is_file().then_some(sibling)
        };
        let Some(src) = src else {
            return;
        };
        let dst = bootstrap.join("turnoutd");
        let _ = tokio::fs::remove_file(&dst).await;
        if tokio::fs::copy(&src, &dst).await.is_ok() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ =
                    tokio::fs::set_permissions(&dst, std::fs::Permissions::from_mode(0o755)).await;
            }
        }
    }

    async fn cleanup_failed(&self, instance: &str) {
        let _ = self.run_tart(&["stop", instance]).await;
        let _ = self.run_tart(&["delete", instance]).await;
        if let Ok(dir) = self.instance_dir(instance) {
            let _ = tokio::fs::remove_dir_all(dir).await;
        }
    }
}

#[async_trait::async_trait]
impl Executor for TartProvider {
    fn kind(&self) -> SandboxBackendKind {
        SandboxBackendKind::Tart
    }

    fn capabilities(&self) -> SandboxCapabilities {
        SandboxCapabilities {
            containers: false,
            vms: true,
        }
    }

    fn detail(&self) -> String {
        format!(
            "{} (default: {DEFAULT_TART_IMAGE})",
            self.cfg.tart_bin.display()
        )
    }

    async fn provision(&self, spec: &ProvisionSpec) -> anyhow::Result<String> {
        if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            bail!("Tart sandbox VMs require macOS on Apple Silicon");
        }
        let instance = instance_name(&spec.name, spec.child_node_id);
        validate_instance_id(&instance)?;

        let image = spec
            .template
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_TART_IMAGE);
        if image.starts_with('-')
            || image
                .bytes()
                .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
        {
            anyhow::bail!("invalid Tart image reference `{image}`");
        }
        let cpus = spec.cpus.unwrap_or(self.cfg.cpus).max(1);
        let mem_mib = spec.mem_mib.unwrap_or(self.cfg.mem_mib).max(512);

        self.run_tart(&["clone", "--", image, &instance]).await?;

        let init = async {
            let cpu_s = cpus.to_string();
            let mem_s = mem_mib.to_string();
            self.run_tart(&["set", &instance, "--cpu", &cpu_s, "--memory", &mem_s])
                .await?;

            let bootstrap = self.bootstrap_dir(&instance)?;
            tokio::fs::create_dir_all(&bootstrap).await?;
            self.stage_host_daemon(&bootstrap).await;

            // Boot the VM headlessly with the read-only VirtioFS bootstrap mount.
            self.spawn_vm(&instance).await?;

            // Wait for the VM's vmnet IP so we can rewrite loopback Hub URLs to the host gateway.
            let ip = self.wait_for_ip(&instance).await?;
            let mut guest = spec.guest.clone();
            guest.hub_url = rewrite_loopback_hub_url(&guest.hub_url, &ip);

            let env_body = guest_env_file(&guest).map_err(anyhow::Error::msg)?;
            tokio::fs::write(bootstrap.join("turnoutd.env"), env_body).await?;
            let script = guest_bootstrap_script(&guest);
            let script_path = bootstrap.join("bootstrap.sh");
            tokio::fs::write(&script_path, script).await?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                tokio::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755))
                    .await?;
            }

            self.wait_for_ssh(&ip).await?;
            self.run_ssh(
                &instance,
                &ip,
                "sh '/Volumes/My Shared Files/turnout-bootstrap/bootstrap.sh' || \
                 sh /mnt/shared/turnout-bootstrap/bootstrap.sh",
            )
            .await?;
            Ok::<(), anyhow::Error>(())
        };

        if let Err(e) = init.await {
            self.cleanup_failed(&instance).await;
            return Err(e);
        }
        Ok(instance)
    }

    async fn start(&self, instance: &str) -> anyhow::Result<()> {
        validate_instance_id(instance)?;
        if matches!(self.status(instance).await, Ok(NodeStatus::Online)) {
            return Ok(());
        }
        self.spawn_vm(instance).await?;
        Ok(())
    }

    async fn stop(&self, instance: &str) -> anyhow::Result<()> {
        validate_instance_id(instance)?;
        if let Err(e) = self.run_tart(&["stop", instance]).await {
            tracing::debug!(%instance, error = %e, "tart stop returned error (may already be stopped)");
        }
        Ok(())
    }

    async fn destroy(&self, instance: &str) -> anyhow::Result<()> {
        validate_instance_id(instance)?;
        let _ = self.run_tart(&["stop", instance]).await;
        if let Err(e) = self.run_tart(&["delete", instance]).await {
            tracing::debug!(%instance, error = %e, "tart delete returned error");
        }
        if let Ok(dir) = self.instance_dir(instance) {
            let _ = tokio::fs::remove_dir_all(dir).await;
        }
        Ok(())
    }

    async fn status(&self, instance: &str) -> anyhow::Result<NodeStatus> {
        validate_instance_id(instance)?;
        let out = self.run_tart(&["list", "--format", "json"]).await?;
        parse_list_status(&out, instance)
    }
}

pub fn validate_instance_id(id: &str) -> anyhow::Result<()> {
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        bail!("invalid tart instance id {id:?}");
    }
    Ok(())
}

/// Parse `tart list --format json` output for `instance`.
pub fn parse_list_status(json: &str, instance: &str) -> anyhow::Result<NodeStatus> {
    let entries: Vec<serde_json::Value> =
        serde_json::from_str(json).context("parsing `tart list --format json`")?;
    let entry = entries
        .into_iter()
        .find(|v| v.get("Name").and_then(|n| n.as_str()) == Some(instance))
        .ok_or_else(|| anyhow!("tart VM `{instance}` not found"))?;
    let state = entry
        .get("State")
        .and_then(|s| s.as_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match state.as_str() {
        "running" => Ok(NodeStatus::Online),
        "stopped" | "suspended" => Ok(NodeStatus::Offline),
        other => bail!("unexpected tart VM `{instance}` state `{other}`"),
    }
}

/// Rewrite a loopback Hub URL (`http://127.0.0.1:7878` or `http://localhost:7878`) to the host's
/// Apple `vmnet` shared-network gateway IP (`<a.b.c>.1` derived from the guest's IPv4 address).
pub fn rewrite_loopback_hub_url(hub_url: &str, vm_ip: &str) -> String {
    let Ok(ip) = vm_ip.trim().parse::<Ipv4Addr>() else {
        return hub_url.to_owned();
    };
    let [a, b, c, _] = ip.octets();
    let gw = Ipv4Addr::new(a, b, c, 1).to_string();
    let Some((scheme, rest)) = hub_url.split_once("://") else {
        return hub_url.to_owned();
    };
    let (authority, tail) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let (host, port) = if let Some(after) = authority.strip_prefix("[::1]") {
        ("[::1]", after)
    } else if let Some((h, _p)) = authority.rsplit_once(':') {
        (h, &authority[h.len()..])
    } else {
        (authority, "")
    };
    if matches!(
        host.to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "[::1]" | "0.0.0.0"
    ) {
        format!("{scheme}://{gw}{port}{tail}")
    } else {
        hub_url.to_owned()
    }
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Guest environment file for macOS / Linux Tart VMs (uses `$HOME/.turnout-sandbox` instead of
/// root-only `/var/lib/turnout` so standard non-root macOS VM users like `admin` need no `sudo`).
pub fn guest_env_file(guest: &GuestBootstrap) -> Result<String, String> {
    // Validate characters using the shared protocol validator first.
    let _ = guest.env_vars()?;
    let name = sanitize_label(&guest.name);
    let node_name = if name.is_empty() {
        "sandbox".to_owned()
    } else {
        name
    };
    let vars = [
        ("TURNOUT_HUB_ENDPOINT_ID", guest.hub_endpoint_id.as_str()),
        ("TURNOUT_HUB_URL", guest.hub_url.trim_end_matches('/')),
        ("TURNOUT_JOIN_TOKEN", guest.join_token.as_str()),
        ("TURNOUT_ISOLATION_TIER", "sandboxed"),
        ("TURNOUT_NODE_NAME", node_name.as_str()),
    ];
    Ok(vars.iter().map(|(k, v)| format!("{k}={v}\n")).collect())
}

/// POSIX shell snippet resolving a baked `turnoutd` binary into `$TURNOUTD_BIN` before falling
/// back to copying from the VirtioFS share or downloading from the Hub:
/// 1. `/etc/turnout/baked-daemon` (first non-empty, non-`#` comment line if executable)
/// 2. `$SANDBOX_HOME/baked-daemon` (`$HOME/.turnout-sandbox/baked-daemon`)
/// 3. `command -v turnoutd` on `$PATH` (including `/opt/homebrew/bin` and `/usr/local/bin`)
/// 4. `/opt/turnout/turnoutd`
const RESOLVE_BAKED_DAEMON_SNIPPET: &str = r##"TURNOUTD_BIN=""
for marker in /etc/turnout/baked-daemon "$SANDBOX_HOME/baked-daemon"; do
  if [ -z "$TURNOUTD_BIN" ] && [ -f "$marker" ]; then
    baked_path="$(awk '{ sub(/\r$/, ""); sub(/^[ \t]+/, ""); sub(/[ \t]+$/, ""); if ($0 != "" && substr($0, 1, 1) != "#") { print; exit } }' "$marker" 2>/dev/null || true)"
    if [ -n "$baked_path" ] && [ -x "$baked_path" ]; then
      TURNOUTD_BIN="$baked_path"
    fi
  fi
done
if [ -z "$TURNOUTD_BIN" ]; then
  PATH="$PATH:/opt/homebrew/bin:/usr/local/bin"
  if command -v turnoutd >/dev/null 2>&1; then
    TURNOUTD_BIN="$(command -v turnoutd)"
  fi
fi
if [ -z "$TURNOUTD_BIN" ] && [ -x /opt/turnout/turnoutd ]; then
  TURNOUTD_BIN="/opt/turnout/turnoutd"
fi"##;

/// Bootstrap script executed inside the Tart VM over SSH once booted.
pub fn guest_bootstrap_script(guest: &GuestBootstrap) -> String {
    let git_name = shell_quote(&guest.git_name);
    let git_email = shell_quote(&guest.git_email);
    let dotfiles =
        turnout_protocol::sandboxes::dotfiles_snippet(guest.dotfiles_repo.as_deref(), "$HOME");
    format!(
        r#"#!/bin/sh
set -e
SHARE=""
for d in "/Volumes/My Shared Files/turnout-bootstrap" "/mnt/shared/turnout-bootstrap"; do
  if [ -d "$d" ]; then SHARE="$d"; break; fi
done
if [ -z "$SHARE" ]; then
  echo "turnout-bootstrap VirtioFS mount not found" >&2
  exit 1
fi

SANDBOX_HOME="$HOME/.turnout-sandbox"
BIN_DIR="$HOME/.local/bin"
mkdir -p "$SANDBOX_HOME/run" "$SANDBOX_HOME/code" "$BIN_DIR"

cp "$SHARE/turnoutd.env" "$SANDBOX_HOME/turnoutd.env"
chmod 600 "$SANDBOX_HOME/turnoutd.env"
set -a
. "$SANDBOX_HOME/turnoutd.env"
export TURNOUT_HOME="$SANDBOX_HOME"
export TURNOUT_RUNTIME_DIR="$SANDBOX_HOME/run"
export TURNOUT_CODE_ROOT="$SANDBOX_HOME/code"
set +a

if command -v git >/dev/null 2>&1; then
  git config --global user.name {git_name}
  git config --global user.email {git_email}
  git config --global init.defaultBranch main
fi
{dotfiles}

{RESOLVE_BAKED_DAEMON_SNIPPET}

if [ -z "$TURNOUTD_BIN" ]; then
  if [ "$(uname -s)" = "Darwin" ] && [ -x "$SHARE/turnoutd" ]; then
    cp "$SHARE/turnoutd" "$BIN_DIR/turnoutd"
    chmod 755 "$BIN_DIR/turnoutd"
    TURNOUTD_BIN="$BIN_DIR/turnoutd"
  else
    TMPDIR_DL="$(mktemp -d)"
    trap 'rm -rf "$TMPDIR_DL"' EXIT
    curl -fsSL --connect-timeout 5 --max-time 60 --retry 3 \
      -H "Authorization: Bearer $TURNOUT_JOIN_TOKEN" \
      -o "$TMPDIR_DL/turnoutd.tar" "$TURNOUT_HUB_URL/api/v1/guest/turnoutd?arch=$(uname -m)"
    mkdir -p "$SANDBOX_HOME/opt"
    tar -xf "$TMPDIR_DL/turnoutd.tar" -C "$SANDBOX_HOME/opt"
    ln -sf "$SANDBOX_HOME/opt/turnoutd" "$BIN_DIR/turnoutd"
    TURNOUTD_BIN="$BIN_DIR/turnoutd"
  fi
fi

if [ "$(uname -s)" = "Darwin" ]; then
  PLIST_DIR="$HOME/Library/LaunchAgents"
  PLIST="$PLIST_DIR/dev.turnout.sandbox.plist"
  mkdir -p "$PLIST_DIR"
  cat > "$PLIST" <<PLIST_EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>dev.turnout.sandbox</string>
  <key>ProgramArguments</key>
  <array>
    <string>/bin/sh</string>
    <string>-c</string>
    <string>set -a; . "$SANDBOX_HOME/turnoutd.env"; export TURNOUT_HOME="$SANDBOX_HOME" TURNOUT_RUNTIME_DIR="$SANDBOX_HOME/run" TURNOUT_CODE_ROOT="$SANDBOX_HOME/code" PATH="$BIN_DIR:/opt/turnout:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"; set +a; exec "$TURNOUTD_BIN" --host-sandboxes off</string>
  </array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>StandardOutPath</key><string>$SANDBOX_HOME/turnoutd.log</string>
  <key>StandardErrorPath</key><string>$SANDBOX_HOME/turnoutd.log</string>
</dict>
</plist>
PLIST_EOF
  UID_NUM="$(id -u)"
  launchctl bootout "gui/$UID_NUM/dev.turnout.sandbox" 2>/dev/null || true
  if ! launchctl bootstrap "gui/$UID_NUM" "$PLIST" 2>/dev/null; then
    nohup /bin/sh -c 'set -a; . "'"$SANDBOX_HOME"'/turnoutd.env"; export TURNOUT_HOME="'"$SANDBOX_HOME"'" TURNOUT_RUNTIME_DIR="'"$SANDBOX_HOME"'/run" TURNOUT_CODE_ROOT="'"$SANDBOX_HOME"'/code" PATH="'"$BIN_DIR"':/opt/turnout:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"; set +a; exec "'"$TURNOUTD_BIN"'" --host-sandboxes off' >"$SANDBOX_HOME/turnoutd.log" 2>&1 </dev/null &
  fi
else
  nohup "$TURNOUTD_BIN" --host-sandboxes off >"$SANDBOX_HOME/turnoutd.log" 2>&1 </dev/null &
fi
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use turnout_protocol::ids::NodeId;

    fn sample_guest() -> GuestBootstrap {
        GuestBootstrap {
            hub_url: "http://127.0.0.1:7878".into(),
            hub_endpoint_id: "ep123".into(),
            join_token: "jt_abc123".into(),
            name: "my-mac-vm".into(),
            git_name: "Ada O'Neil".into(),
            git_email: "ada@example.com".into(),
            dotfiles_repo: None,
        }
    }

    #[test]
    fn config_lookup_uses_defaults_and_overrides() {
        assert!(TartConfig::from_lookup(|_| None, |_| None, Path::new("/s")).is_none());

        let env: HashMap<&str, &str> = [
            ("TURNOUT_TART_CPUS", "6"),
            ("TURNOUT_TART_MEM_MIB", "8192"),
            ("TURNOUT_TART_SSH_USER", "dev"),
            ("TURNOUT_TART_SSH_KEY", "/tmp/id_ed25519"),
        ]
        .into();
        let cfg = TartConfig::from_lookup(
            |k| env.get(k).map(|s| (*s).to_owned()),
            |b| Some(PathBuf::from(format!("/opt/homebrew/bin/{b}"))),
            Path::new("/state"),
        )
        .unwrap();
        assert_eq!(cfg.tart_bin, PathBuf::from("/opt/homebrew/bin/tart"));
        assert_eq!(cfg.cpus, 6);
        assert_eq!(cfg.mem_mib, 8192);
        assert_eq!(cfg.ssh_user, "dev");
        assert_eq!(cfg.ssh_key, Some(PathBuf::from("/tmp/id_ed25519")));
        assert_eq!(cfg.state_dir, PathBuf::from("/state/tart"));
    }

    #[test]
    fn parse_list_status_handles_running_stopped_and_missing() {
        let json = r#"[
            {"Name": "turnout-app-1234", "State": "running", "Source": "local"},
            {"Name": "turnout-old-5678", "State": "stopped", "Source": "local"},
            {"Name": "turnout-nap-9999", "State": "suspended", "Source": "local"}
        ]"#;
        assert_eq!(
            parse_list_status(json, "turnout-app-1234").unwrap(),
            NodeStatus::Online
        );
        assert_eq!(
            parse_list_status(json, "turnout-old-5678").unwrap(),
            NodeStatus::Offline
        );
        assert_eq!(
            parse_list_status(json, "turnout-nap-9999").unwrap(),
            NodeStatus::Offline
        );
        assert!(parse_list_status(json, "nonexistent").is_err());
    }

    #[test]
    fn rewrites_loopback_hub_url_to_vmnet_gateway() {
        assert_eq!(
            rewrite_loopback_hub_url("http://127.0.0.1:7878", "192.168.64.5"),
            "http://192.168.64.1:7878"
        );
        assert_eq!(
            rewrite_loopback_hub_url("http://localhost:7878/sub", "192.168.64.12"),
            "http://192.168.64.1:7878/sub"
        );
        assert_eq!(
            rewrite_loopback_hub_url("http://[::1]:7878", "192.168.64.2"),
            "http://192.168.64.1:7878"
        );
        // Non-loopback URLs stay untouched.
        assert_eq!(
            rewrite_loopback_hub_url("https://hub.example.com", "192.168.64.5"),
            "https://hub.example.com"
        );
    }

    #[test]
    fn bootstrap_script_and_env_are_well_formed() {
        let g = sample_guest();
        let env = guest_env_file(&g).unwrap();
        assert!(env.contains("TURNOUT_JOIN_TOKEN=jt_abc123\n"));
        assert!(env.contains("TURNOUT_ISOLATION_TIER=sandboxed\n"));
        assert!(env.contains("TURNOUT_NODE_NAME=my-mac-vm\n"));

        let script = guest_bootstrap_script(&g);
        assert!(script.contains("turnout-bootstrap"));
        assert!(script.contains("dev.turnout.sandbox.plist"));
        assert!(script.contains("'Ada O'\\''Neil'"));
        assert!(script.contains("--host-sandboxes off"));
        assert!(script.contains("exec \"$TURNOUTD_BIN\" --host-sandboxes off"));

        let syntax = std::process::Command::new("sh")
            .args(["-n", "-c", &script])
            .output()
            .unwrap();
        assert!(
            syntax.status.success(),
            "{}",
            String::from_utf8_lossy(&syntax.stderr)
        );
    }

    #[test]
    fn baked_marker_precedence() {
        let script = guest_bootstrap_script(&sample_guest());
        let etc_marker = script.find("/etc/turnout/baked-daemon").unwrap();
        let home_marker = script.find("$SANDBOX_HOME/baked-daemon").unwrap();
        let path_check = script.find("command -v turnoutd").unwrap();
        let opt_check = script.find("/opt/turnout/turnoutd").unwrap();
        let share_copy = script.find("cp \"$SHARE/turnoutd\"").unwrap();
        let hub_download = script.find("api/v1/guest/turnoutd").unwrap();
        assert!(etc_marker < home_marker);
        assert!(home_marker < path_check);
        assert!(path_check < opt_check);
        assert!(opt_check < share_copy);
        assert!(share_copy < hub_download);

        // Run the baked-daemon resolution snippet in a temporary sandbox home.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let tmp = tempfile::tempdir().unwrap();
            let sandbox_home = tmp.path().join("sandbox");
            let path_bin_dir = tmp.path().join("bin");
            std::fs::create_dir_all(&sandbox_home).unwrap();
            std::fs::create_dir_all(&path_bin_dir).unwrap();

            let baked_bin = tmp.path().join("baked-turnoutd");
            std::fs::write(&baked_bin, "#!/bin/sh\nexit 0\n").unwrap();
            std::fs::set_permissions(&baked_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

            let path_bin = path_bin_dir.join("turnoutd");
            std::fs::write(&path_bin, "#!/bin/sh\nexit 0\n").unwrap();
            std::fs::set_permissions(&path_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

            let marker = sandbox_home.join("baked-daemon");
            std::fs::write(
                &marker,
                format!(
                    "\n  # baked image marker\n\n  {}  \n# trailing\n",
                    baked_bin.display()
                ),
            )
            .unwrap();

            let run_snippet = |extra_path: &Path| {
                let probe = format!(
                    "SANDBOX_HOME={}\n{RESOLVE_BAKED_DAEMON_SNIPPET}\nprintf '%s' \"$TURNOUTD_BIN\"\n",
                    shell_quote(&sandbox_home.display().to_string()),
                );
                let base_path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into());
                let out = std::process::Command::new("sh")
                    .args(["-c", &probe])
                    .env("PATH", format!("{}:{base_path}", extra_path.display()))
                    .output()
                    .unwrap();
                assert!(
                    out.status.success(),
                    "{}",
                    String::from_utf8_lossy(&out.stderr)
                );
                String::from_utf8_lossy(&out.stdout).into_owned()
            };

            // Skip if host happens to have /etc/turnout/baked-daemon.
            if !Path::new("/etc/turnout/baked-daemon").exists() {
                assert_eq!(run_snippet(&path_bin_dir), baked_bin.display().to_string());

                // Non-executable path in marker falls through to PATH.
                std::fs::write(&marker, "# comment\n/nonexistent/turnoutd\n").unwrap();
                assert_eq!(run_snippet(&path_bin_dir), path_bin.display().to_string());
            }
        }
    }

    #[test]
    fn rejects_invalid_instance_ids() {
        assert!(validate_instance_id("turnout-app-1a2b3c4d").is_ok());
        assert!(validate_instance_id("").is_err());
        assert!(validate_instance_id("../evil").is_err());
        assert!(validate_instance_id("bad name").is_err());
    }

    #[tokio::test]
    async fn stop_and_destroy_handle_missing_binary_gracefully() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = TartConfig {
            tart_bin: PathBuf::from("/nonexistent/tart-bin"),
            cpus: 4,
            mem_mib: 4096,
            ssh_user: "admin".into(),
            ssh_password: "admin".into(),
            ssh_key: None,
            state_dir: dir.path().join("tart"),
        };
        let p = TartProvider::new(cfg);
        assert_eq!(p.kind(), SandboxBackendKind::Tart);
        assert!(p.capabilities().vms && !p.capabilities().containers);
        p.stop("turnout-test-1234").await.unwrap();
        p.destroy("turnout-test-1234").await.unwrap();
        assert!(p.status("turnout-test-1234").await.is_err());
        let spec = ProvisionSpec {
            child_node_id: NodeId::new(),
            name: "test".into(),
            template: None,
            vm: true,
            guest: sample_guest(),
            cpus: None,
            mem_mib: None,
            network: None,
            runtime: None,
        };
        assert!(p.provision(&spec).await.is_err());
    }
}
