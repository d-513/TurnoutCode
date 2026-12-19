//! Guest bootstrap, the same for every backend: the guest gets an env file (Hub URL, one-time
//! join token, …), a systemd unit and [`bootstrap_script`], which installs git and an agent and
//! fetches `turnoutd` from `GET /api/v1/guest/turnoutd?arch=` ([`daemon_tar`]), authorized by the
//! join token it is about to use.
//!
//! The download is a tar: `bin/turnoutd`, a launcher `turnoutd`, and, for a binary that isn't
//! static (always on NixOS), its loader and libraries under `lib/`, so it runs on any distro.

use anyhow::{Context, bail};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
    time::SystemTime,
};
use turnout_protocol::sandboxes::{GUEST_ARCHES, GUEST_ENV_FILE};

/// Where the guest unpacks the download.
pub const GUEST_DIR: &str = "/opt/turnout";
pub const GUEST_UNIT: &str = "/etc/systemd/system/turnoutd.service";
pub const GUEST_SCRIPT: &str = "/etc/turnout/bootstrap.sh";

pub fn systemd_unit() -> String {
    format!(
        "[Unit]\n\
         Description=Turnout node daemon (sandbox)\n\
         Wants=network-online.target\n\
         After=network-online.target\n\
         \n\
         [Service]\n\
         Environment=HOME=/root IS_SANDBOX=1\n\
         EnvironmentFile={GUEST_ENV_FILE}\n\
         ExecStart=/usr/local/bin/turnoutd --no-executor\n\
         RuntimeDirectory=turnout\n\
         RuntimeDirectoryMode=0700\n\
         Restart=always\n\
         RestartSec=3\n\
         \n\
         [Install]\n\
         WantedBy=multi-user.target\n"
    )
}

/// Run as root in the guest after the env file and the unit are in place. Skips whatever a
/// pre-baked image already has.
pub fn bootstrap_script(git_name: &str, git_email: &str) -> String {
    let q = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    format!(
        r#"set -e
export DEBIAN_FRONTEND=noninteractive HOME=/root
set -a; . {GUEST_ENV_FILE}; set +a
has() {{ command -v "$1" >/dev/null 2>&1; }}
has_claude() {{ has claude-agent-acp || has claude-code-acp; }}
for i in $(seq 60); do getent hosts deb.debian.org >/dev/null 2>&1 && break; sleep 1; done
if ! has git || ! has curl || ! has tar || {{ ! has rg && ! has_claude; }}; then
  has apt-get || {{ echo "no apt-get here: use a Debian/Ubuntu image, or bake in git, curl and an agent" >&2; exit 1; }}
  apt-get update -qq
  apt-get install -y -qq --no-install-recommends git ca-certificates curl tar ripgrep procps >/dev/null
fi
# The agent's browser (docs/Browser.md); best effort, the tools just aren't offered without it.
if ! has chromium && ! has chrome-headless-shell && has apt-get; then
  {{ apt-get update -qq && apt-get install -y -qq --no-install-recommends chromium; }} >/dev/null 2>&1 || echo "chromium not installed: no browser tools here" >&2
fi
# turnoutd from the Hub, with the join token this guest is about to use.
rm -rf {GUEST_DIR}.new && mkdir -p {GUEST_DIR}.new
curl -fsSL --retry 5 --retry-all-errors -H "Authorization: Bearer $TURNOUT_JOIN_TOKEN" \
  "$TURNOUT_HUB_URL/api/v1/guest/turnoutd?arch=$(uname -m)" | tar -x -C {GUEST_DIR}.new
rm -rf {GUEST_DIR} && mv {GUEST_DIR}.new {GUEST_DIR}
ln -sf {GUEST_DIR}/turnoutd /usr/local/bin/turnoutd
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
  {{ curl -fsSL --retry 3 --max-time 60 -o "$tmp/install.sh" https://antigravity.google/cli/install.sh &&
    timeout 300 bash "$tmp/install.sh" --dir /usr/local/bin >/dev/null 2>&1; }} ||
    echo "Antigravity could not be installed" >&2
  rm -rf "$tmp"
fi
git config --file /root/.gitconfig user.name {name}
git config --file /root/.gitconfig user.email {email}
systemctl daemon-reload
systemctl enable --now turnoutd.service
"#,
        name = q(git_name),
        email = q(git_email),
    )
}

/// Commits made in sandboxes carry the Hub user's Git identity, else "Turnout".
pub async fn git_identity() -> (String, String) {
    let get = |key: &'static str| async move {
        let out = tokio::process::Command::new("git")
            .args(["config", "--global", key])
            .output()
            .await
            .ok()?;
        let v = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        (!v.is_empty()).then_some(v)
    };
    (
        get("user.name").await.unwrap_or_else(|| "Turnout".into()),
        get("user.email")
            .await
            .unwrap_or_else(|| "turnout@localhost".into()),
    )
}

/// The `turnoutd` binary for `arch`, and whether it needs its libraries bundled.
pub fn locate(dir: Option<&Path>, arch: &str) -> anyhow::Result<(PathBuf, bool)> {
    if !GUEST_ARCHES.contains(&arch) {
        bail!("no turnoutd for `{arch}`: only {}", GUEST_ARCHES.join(", "));
    }
    if let Some(dir) = dir {
        for p in [
            dir.join(arch).join("turnoutd"),
            dir.join(format!("turnoutd-{arch}")),
        ] {
            if p.is_file() {
                return Ok((p, false));
            }
        }
    }
    if arch == std::env::consts::ARCH {
        let exe = std::env::current_exe()?;
        let mut candidates = vec![exe.with_file_name("turnoutd")];
        // Tests run from `target/<profile>/deps/`.
        if let Some(up) = exe.parent().and_then(Path::parent) {
            candidates.push(up.join("turnoutd"));
        }
        if let Some(p) = candidates.into_iter().find(|p| p.is_file()) {
            return Ok((p, true));
        }
    }
    bail!(
        "the Hub has no turnoutd for {arch}: put one at TURNOUT_GUEST_DAEMON_DIR/{arch}/turnoutd \
         (or build turnoutd next to the Hub for its own arch)"
    )
}

/// Files of the bundle: (host path, path in the tar).
#[derive(Debug, PartialEq)]
pub struct Bundle {
    pub files: Vec<(PathBuf, String)>,
    pub launcher: String,
}

pub(crate) fn bundle_from(daemon: &Path, ldd: &str) -> Bundle {
    let mut files = vec![(daemon.to_path_buf(), "bin/turnoutd".to_owned())];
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
        if name.starts_with("ld-") || name.starts_with("ld.") {
            loader = Some(format!("{GUEST_DIR}/lib/{name}"));
        }
        files.push((PathBuf::from(path), format!("lib/{name}")));
    }
    let bin = format!("{GUEST_DIR}/bin/turnoutd");
    let launcher = match loader {
        Some(ld) => {
            format!("#!/bin/sh\nexec {ld} --library-path {GUEST_DIR}/lib {bin} \"$@\"\n")
        }
        None => format!("#!/bin/sh\nexec {bin} \"$@\"\n"),
    };
    Bundle { files, launcher }
}

async fn bundle(daemon: &Path, with_libs: bool) -> anyhow::Result<Bundle> {
    if !with_libs {
        return Ok(bundle_from(daemon, ""));
    }
    // What `ldd` does: ask the loader to list libraries instead of running the program.
    let out = tokio::process::Command::new(daemon)
        .env("LD_TRACE_LOADED_OBJECTS", "1")
        .arg("--version")
        .output()
        .await
        .with_context(|| format!("inspecting {}", daemon.display()))?;
    Ok(bundle_from(daemon, &String::from_utf8_lossy(&out.stdout)))
}

type Cached = (PathBuf, SystemTime, std::sync::Arc<Vec<u8>>);
static CACHE: Mutex<Vec<Cached>> = Mutex::new(Vec::new());

/// The tar for `arch` (cached until the binary changes).
pub async fn daemon_tar(dir: Option<&Path>, arch: &str) -> anyhow::Result<std::sync::Arc<Vec<u8>>> {
    let (bin, with_libs) = locate(dir, arch)?;
    let mtime = std::fs::metadata(&bin)?.modified()?;
    if let Some((_, _, tar)) = CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(p, m, _)| *p == bin && *m == mtime)
    {
        return Ok(tar.clone());
    }
    let b = bundle(&bin, with_libs).await?;
    let mut tar = Vec::new();
    for (src, dst) in &b.files {
        let data = tokio::fs::read(src)
            .await
            .with_context(|| format!("reading {}", src.display()))?;
        tar_entry(&mut tar, dst, 0o755, &data)?;
    }
    tar_entry(&mut tar, "turnoutd", 0o755, b.launcher.as_bytes())?;
    tar.extend_from_slice(&[0u8; 1024]);
    let tar = std::sync::Arc::new(tar);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|(p, _, _)| *p != bin);
    cache.push((bin, mtime, tar.clone()));
    Ok(tar)
}

/// One ustar entry (regular file).
fn tar_entry(out: &mut Vec<u8>, name: &str, mode: u32, data: &[u8]) -> anyhow::Result<()> {
    if name.len() >= 100 {
        bail!("tar name too long: {name}");
    }
    let mut h = [0u8; 512];
    let put = |h: &mut [u8; 512], at: usize, len: usize, s: &[u8]| {
        h[at..at + s.len().min(len)].copy_from_slice(&s[..s.len().min(len)]);
    };
    put(&mut h, 0, 100, name.as_bytes());
    put(&mut h, 100, 8, format!("{mode:07o}\0").as_bytes());
    put(&mut h, 108, 8, b"0000000\0");
    put(&mut h, 116, 8, b"0000000\0");
    put(&mut h, 124, 12, format!("{:011o}\0", data.len()).as_bytes());
    put(&mut h, 136, 12, b"00000000000\0");
    put(&mut h, 148, 8, b"        ");
    h[156] = b'0';
    put(&mut h, 257, 6, b"ustar\0");
    put(&mut h, 263, 2, b"00");
    let sum: u32 = h.iter().map(|&b| b as u32).sum();
    put(&mut h, 148, 8, format!("{sum:06o}\0 ").as_bytes());
    out.extend_from_slice(&h);
    out.extend_from_slice(data);
    let pad = (512 - data.len() % 512) % 512;
    out.extend(std::iter::repeat_n(0u8, pad));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_parses_loader_output() {
        let ldd = "\tlinux-vdso.so.1 (0x00007f)\n\
            \tlibgcc_s.so.1 => /nix/store/a/lib/libgcc_s.so.1 (0x00007f)\n\
            \tlibgone.so => not found\n\
            \t/lib64/ld-linux-x86-64.so.2 => /nix/store/b/lib/ld-linux-x86-64.so.2 (0x0)\n";
        let b = bundle_from(Path::new("/x/turnoutd"), ldd);
        let dst: Vec<&str> = b.files.iter().map(|(_, d)| d.as_str()).collect();
        assert_eq!(
            dst,
            [
                "bin/turnoutd",
                "lib/libgcc_s.so.1",
                "lib/ld-linux-x86-64.so.2"
            ]
        );
        assert!(b.launcher.contains(
            "exec /opt/turnout/lib/ld-linux-x86-64.so.2 --library-path /opt/turnout/lib \
             /opt/turnout/bin/turnoutd \"$@\""
        ));
        let b = bundle_from(Path::new("/x/turnoutd"), "\tstatically linked\n");
        assert_eq!(b.files.len(), 1);
        assert!(b.launcher.contains("exec /opt/turnout/bin/turnoutd"));
    }

    #[test]
    fn tar_entries_are_valid_ustar() {
        let mut t = Vec::new();
        tar_entry(&mut t, "turnoutd", 0o755, b"#!/bin/sh\n").unwrap();
        assert_eq!(t.len(), 1024);
        assert_eq!(&t[257..263], b"ustar\0");
        // Checksum: sum of the header with the field as spaces.
        let mut h = t[..512].to_vec();
        let stored = std::str::from_utf8(&h[148..154]).unwrap().to_owned();
        h[148..156].copy_from_slice(b"        ");
        let sum: u32 = h.iter().map(|&b| b as u32).sum();
        assert_eq!(u32::from_str_radix(&stored, 8).unwrap(), sum);
        assert_eq!(&t[512..522], b"#!/bin/sh\n");
    }

    #[test]
    fn script_quotes_the_identity() {
        let s = bootstrap_script("O'Brien", "o@x");
        assert!(s.contains("user.name 'O'\\''Brien'"));
        assert!(s.contains("api/v1/guest/turnoutd?arch=$(uname -m)"));
        assert!(systemd_unit().contains("--no-executor"));
    }

    #[test]
    fn unknown_arch_is_refused() {
        assert!(locate(None, "riscv64").is_err());
    }
}
