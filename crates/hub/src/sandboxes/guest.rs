//! Guest bootstrap, the same for every backend: the guest gets an env file (Hub URL, one-time
//! join token, …) and `turnout_protocol::sandboxes::bootstrap_script` (shared with the built-in
//! backends on nodes), which installs git and an agent and fetches `turnoutd` from
//! `GET /api/v1/guest/turnoutd?arch=` ([`daemon_tar`]), authorized by the join token it is about
//! to use.
//!
//! The download is a tar: `bin/turnoutd`, a launcher `turnoutd`, and, for a binary that isn't
//! static (always on NixOS), its loader and libraries under `lib/`, so it runs on any distro.

use anyhow::{Context, bail};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
    time::SystemTime,
};
use turnout_protocol::sandboxes::{GUEST_ARCHES, GUEST_DIR};

/// Commits made in sandboxes carry Hub Settings' configured Git author, else the Hub user's
/// global Git identity, else "Turnout" / "turnout@localhost".
pub async fn git_identity(state: &crate::state::AppState) -> (String, String) {
    let (cfg_name, cfg_email) = crate::settings::sandbox_git_identity(state).await;
    let get = |key: &'static str| async move {
        let out = tokio::process::Command::new("git")
            .args(["config", "--global", key])
            .output()
            .await
            .ok()?;
        let v = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        (!v.is_empty()).then_some(v)
    };
    let name = match cfg_name {
        Some(n) => n,
        None => get("user.name").await.unwrap_or_else(|| "Turnout".into()),
    };
    let email = match cfg_email {
        Some(e) => e,
        None => get("user.email")
            .await
            .unwrap_or_else(|| "turnout@localhost".into()),
    };
    (name, email)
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

pub(crate) fn bundle_from_dir(daemon: &Path, ldd: &str, install_dir: &str) -> Bundle {
    let install_dir = install_dir.trim_end_matches('/');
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
            loader = Some(format!("{install_dir}/lib/{name}"));
        }
        files.push((PathBuf::from(path), format!("lib/{name}")));
    }
    let bin = format!("{install_dir}/bin/turnoutd");
    let launcher = match loader {
        Some(ld) => {
            format!("#!/bin/sh\nexec {ld} --library-path {install_dir}/lib {bin} \"$@\"\n")
        }
        None => format!("#!/bin/sh\nexec {bin} \"$@\"\n"),
    };
    Bundle { files, launcher }
}

async fn bundle(daemon: &Path, with_libs: bool, install_dir: &str) -> anyhow::Result<Bundle> {
    if !with_libs {
        return Ok(bundle_from_dir(daemon, "", install_dir));
    }
    // What `ldd` does: ask the loader to list libraries instead of running the program.
    let out = tokio::process::Command::new(daemon)
        .env("LD_TRACE_LOADED_OBJECTS", "1")
        .arg("--version")
        .output()
        .await
        .with_context(|| format!("inspecting {}", daemon.display()))?;
    Ok(bundle_from_dir(
        daemon,
        &String::from_utf8_lossy(&out.stdout),
        install_dir,
    ))
}

type Cached = (PathBuf, SystemTime, String, String, std::sync::Arc<Vec<u8>>);
static CACHE: Mutex<Vec<Cached>> = Mutex::new(Vec::new());

/// The tar for `arch` (cached until the binary changes), rooted at `/opt/turnout`.
pub async fn daemon_tar(dir: Option<&Path>, arch: &str) -> anyhow::Result<std::sync::Arc<Vec<u8>>> {
    daemon_tar_prefixed(dir, arch, "", GUEST_DIR).await
}

/// The tar for `arch` with every entry prefixed by `prefix` (e.g. `"opt/turnout-injected"`) and
/// the launcher resolving binaries/libraries under `install_dir` (e.g. `"/opt/turnout-injected"`).
pub async fn daemon_tar_prefixed(
    dir: Option<&Path>,
    arch: &str,
    prefix: &str,
    install_dir: &str,
) -> anyhow::Result<std::sync::Arc<Vec<u8>>> {
    let prefix = prefix.trim_matches('/');
    let install_dir = install_dir.trim_end_matches('/');
    let (bin, with_libs) = locate(dir, arch)?;
    let mtime = std::fs::metadata(&bin)?.modified()?;
    if let Some((_, _, _, _, tar)) =
        CACHE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|(p, m, pfx, idir, _)| {
                *p == bin && *m == mtime && pfx == prefix && idir == install_dir
            })
    {
        return Ok(tar.clone());
    }
    let b = bundle(&bin, with_libs, install_dir).await?;
    let mut tar = Vec::new();
    let has_libs = b.files.iter().any(|(_, dst)| dst.starts_with("lib/"));
    if !prefix.is_empty() {
        tar_dir_entry(&mut tar, prefix, 0o755)?;
        tar_dir_entry(&mut tar, &format!("{prefix}/bin"), 0o755)?;
        if has_libs {
            tar_dir_entry(&mut tar, &format!("{prefix}/lib"), 0o755)?;
        }
    }
    let entry_path = |rel: &str| {
        if prefix.is_empty() {
            rel.to_owned()
        } else {
            format!("{prefix}/{rel}")
        }
    };
    for (src, dst) in &b.files {
        let data = tokio::fs::read(src)
            .await
            .with_context(|| format!("reading {}", src.display()))?;
        tar_entry(&mut tar, &entry_path(dst), 0o755, &data)?;
    }
    tar_entry(
        &mut tar,
        &entry_path("turnoutd"),
        0o755,
        b.launcher.as_bytes(),
    )?;
    tar.extend_from_slice(&[0u8; 1024]);
    let tar = std::sync::Arc::new(tar);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|(p, m, _, _, _)| *p != bin || *m == mtime);
    cache.push((
        bin,
        mtime,
        prefix.to_owned(),
        install_dir.to_owned(),
        tar.clone(),
    ));
    Ok(tar)
}

/// One ustar directory entry.
fn tar_dir_entry(out: &mut Vec<u8>, name: &str, mode: u32) -> anyhow::Result<()> {
    let name = if name.ends_with('/') {
        name.to_owned()
    } else {
        format!("{name}/")
    };
    if name.len() >= 100 {
        bail!("tar dir name too long: {name}");
    }
    let mut h = [0u8; 512];
    let put = |h: &mut [u8; 512], at: usize, len: usize, s: &[u8]| {
        h[at..at + s.len().min(len)].copy_from_slice(&s[..s.len().min(len)]);
    };
    put(&mut h, 0, 100, name.as_bytes());
    put(&mut h, 100, 8, format!("{mode:07o}\0").as_bytes());
    put(&mut h, 108, 8, b"0000000\0");
    put(&mut h, 116, 8, b"0000000\0");
    put(&mut h, 124, 12, b"00000000000\0");
    put(&mut h, 136, 12, b"00000000000\0");
    put(&mut h, 148, 8, b"        ");
    h[156] = b'5';
    put(&mut h, 257, 6, b"ustar\0");
    put(&mut h, 263, 2, b"00");
    let sum: u32 = h.iter().map(|&b| b as u32).sum();
    put(&mut h, 148, 8, format!("{sum:06o}\0 ").as_bytes());
    out.extend_from_slice(&h);
    Ok(())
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
        let b = bundle_from_dir(Path::new("/x/turnoutd"), ldd, GUEST_DIR);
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
        let b = bundle_from_dir(Path::new("/x/turnoutd"), "\tstatically linked\n", GUEST_DIR);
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
    fn bundle_for_injected_dir_uses_custom_install_dir() {
        let ldd = "\t/lib64/ld-linux-x86-64.so.2 => /nix/store/b/lib/ld-linux-x86-64.so.2 (0x0)\n";
        let b = bundle_from_dir(Path::new("/x/turnoutd"), ldd, "/opt/turnout-injected");
        assert!(b.launcher.contains(
            "exec /opt/turnout-injected/lib/ld-linux-x86-64.so.2 --library-path /opt/turnout-injected/lib \
             /opt/turnout-injected/bin/turnoutd \"$@\""
        ));
    }

    #[test]
    fn tar_dir_entry_is_valid_ustar() {
        let mut t = Vec::new();
        tar_dir_entry(&mut t, "opt/turnout-injected", 0o755).unwrap();
        assert_eq!(t.len(), 512);
        assert_eq!(t[156], b'5');
        assert!(t.starts_with(b"opt/turnout-injected/\0"));
        assert_eq!(&t[257..263], b"ustar\0");
    }

    #[test]
    fn unknown_arch_is_refused() {
        assert!(locate(None, "riscv64").is_err());
    }
}
