//! Automatic SCIP indexing on a runner node (`HubRequest::RunScipIndex`).
//!
//! Runs a language-appropriate compiler SCIP indexer inside the branch's folder using the
//! folder's Nix environment (if configured), `PATH`, and `TURNOUT_LSP_PATH` (where Nix's
//! `turnout-language-servers` already ships `rust-analyzer`). Never installs tools on the fly.

use super::nixenv::{self, NixEnvs};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::sync::mpsc;
use turnout_protocol::codegraph::MAX_SCIP_RPC_BYTES;

const SCIP_CMD_TIMEOUT: Duration = Duration::from_secs(180);

/// Result of running a SCIP indexer on a workspace folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScipRun {
    pub tool_name: Option<String>,
    pub data: Vec<u8>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct IndexerSpec {
    pub tool: &'static str,
    pub binary: &'static str,
    pub markers: &'static [&'static str],
}

const INDEXERS: &[IndexerSpec] = &[
    IndexerSpec {
        tool: "rust-analyzer",
        binary: "rust-analyzer",
        markers: &["Cargo.toml"],
    },
    IndexerSpec {
        tool: "scip-typescript",
        binary: "scip-typescript",
        markers: &["tsconfig.json", "jsconfig.json"],
    },
    IndexerSpec {
        tool: "scip-go",
        binary: "scip-go",
        markers: &["go.mod"],
    },
    IndexerSpec {
        tool: "scip-python",
        binary: "scip-python",
        markers: &["pyproject.toml", "setup.py", "requirements.txt"],
    },
];

fn search_path(path: &str, shipped: Option<&str>) -> String {
    [path, shipped.unwrap_or_default()]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(":")
}

fn find_on_path(binary: &str, path_env: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    for dir in std::env::split_paths(path_env) {
        let candidate = dir.join(binary);
        if let Ok(meta) = std::fs::metadata(&candidate)
            && meta.is_file()
            && (meta.permissions().mode() & 0o111) != 0
        {
            return Some(candidate);
        }
    }
    None
}

/// Choose the first matching SCIP indexer for `folder` whose binary is available on `path_env`.
/// Returns `Ok((spec, program))`, or `Err(human_note)` explaining why SCIP was skipped.
pub(crate) fn detect_indexer(
    folder: &Path,
    path_env: &str,
) -> Result<(IndexerSpec, PathBuf), String> {
    let mut missing: Vec<&'static str> = Vec::new();
    for spec in INDEXERS {
        if spec.markers.iter().any(|m| folder.join(m).exists()) {
            if let Some(bin) = find_on_path(spec.binary, path_env) {
                return Ok((*spec, bin));
            }
            missing.push(spec.binary);
        }
    }
    if !missing.is_empty() {
        return Err(format!(
            "SCIP indexer not installed on this node (looked for {}); using tree-sitter.",
            missing.join(", ")
        ));
    }
    Err("No supported SCIP project root found (Cargo.toml, tsconfig.json, go.mod, pyproject.toml); using tree-sitter.".into())
}

fn indexer_args(spec: IndexerSpec, output: &Path) -> Vec<String> {
    let out = output.display().to_string();
    match spec.tool {
        "rust-analyzer" => vec!["scip".into(), ".".into(), "--output".into(), out],
        "scip-typescript" => vec!["index".into(), "--output".into(), out],
        "scip-go" => vec!["--output".into(), out],
        "scip-python" => vec!["index".into(), ".".into(), "--output".into(), out],
        _ => vec!["--output".into(), out],
    }
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Run an automatic SCIP indexer in `folder` and return the resulting index bytes (or a clear note).
pub async fn run_in_folder(folder: &Path, nix: &NixEnvs, shipped_lsp: Option<&str>) -> ScipRun {
    run_in_folder_with_base_path(folder, nix, None, shipped_lsp).await
}

async fn run_in_folder_with_base_path(
    folder: &Path,
    nix: &NixEnvs,
    base_path_override: Option<&str>,
    shipped_lsp: Option<&str>,
) -> ScipRun {
    if !folder.is_dir() {
        return ScipRun {
            tool_name: None,
            data: Vec::new(),
            note: Some("Workspace folder is not present on this node; using tree-sitter.".into()),
        };
    }

    // Resolve the folder's Nix environment if configured so project toolchains (cargo, tsc, go) work.
    let mut vars: Vec<(String, String)> = Vec::new();
    if let Ok(cfg) = super::workspace::load_repo_config(folder).await
        && let Some(choice) = nixenv::choose(&cfg.env, folder)
    {
        let key = nixenv::key(&choice, &cfg.env, folder);
        if !nix.is_ready(folder, &key) {
            let (tx, mut rx) = mpsc::unbounded_channel();
            let drain = async { while rx.recv().await.is_some() {} };
            let (res, ()) = tokio::join!(nix.resolve(folder, &choice, &key, tx), drain);
            if let Err(e) = res {
                tracing::debug!(error = %e.title(&choice.describe()), "scip nix env failed; falling back to host PATH");
            }
        }
        if nix.is_ready(folder, &key) {
            vars = nix.vars(folder);
        }
    }

    let base_path = match base_path_override {
        Some(p) => p.to_owned(),
        None => vars
            .iter()
            .find(|(k, _)| k == "PATH")
            .map(|(_, v)| v.clone())
            .or_else(|| std::env::var("PATH").ok())
            .unwrap_or_default(),
    };
    let full_path = search_path(&base_path, shipped_lsp);

    let (spec, program) = match detect_indexer(folder, &full_path) {
        Ok(found) => found,
        Err(note) => {
            return ScipRun {
                tool_name: None,
                data: Vec::new(),
                note: Some(note),
            };
        }
    };

    let tmp_path = std::env::temp_dir().join(format!(
        "turnout-scip-{}-{}.scip",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    let _guard = TempFileGuard(tmp_path.clone());
    let args = indexer_args(spec, &tmp_path);

    let mut cmd = tokio::process::Command::new(&program);
    cmd.args(&args);
    for k in crate::child_env::chat_private_names() {
        cmd.env_remove(k);
    }
    cmd.envs(vars.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .env("PATH", &full_path)
        .current_dir(folder)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);

    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return ScipRun {
                tool_name: Some(spec.tool.into()),
                data: Vec::new(),
                note: Some(format!("Failed to launch {}: {e}", spec.tool)),
            };
        }
    };
    let pgid = child.id();
    let output = match tokio::time::timeout(SCIP_CMD_TIMEOUT, child.wait_with_output()).await {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => {
            return ScipRun {
                tool_name: Some(spec.tool.into()),
                data: Vec::new(),
                note: Some(format!("{} failed: {e}", spec.tool)),
            };
        }
        Err(_) => {
            if let Some(pid) = pgid {
                super::procs::stop_group(pid as i32).await;
            }
            return ScipRun {
                tool_name: Some(spec.tool.into()),
                data: Vec::new(),
                note: Some(format!(
                    "{} timed out after {}s; using tree-sitter.",
                    spec.tool,
                    SCIP_CMD_TIMEOUT.as_secs()
                )),
            };
        }
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let tail = stderr
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("non-zero exit");
        return ScipRun {
            tool_name: Some(spec.tool.into()),
            data: Vec::new(),
            note: Some(format!("{} failed ({}): {tail}", spec.tool, output.status)),
        };
    }

    let data = match tokio::fs::read(&tmp_path).await {
        Ok(b) => b,
        Err(e) => {
            return ScipRun {
                tool_name: Some(spec.tool.into()),
                data: Vec::new(),
                note: Some(format!(
                    "{} finished without writing an index: {e}",
                    spec.tool
                )),
            };
        }
    };
    if data.is_empty() {
        return ScipRun {
            tool_name: Some(spec.tool.into()),
            data: Vec::new(),
            note: Some(format!("{} produced an empty SCIP index.", spec.tool)),
        };
    }
    if data.len() > MAX_SCIP_RPC_BYTES {
        let mb = data.len() as f64 / (1024.0 * 1024.0);
        return ScipRun {
            tool_name: Some(spec.tool.into()),
            data: Vec::new(),
            note: Some(format!(
                "SCIP index ({mb:.1} MiB) exceeds RPC transfer limit; using tree-sitter."
            )),
        };
    }

    ScipRun {
        tool_name: Some(spec.tool.into()),
        data,
        note: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[tokio::test]
    async fn runs_detected_indexer_from_shipped_lsp_path() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let bin_dir = dir.path().join("bin");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::write(repo.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();

        let fake = bin_dir.join("rust-analyzer");
        std::fs::write(
            &fake,
            r#"#!/bin/sh
out=""
while [ "$#" -gt 0 ]; do
  if [ "$1" = "--output" ]; then
    shift
    out="$1"
  fi
  shift
done
printf '{"metadata":{"tool_info":{"name":"rust-analyzer"}},"documents":[]}' > "$out"
"#,
        )
        .unwrap();
        let mut perms = std::fs::metadata(&fake).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake, perms).unwrap();

        let nix = NixEnvs::new(dir.path().join("nixenv"));
        let res = run_in_folder_with_base_path(
            &repo,
            &nix,
            Some(""),
            Some(&bin_dir.display().to_string()),
        )
        .await;
        assert_eq!(res.tool_name.as_deref(), Some("rust-analyzer"));
        assert!(res.note.is_none(), "unexpected note: {:?}", res.note);
        assert!(String::from_utf8_lossy(&res.data).contains("rust-analyzer"));
    }

    #[test]
    fn reports_missing_indexer_clearly() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("tsconfig.json"), "{}").unwrap();
        let err = detect_indexer(dir.path(), "").unwrap_err();
        assert!(err.contains("scip-typescript"), "{err}");
    }
}
