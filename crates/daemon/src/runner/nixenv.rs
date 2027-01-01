//! A repo's own tools, from Nix (`docs/Environments.md`).
//!
//! A worktree that declares a Nix environment (`[env]` in `.turnout.toml`, else a `flake.nix`,
//! else an `.envrc` with `use flake`) has every process of its chats start inside that dev shell:
//! `nix print-dev-env --json` is read once, and its variables are added to the chat's
//! environment ([`Runner::chat_env`](super::Runner)), so they reach the agent, terminals,
//! `setup_cmd`, the check and everything [`super::procs`] starts.
//!
//! Turnout only *uses* Nix. It never installs Nix or anything else on the computer, never
//! accepts a flake's own settings (`--accept-flake-config`), never writes a `flake.lock` into the
//! worktree, and asks nothing: no Nix, an evaluation error or a build failure becomes a note and
//! the chat goes on with the plain environment. What Nix builds goes to the Nix store, as for
//! any `nix develop`, and is kept alive by a profile per environment under `<state_dir>/nixenv`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use turnout_protocol::config::EnvConfig;

/// Where a worktree's environment comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    /// A flake reference with an optional `#attr`: `.`, `.#ci`, `sub/dir#shell`.
    Flake(String),
    /// A shell from nixpkgs with these attributes.
    Packages {
        packages: Vec<String>,
        nixpkgs: Option<String>,
    },
}

impl Choice {
    /// Said in the chat: "Using {this}".
    pub fn describe(&self) -> String {
        match self {
            Choice::Flake(r) => format!("the flake's dev shell ({r})"),
            Choice::Packages { packages, .. } => {
                format!("a nixpkgs shell with {}", packages.join(", "))
            }
        }
    }
}

/// What to use for the worktree `dir`, if anything. First that applies: `nix = false` (nothing),
/// `flake`, `packages`, an `.envrc` with `use flake`, a `flake.nix` in the root.
pub fn choose(env: &EnvConfig, dir: &Path) -> Option<Choice> {
    if env.nix == Some(false) {
        return None;
    }
    if let Some(f) = env
        .flake
        .as_deref()
        .map(str::trim)
        .filter(|f| !f.is_empty())
    {
        return Some(Choice::Flake(f.to_owned()));
    }
    if !env.packages.is_empty() {
        return Some(Choice::Packages {
            packages: env.packages.clone(),
            nixpkgs: env.nixpkgs.clone().filter(|n| !n.trim().is_empty()),
        });
    }
    if let Ok(rc) = std::fs::read_to_string(dir.join(".envrc"))
        && let Some(r) = envrc_flake(&rc)
    {
        return Some(Choice::Flake(r));
    }
    dir.join("flake.nix")
        .is_file()
        .then(|| Choice::Flake(".".into()))
}

/// The flake of a direnv `use flake [ref]` line.
fn envrc_flake(envrc: &str) -> Option<String> {
    envrc.lines().find_map(|l| {
        let mut words = l.split_whitespace().take_while(|w| !w.starts_with('#'));
        (words.next()? == "use" && words.next()? == "flake").then(|| {
            words
                .find(|w| !w.starts_with('-'))
                .unwrap_or(".")
                .trim_matches(['"', '\''])
                .to_owned()
        })
    })
}

/// A package attribute is a dotted path of plain names: nothing a Nix expression could use.
fn valid_attr(a: &str) -> bool {
    !a.is_empty()
        && a.split('.').all(|p| {
            !p.is_empty()
                && p.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '\''))
        })
}

/// Reject flake/nixpkgs references that could inject Nix CLI flags (`--accept-flake-config`)
/// or Nix string interpolation (`${...}`), quotes, backslashes, whitespace, or control chars.
fn valid_flake_ref(r: &str) -> bool {
    let r = r.trim();
    !r.is_empty()
        && !r.starts_with('-')
        && !r.contains("${")
        && !r
            .bytes()
            .any(|b| b <= 0x20 || b == 0x7f || matches!(b, b'"' | b'\'' | b'\\' | b'`' | b'$'))
}

/// The Nix expression for a nixpkgs shell. `Err`: a name that isn't an attribute or unsafe ref.
fn packages_expr(packages: &[String], nixpkgs: Option<&str>) -> Result<String, String> {
    if let Some(bad) = packages.iter().find(|p| !valid_attr(p)) {
        return Err(format!("{bad:?} is not a nixpkgs attribute name"));
    }
    let from = nixpkgs.unwrap_or("nixpkgs");
    if !valid_flake_ref(from) {
        return Err(format!("{from:?} is not a valid nixpkgs flake reference"));
    }
    let names: String = packages.iter().map(|p| format!("{p:?} ")).collect();
    Ok(format!(
        "let pkgs = import (builtins.getFlake {from:?}) {{}}; \
         in pkgs.mkShell {{ packages = map (n: pkgs.lib.getAttrFromPath (pkgs.lib.splitString \".\" n) pkgs) [ {names}]; }}"
    ))
}

/// Files that define the environment, read for the cache key: the flake's `.nix` files, the
/// lock, and a `nix/` folder. Only for a flake that is a folder of this worktree.
fn defining_files(dir: &Path, flake: &str) -> Vec<PathBuf> {
    let path = flake.split('#').next().unwrap_or(".");
    if path.contains(':') {
        return Vec::new(); // `github:…`: the reference is all there is
    }
    let root = dir.join(path);
    let mut out = Vec::new();
    let mut stack = vec![(root.clone(), 0)];
    while let Some((d, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if p.is_dir() {
                if depth == 0 && name == "nix" || depth > 0 && depth < 4 && !name.starts_with('.') {
                    stack.push((p, depth + 1));
                }
            } else if name.ends_with(".nix") || (depth == 0 && name == "flake.lock") {
                out.push(p);
            }
        }
        if out.len() > 500 {
            break;
        }
    }
    out.sort();
    out
}

/// What a worktree's environment is a function of: the choice, the `[env]` table and the files
/// that define it. A change in any of them is a new environment.
pub fn key(choice: &Choice, env: &EnvConfig, dir: &Path) -> String {
    let mut h = blake3::Hasher::new();
    let mut part = |label: &str, bytes: &[u8]| {
        h.update(label.as_bytes());
        h.update(&(bytes.len() as u64).to_le_bytes());
        h.update(bytes);
    };
    part("system", std::env::consts::ARCH.as_bytes());
    part("os", std::env::consts::OS.as_bytes());
    part("env", format!("{env:?}").as_bytes());
    part("choice", format!("{choice:?}").as_bytes());
    if let Choice::Flake(f) = choice {
        for p in defining_files(dir, f) {
            let rel = p.strip_prefix(dir).unwrap_or(&p).display().to_string();
            part("file", rel.as_bytes());
            part("bytes", &std::fs::read(&p).unwrap_or_default());
        }
    }
    h.finalize().to_hex()[..32].to_owned()
}

/// Variables a dev shell sets for itself that are wrong for a chat (its build sandbox, the user's
/// own terminal), and the derivation's attributes that only describe how it was built.
fn dropped(name: &str) -> bool {
    const NAMES: &[&str] = &[
        "HOME",
        "SHELL",
        "CONFIG_SHELL",
        "TERM",
        "TZ",
        "OLDPWD",
        "PWD",
        "TEMP",
        "TEMPDIR",
        "TMP",
        "TMPDIR",
        "NIX_BUILD_TOP",
        "NIX_BUILD_CORES",
        "NIX_LOG_FD",
        "NIX_STORE",
        "builder",
        "buildInputs",
        "nativeBuildInputs",
        "propagatedBuildInputs",
        "propagatedNativeBuildInputs",
        "cmakeFlags",
        "configureFlags",
        "mesonFlags",
        "doCheck",
        "doInstallCheck",
        "dontAddDisableDepTrack",
        "name",
        "out",
        "outputs",
        "patches",
        "phases",
        "preferLocalBuild",
        "shell",
        "shellHook",
        "stdenv",
        "strictDeps",
        "system",
        "__structuredAttrs",
        "__ignoreNulls",
        "passAsFile",
    ];
    NAMES.contains(&name)
        || name.ends_with("Phase")
        || name.ends_with("Hook")
        || name.ends_with("Hooks")
        || name.starts_with("deps")
        || name.starts_with("TURNOUT_")
}

/// The exported variables of `nix print-dev-env --json`, without what `dropped` names.
pub fn parse(json: &str) -> Result<Vec<(String, String)>, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let vars = v
        .get("variables")
        .and_then(|v| v.as_object())
        .ok_or("no `variables` in what Nix printed")?;
    let mut out: Vec<(String, String)> = vars
        .iter()
        .filter(|(_, v)| v["type"] == "exported")
        .filter_map(|(k, v)| Some((k.clone(), v["value"].as_str()?.to_owned())))
        .filter(|(k, v)| !dropped(k) && !v.contains('\0'))
        .collect();
    out.sort();
    Ok(out)
}

/// A dev shell's `PATH` and `XDG_DATA_DIRS` come first, then the ones the process had (as
/// `nix develop` does), so the user's own tools are still there.
pub fn with_outer(
    mut vars: Vec<(String, String)>,
    outer: impl Fn(&str) -> Option<String>,
) -> Vec<(String, String)> {
    for name in ["PATH", "XDG_DATA_DIRS"] {
        let Some(old) = outer(name).filter(|o| !o.is_empty()) else {
            continue;
        };
        match vars.iter_mut().find(|(k, _)| k == name) {
            Some((_, v)) => *v = format!("{v}:{old}"),
            None => vars.push((name.into(), old)),
        }
    }
    vars
}

/// `env` with what a dev shell replaces swapped for `new`: the old ones come out, the new ones
/// go first (so the chat's own variables, added later, win).
pub fn swap(
    env: Vec<(String, String)>,
    old: &[(String, String)],
    new: &[(String, String)],
) -> Vec<(String, String)> {
    let mut out = new.to_vec();
    out.extend(env.into_iter().filter(|e| !old.contains(e)));
    out
}

/// Why an environment could not be made.
#[derive(Debug)]
pub enum Failure {
    /// There is no `nix` to run.
    NoNix,
    /// Nix said no; the end of what it printed.
    Failed(String),
}

impl Failure {
    pub fn title(&self, what: &str) -> String {
        match self {
            Failure::NoNix => "Nix is not installed, so the plain environment is used".into(),
            Failure::Failed(_) => {
                format!("Could not prepare {what}, so the plain environment is used")
            }
        }
    }

    pub fn detail(&self) -> String {
        match self {
            Failure::NoNix => "The repo declares an environment with Nix, but `nix` was not \
                found. Turnout does not install it."
                .into(),
            Failure::Failed(t) => t.clone(),
        }
    }
}

struct Resolved {
    key: String,
    /// Merged with the process's own `PATH` ([`with_outer`]).
    vars: Arc<Vec<(String, String)>>,
}

/// The environments of the worktrees chats run in.
#[derive(Clone)]
pub struct NixEnvs {
    dir: PathBuf,
    ready: Arc<Mutex<HashMap<PathBuf, Resolved>>>,
    one: Arc<Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>>,
}

impl NixEnvs {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            ready: Default::default(),
            one: Default::default(),
        }
    }

    /// The variables made for this worktree (empty: none yet or none needed).
    pub fn vars(&self, worktree: &Path) -> Vec<(String, String)> {
        self.ready
            .lock()
            .unwrap()
            .get(worktree)
            .map(|r| r.vars.to_vec())
            .unwrap_or_default()
    }

    /// Already made for exactly this `key`.
    pub fn is_ready(&self, worktree: &Path, key: &str) -> bool {
        self.ready
            .lock()
            .unwrap()
            .get(worktree)
            .is_some_and(|r| r.key == key)
    }

    /// Make the environment (or find it in memory or on disk). Progress lines, the end of what
    /// Nix says, go to `progress`. Dropping the future stops Nix.
    pub async fn resolve(
        &self,
        worktree: &Path,
        choice: &Choice,
        key: &str,
        progress: tokio::sync::mpsc::UnboundedSender<String>,
    ) -> Result<Arc<Vec<(String, String)>>, Failure> {
        let lock = self
            .one
            .lock()
            .unwrap()
            .entry(worktree.to_owned())
            .or_default()
            .clone();
        let _one = lock.lock().await;
        if let Some(r) = self.ready.lock().unwrap().get(worktree)
            && r.key == key
        {
            return Ok(r.vars.clone());
        }
        let file = self.dir.join(format!("{key}.json"));
        let raw = match read_cached(&file) {
            Some(v) => v,
            None => {
                let v = run_nix(
                    worktree,
                    choice,
                    &self.dir.join(format!("{key}.profile")),
                    progress,
                )
                .await?;
                if let Err(e) = write_cached(&file, &v) {
                    tracing::warn!(error = %e, "keeping the environment failed");
                }
                v
            }
        };
        let vars = Arc::new(with_outer(raw, |n| std::env::var(n).ok()));
        self.ready.lock().unwrap().insert(
            worktree.to_owned(),
            Resolved {
                key: key.to_owned(),
                vars: vars.clone(),
            },
        );
        Ok(vars)
    }
}

/// What an earlier run kept, unless its tools are gone from the Nix store (garbage collected).
fn read_cached(file: &Path) -> Option<Vec<(String, String)>> {
    let vars: Vec<(String, String)> =
        serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()?;
    let path = vars.iter().find(|(k, _)| k == "PATH")?;
    path.1
        .split(':')
        .filter(|p| p.starts_with("/nix/store/"))
        .all(|p| Path::new(p).exists())
        .then_some(vars)
}

fn write_cached(file: &Path, vars: &[(String, String)]) -> std::io::Result<()> {
    std::fs::create_dir_all(file.parent().unwrap_or(Path::new(".")))?;
    let tmp = file.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec(vars)?)?;
    std::fs::rename(tmp, file)
}

/// The arguments of `nix print-dev-env` for a choice.
fn nix_args(choice: &Choice, profile: &Path) -> Result<Vec<String>, Failure> {
    let mut a: Vec<String> = [
        // Only for this run: the user's nix.conf is not touched.
        "--extra-experimental-features",
        "nix-command flakes",
        "print-dev-env",
        "--json",
        "--profile",
    ]
    .map(String::from)
    .into();
    a.push(profile.display().to_string());
    match choice {
        Choice::Flake(r) => {
            if !valid_flake_ref(r) {
                return Err(Failure::Failed(format!(
                    "{r:?} is not a valid flake reference"
                )));
            }
            // A worktree's `flake.lock` is the repo's: never create or update it.
            // `--` prevents flake refs from ever being parsed as Nix flags (e.g. `--accept-flake-config`).
            a.extend(["--no-write-lock-file".into(), "--".into(), r.clone()]);
        }
        Choice::Packages { packages, nixpkgs } => {
            let expr = packages_expr(packages, nixpkgs.as_deref()).map_err(Failure::Failed)?;
            a.extend(["--impure".into(), "--expr".into(), expr]);
        }
    }
    Ok(a)
}

async fn run_nix(
    worktree: &Path,
    choice: &Choice,
    profile: &Path,
    progress: tokio::sync::mpsc::UnboundedSender<String>,
) -> Result<Vec<(String, String)>, Failure> {
    let args = nix_args(choice, profile)?;
    if let Some(d) = profile.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let mut c = tokio::process::Command::new("nix");
    c.args(args).current_dir(worktree);
    // What we are not (see `child_env.rs`), and no question to nobody.
    for k in crate::child_env::private_names() {
        c.env_remove(k);
    }
    c.env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    let mut child = c.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            Failure::NoNix
        } else {
            Failure::Failed(e.to_string())
        }
    })?;
    let mut stdout = child.stdout.take().expect("piped");
    let stderr = child.stderr.take().expect("piped");
    let out = tokio::spawn(async move {
        let mut s = String::new();
        stdout.read_to_string(&mut s).await.map(|_| s)
    });
    // The end of what Nix says, at most once a second.
    let said = tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        let mut tail: std::collections::VecDeque<String> = Default::default();
        let mut sent = Instant::now() - Duration::from_secs(5);
        while let Ok(Some(l)) = lines.next_line().await {
            tail.push_back(l);
            if tail.len() > 30 {
                tail.pop_front();
            }
            if sent.elapsed() >= Duration::from_secs(1) {
                sent = Instant::now();
                let _ = progress.send(tail.iter().cloned().collect::<Vec<_>>().join("\n"));
            }
        }
        tail.into_iter().collect::<Vec<_>>().join("\n")
    });
    let status = tokio::time::timeout(Duration::from_secs(30 * 60), child.wait())
        .await
        .map_err(|_| Failure::Failed("Nix took longer than 30 minutes".into()))?
        .map_err(|e| Failure::Failed(e.to_string()))?;
    let said = said.await.unwrap_or_default();
    let out = out.await.ok().and_then(Result::ok).unwrap_or_default();
    if !status.success() {
        let text = if said.trim().is_empty() {
            status.to_string()
        } else {
            said
        };
        return Err(Failure::Failed(text));
    }
    parse(&out).map_err(Failure::Failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(toml: &str) -> EnvConfig {
        turnout_protocol::config::RepoConfig::from_toml_str(toml)
            .unwrap()
            .env
    }

    #[test]
    fn what_to_use() {
        let d = tempfile::tempdir().unwrap();
        let none = EnvConfig::default();
        assert_eq!(choose(&none, d.path()), None);
        std::fs::write(d.path().join("flake.nix"), "{}").unwrap();
        assert_eq!(choose(&none, d.path()), Some(Choice::Flake(".".into())));
        assert_eq!(choose(&cfg("[env]\nnix = false"), d.path()), None);
        assert_eq!(
            choose(&cfg("[env]\nflake = \".#ci\""), d.path()),
            Some(Choice::Flake(".#ci".into()))
        );
        let p = choose(&cfg("[env]\npackages = [\"nodejs_22\"]"), d.path());
        assert!(matches!(p, Some(Choice::Packages { .. })));
        // direnv's line beats the bare flake.nix, an explicit table beats direnv.
        std::fs::write(
            d.path().join(".envrc"),
            "layout node\nuse flake .#dev --impure # x\n",
        )
        .unwrap();
        assert_eq!(choose(&none, d.path()), Some(Choice::Flake(".#dev".into())));
        assert_eq!(
            choose(&cfg("[env]\nflake = \"other\""), d.path()),
            Some(Choice::Flake("other".into()))
        );
        std::fs::write(d.path().join(".envrc"), "use flake\n").unwrap();
        assert_eq!(choose(&none, d.path()), Some(Choice::Flake(".".into())));
        std::fs::write(d.path().join(".envrc"), "use nix\n").unwrap();
        std::fs::remove_file(d.path().join("flake.nix")).unwrap();
        assert_eq!(choose(&none, d.path()), None);
    }

    #[test]
    fn package_names_cannot_carry_code() {
        assert!(valid_attr("nodejs_22") && valid_attr("nodePackages.pnpm"));
        assert!(!valid_attr("x; rm") && !valid_attr("a..b") && !valid_attr(""));
        assert!(packages_expr(&["a\" ];".into()], None).is_err());
        let e = packages_expr(
            &["hello".into(), "nodePackages.pnpm".into()],
            Some("nixpkgs/nixos-25.05"),
        )
        .unwrap();
        assert!(
            e.contains("getFlake \"nixpkgs/nixos-25.05\"") && e.contains("\"nodePackages.pnpm\"")
        );
    }

    #[test]
    fn the_key_follows_what_defines_the_environment() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("flake.nix"), "a").unwrap();
        let (c, e) = (Choice::Flake(".".into()), EnvConfig::default());
        let k = key(&c, &e, d.path());
        assert_eq!(k, key(&c, &e, d.path()), "stable");
        std::fs::write(d.path().join("flake.nix"), "b").unwrap();
        let k2 = key(&c, &e, d.path());
        assert_ne!(k, k2, "flake.nix");
        std::fs::write(d.path().join("flake.lock"), "{}").unwrap();
        let k3 = key(&c, &e, d.path());
        assert_ne!(k2, k3, "flake.lock");
        std::fs::create_dir(d.path().join("nix")).unwrap();
        std::fs::write(d.path().join("nix/shell.nix"), "x").unwrap();
        let k4 = key(&c, &e, d.path());
        assert_ne!(k3, k4, "a file of nix/");
        let e2 = cfg("[env]\nnixpkgs = \"x\"");
        assert_ne!(k4, key(&c, &e2, d.path()), "the table");
        assert_ne!(
            k4,
            key(&Choice::Flake(".#ci".into()), &e, d.path()),
            "the attribute"
        );
        // Other files of the worktree don't matter.
        std::fs::write(d.path().join("main.rs"), "fn main() {}").unwrap();
        assert_eq!(k4, key(&c, &e, d.path()));
    }

    #[test]
    fn a_dev_shells_own_variables_are_left_out() {
        let json = r#"{"bashFunctions":{},"variables":{
            "PATH":{"type":"exported","value":"/nix/store/a/bin"},
            "HOME":{"type":"exported","value":"/homeless-shelter"},
            "TMPDIR":{"type":"exported","value":"/build"},
            "SHELL":{"type":"exported","value":"/nix/store/b/bin/bash"},
            "buildPhase":{"type":"exported","value":"echo"},
            "shellHook":{"type":"exported","value":"echo hi"},
            "IN_NIX_SHELL":{"type":"exported","value":"impure"},
            "NIX_CFLAGS_COMPILE":{"type":"exported","value":"-x"},
            "TURNOUT_HOME":{"type":"exported","value":"/leak"},
            "IFS":{"type":"var","value":" "},
            "envHostHooks":{"type":"array","value":["a"]},
            "RUSTC":{"type":"exported","value":"/nix/store/c/bin/rustc"}}}"#;
        let names: Vec<String> = parse(json).unwrap().into_iter().map(|(k, _)| k).collect();
        assert_eq!(
            names,
            ["IN_NIX_SHELL", "NIX_CFLAGS_COMPILE", "PATH", "RUSTC"]
        );
        assert!(parse("{}").is_err() && parse("nope").is_err());
    }

    #[test]
    fn the_users_path_stays_behind_the_shells() {
        let vars = vec![("PATH".to_owned(), "/nix/store/a/bin".to_owned())];
        let out = with_outer(vars, |n| match n {
            "PATH" => Some("/usr/bin".into()),
            "XDG_DATA_DIRS" => Some("/usr/share".into()),
            _ => None,
        });
        assert_eq!(out[0].1, "/nix/store/a/bin:/usr/bin");
        assert_eq!(out[1], ("XDG_DATA_DIRS".into(), "/usr/share".into()));
        let env = vec![
            ("A".into(), "1".into()),
            ("PATH".into(), "/nix/store/a/bin".into()),
        ];
        let swapped = swap(
            vec![("X".into(), "x".into()), env[1].clone()],
            &env,
            &[("PATH".into(), "/new".into())],
        );
        assert_eq!(
            swapped,
            [("PATH".into(), "/new".into()), ("X".into(), "x".into())]
        );
    }

    #[test]
    fn a_kept_environment_is_dropped_when_its_tools_are_collected() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("k.json");
        let ok = vec![("PATH".to_owned(), "/usr/bin:/bin".to_owned())];
        write_cached(&f, &ok).unwrap();
        assert_eq!(read_cached(&f), Some(ok));
        let gone = vec![("PATH".to_owned(), "/nix/store/zzzz-gone/bin".to_owned())];
        write_cached(&f, &gone).unwrap();
        assert_eq!(read_cached(&f), None);
        assert_eq!(read_cached(&d.path().join("none.json")), None);
    }
}
