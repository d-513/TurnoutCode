//! *Use my login* (`HubRequest::ReadLogin`): reads the login a preset names on this computer,
//! masked for showing or whole for storing in the Hub. Only what the preset names is read, and
//! for presets that read a file the user names: an SSH key in `~/.ssh`, or (custom) a file in
//! the home directory. Also runs a credential's check (`HubRequest::CheckCredential`).

use crate::runner::credentials::ChatFolder;
use std::path::Path;
use std::time::Duration;
use turnout_protocol::{
    agent_setup::{self, MASK},
    credentials::{
        Delivered, LoginRead, Read, SSH_KEY, glab_hosts, mask_known, preset, valid_file,
    },
};

const MAX_SIZE: u64 = 256 * 1024;

fn read_file(home: &Path, rel: &str) -> anyhow::Result<Option<String>> {
    let p = home.join(rel);
    let Ok(m) = std::fs::metadata(&p) else {
        return Ok(None);
    };
    anyhow::ensure!(m.is_file(), "~/{rel} is not a file");
    anyhow::ensure!(m.len() <= MAX_SIZE, "~/{rel} is too big for a login");
    Ok(Some(std::fs::read_to_string(&p)?))
}

fn note(read: &mut LoginRead, text: impl Into<String>) {
    read.note = Some(text.into());
}

async fn run(argv: &[&str]) -> anyhow::Result<String> {
    let mut cmd = tokio::process::Command::new(argv[0]);
    cmd.args(&argv[1..])
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    for k in crate::child_env::private_names() {
        cmd.env_remove(k);
    }
    let out = tokio::time::timeout(Duration::from_secs(10), cmd.output())
        .await
        .map_err(|_| anyhow::anyhow!("`{}` took too long", argv.join(" ")))?
        .map_err(|e| anyhow::anyhow!("`{}`: {e}", argv[0]))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        anyhow::bail!(
            "`{}` failed: {}",
            argv.join(" "),
            err.lines().next().unwrap_or("no output").trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// The login of preset `tool` under `home`.
pub async fn read(home: &Path, tool: &str, path: Option<&str>) -> anyhow::Result<LoginRead> {
    let p = preset(tool).ok_or_else(|| anyhow::anyhow!("there is no preset {tool:?}"))?;
    let mut out = LoginRead::default();
    match p.read {
        Read::Typed => note(
            &mut out,
            "There is nothing to read for this: type the values.",
        ),
        Read::Command { argv, var } => match run(argv).await {
            Ok(v) if !v.is_empty() => {
                out.env.insert(var.to_owned(), v);
            }
            Ok(_) => note(&mut out, format!("`{}` printed nothing", argv.join(" "))),
            Err(e) => note(&mut out, format!("{e:#}")),
        },
        Read::Files(files) => {
            for f in files {
                if let Some(text) = read_file(home, f)? {
                    out.files.insert((*f).to_owned(), text);
                }
            }
            if tool == "docker"
                && let Some(text) = out.files.get(".docker/config.json")
                && !docker_has_logins(text)
            {
                out.files.clear();
                note(
                    &mut out,
                    "Docker keeps the login in the keyring here: there is nothing to copy.",
                );
            }
        }
        Read::FileAsVar { path, var } => {
            if let Some(text) = read_file(home, path)?.filter(|t| !t.trim().is_empty()) {
                out.env.insert(var.to_owned(), text.trim().to_owned());
            }
        }
        Read::GlabHosts => {
            if let Some(text) = read_file(home, ".config/glab-cli/config.yml")? {
                match glab_hosts(&text).into_iter().next() {
                    Some((host, token)) => {
                        out.env.insert("GITLAB_TOKEN".into(), token);
                        if host != "gitlab.com" {
                            out.env
                                .insert("GITLAB_HOST".into(), format!("https://{host}"));
                        }
                    }
                    None => note(
                        &mut out,
                        "glab's config has no token here; it may keep it in the keyring.",
                    ),
                }
            }
        }
        Read::NpmToken => {
            if let Some(text) = read_file(home, ".npmrc")? {
                let line = text.lines().find_map(|l| {
                    let (registry, token) = l.trim().split_once(":_authToken=")?;
                    Some((registry.to_owned(), token.trim().to_owned()))
                });
                match line {
                    Some((_, token)) if token.starts_with("${") => note(
                        &mut out,
                        "~/.npmrc takes the token from a variable: type it instead.",
                    ),
                    Some((registry, token)) => {
                        out.env.insert("NPM_TOKEN".into(), token);
                        out.files.insert(
                            ".npmrc".into(),
                            format!("{registry}:_authToken=${{NPM_TOKEN}}\n"),
                        );
                    }
                    None => note(&mut out, "~/.npmrc has no _authToken"),
                }
            }
        }
        Read::NamedFile => {
            let name = path
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .ok_or_else(|| anyhow::anyhow!("name the file to copy"))?;
            if tool == "ssh" {
                let rel = match name.strip_prefix("~/").unwrap_or(name) {
                    n if n.starts_with(".ssh/") => n.to_owned(),
                    n => format!(".ssh/{n}"),
                };
                anyhow::ensure!(valid_file(&rel), "{name:?} is not a file in ~/.ssh");
                let text = read_file(home, &rel)?
                    .ok_or_else(|| anyhow::anyhow!("there is no ~/{rel} here"))?;
                anyhow::ensure!(text.contains("PRIVATE KEY"), "~/{rel} is not a private key");
                out.files.insert(SSH_KEY.to_owned(), text);
            } else {
                let rel = name.strip_prefix("~/").unwrap_or(name);
                anyhow::ensure!(
                    valid_file(rel),
                    "{name:?} must be a file in your home directory, like ~/.config/tool/token"
                );
                let text = read_file(home, rel)?
                    .ok_or_else(|| anyhow::anyhow!("there is no ~/{rel} here"))?;
                out.files.insert(rel.to_owned(), text);
            }
        }
        Read::Agent(h) => {
            for f in agent_setup::login_files(h) {
                if let Some(text) = read_file(home, f)? {
                    out.files.insert((*f).to_owned(), text);
                }
            }
            out.env.extend(crate::agent_config::inherited_login_vars(h));
            if out.files.is_empty() && out.env.is_empty() {
                note(
                    &mut out,
                    "No login file or variable here. If it is signed in through the system keyring, \
                     make a token instead (Settings → Credentials, type it).",
                );
            }
        }
    }
    if out.env.is_empty() && out.files.is_empty() && out.note.is_none() {
        let what = described(tool);
        note(&mut out, format!("Nothing found here ({what})."));
    }
    Ok(out)
}

fn described(tool: &str) -> String {
    preset(tool)
        .map(turnout_protocol::credentials::CredentialPreset::from)
        .and_then(|p| p.reads)
        .unwrap_or_else(|| tool.to_owned())
}

/// `auths` with a stored login, not only references to a helper.
fn docker_has_logins(text: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(text).is_ok_and(|v| {
        v["auths"].as_object().is_some_and(|a| {
            a.values()
                .any(|e| e["auth"].as_str().is_some_and(|s| !s.is_empty()))
        })
    })
}

/// What may be shown of `read`.
pub fn masked(mut read: LoginRead) -> LoginRead {
    for v in read.env.values_mut() {
        *v = MASK.to_owned();
    }
    for (path, text) in read.files.iter_mut() {
        *text = agent_setup::mask_file(path, text).0;
    }
    read
}

/// Run `check` with `credential` the way a chat on this node would have it, in a folder of its own.
pub async fn check(
    base: &Path,
    sandbox: bool,
    check: &str,
    credential: Delivered,
) -> anyhow::Result<(bool, String)> {
    let mut folder = ChatFolder::create(base, &format!("check-{}", uuid::Uuid::now_v7()), sandbox)?;
    let secrets = credential.secrets();
    folder.give(credential)?;
    let mut cmd = tokio::process::Command::new("sh");
    cmd.arg("-c")
        .arg(check)
        .current_dir(folder.dir())
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    for k in crate::child_env::private_names() {
        cmd.env_remove(k);
    }
    cmd.envs(folder.env());
    let out = tokio::time::timeout(Duration::from_secs(30), cmd.output())
        .await
        .map_err(|_| anyhow::anyhow!("the check took longer than 30 seconds"))??;
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    let text: String = text.chars().take(4000).collect();
    let text = mask_known(&text, &secrets).unwrap_or(text);
    Ok((out.status.success(), agent_setup::mask_text(&text).0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(h: &Path, p: &str, c: &str) {
        std::fs::create_dir_all(h.join(p).parent().unwrap()).unwrap();
        std::fs::write(h.join(p), c).unwrap();
    }

    #[tokio::test]
    async fn presets_read_what_they_name() {
        let tmp = tempfile::tempdir().unwrap();
        let h = tmp.path();
        put(h, ".cache/huggingface/token", "hf_abcdefghijklmnopqrstu\n");
        put(
            h,
            ".npmrc",
            "color=false\n//registry.npmjs.org/:_authToken=npm_abcdefghijklmnop\n",
        );
        put(
            h,
            ".config/glab-cli/config.yml",
            "hosts:\n  git.example.com:\n    token: glpat-xyz\n",
        );
        put(
            h,
            ".docker/config.json",
            r#"{"auths":{"ghcr.io":{}},"credsStore":"secretservice"}"#,
        );
        put(
            h,
            ".ssh/deploy",
            "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----\n",
        );
        put(h, ".ssh/id_ed25519.pub", "ssh-ed25519 AAAA me");
        put(
            h,
            ".claude/.credentials.json",
            "{\"claudeAiOauth\":{\"accessToken\":\"sk-ant-oat01-abcdefgh\"}}",
        );

        let r = read(h, "hf", None).await.unwrap();
        assert_eq!(r.env["HF_TOKEN"], "hf_abcdefghijklmnopqrstu");
        let r = read(h, "npm", None).await.unwrap();
        assert_eq!(r.env["NPM_TOKEN"], "npm_abcdefghijklmnop");
        assert_eq!(
            r.files[".npmrc"],
            "//registry.npmjs.org/:_authToken=${NPM_TOKEN}\n"
        );
        let r = read(h, "glab", None).await.unwrap();
        assert_eq!(r.env["GITLAB_TOKEN"], "glpat-xyz");
        assert_eq!(r.env["GITLAB_HOST"], "https://git.example.com");
        let r = read(h, "docker", None).await.unwrap();
        assert!(r.files.is_empty() && r.note.unwrap().contains("keyring"));
        let r = read(h, "ssh", Some("deploy")).await.unwrap();
        assert!(r.files[SSH_KEY].contains("PRIVATE KEY"));
        assert!(read(h, "ssh", Some("id_ed25519.pub")).await.is_err());
        assert!(read(h, "ssh", Some("../.npmrc")).await.is_err());
        assert!(read(h, "custom", Some("../etc/passwd")).await.is_err());
        let r = read(h, "custom", Some("~/.npmrc")).await.unwrap();
        assert!(r.files.contains_key(".npmrc"));
        let r = read(h, "claude_code", None).await.unwrap();
        assert!(r.files.contains_key(".claude/.credentials.json"));
        let r = read(h, "aws", None).await.unwrap();
        assert!(r.files.is_empty() && r.note.unwrap().contains("Nothing found"));

        let m = masked(read(h, "claude_code", None).await.unwrap());
        assert!(!m.files[".claude/.credentials.json"].contains("sk-ant"));
        let m = masked(read(h, "hf", None).await.unwrap());
        assert_eq!(m.env["HF_TOKEN"], MASK);
    }

    #[tokio::test]
    async fn checks_run_with_the_credential_and_hide_it() {
        let tmp = tempfile::tempdir().unwrap();
        let d = Delivered {
            id: Default::default(),
            name: "x".into(),
            tool: "custom".into(),
            env: [("MY_TOKEN".to_owned(), "tok-123456789".to_owned())].into(),
            files: [(".docker/config.json".to_owned(), "{}".to_owned())].into(),
        };
        let (ok, out) = check(
            tmp.path(),
            false,
            "echo \"$MY_TOKEN\"; test -f \"$DOCKER_CONFIG/config.json\" && echo found",
            d,
        )
        .await
        .unwrap();
        assert!(ok, "{out}");
        assert!(
            out.contains("found") && !out.contains("tok-123456789"),
            "{out}"
        );
        // The folder is gone afterwards.
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
    }
}
