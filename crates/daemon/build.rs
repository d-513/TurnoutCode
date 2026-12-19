//! `TURNOUT_COMMIT`: the commit this was built from, so the desktop app can tell a `turnoutd`
//! built from other sources (`turnout_daemon::BUILD`). Reads `.git` itself (no `git` process,
//! no rerun on every `git add`); builds without `.git` (Nix) pass `TURNOUT_COMMIT` in the
//! environment, else it is `unknown`.

use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=TURNOUT_COMMIT");
    let commit = std::env::var("TURNOUT_COMMIT")
        .ok()
        .filter(|c| !c.trim().is_empty())
        .or_else(from_git)
        .unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=TURNOUT_COMMIT={}", commit.trim());
}

fn from_git() -> Option<String> {
    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR")?);
    let git = manifest
        .ancestors()
        .map(|d| d.join(".git"))
        .find(|g| g.exists())?;
    // A worktree's `.git` is a file naming its git dir.
    let dir = if git.is_file() {
        let s = std::fs::read_to_string(&git).ok()?;
        let p = PathBuf::from(s.trim().strip_prefix("gitdir:")?.trim());
        if p.is_absolute() {
            p
        } else {
            git.parent()?.join(p)
        }
    } else {
        git
    };
    let head_file = dir.join("HEAD");
    println!("cargo:rerun-if-changed={}", head_file.display());
    let head = std::fs::read_to_string(&head_file).ok()?;
    let head = head.trim();
    let Some(name) = head.strip_prefix("ref:").map(str::trim) else {
        return Some(short(head));
    };
    // Refs live in the common dir (worktrees keep only HEAD).
    let common = std::fs::read_to_string(dir.join("commondir"))
        .ok()
        .map(|c| dir.join(c.trim()))
        .unwrap_or_else(|| dir.clone());
    let loose = common.join(name);
    let packed = common.join("packed-refs");
    // Only paths that exist: cargo reruns the script on every build for a missing one.
    for watch in [loose.parent(), Some(packed.as_path())]
        .into_iter()
        .flatten()
    {
        if watch.exists() {
            println!("cargo:rerun-if-changed={}", watch.display());
        }
    }
    if let Ok(s) = std::fs::read_to_string(&loose) {
        return Some(short(s.trim()));
    }
    packed_ref(&packed, name)
}

fn packed_ref(packed: &Path, name: &str) -> Option<String> {
    std::fs::read_to_string(packed).ok()?.lines().find_map(|l| {
        let (sha, r) = l.split_once(' ')?;
        (r == name).then(|| short(sha))
    })
}

fn short(sha: &str) -> String {
    sha.chars().take(12).collect()
}
