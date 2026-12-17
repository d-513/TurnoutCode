//! The Hub's SSH key for Git: `<data_dir>/ssh/git_key` (+ `.pub`), and `known_hosts` next to it.
//! While there is a key, the Hub's own fetches and pushes to origin over ssh use only it
//! (`IdentitiesOnly`), and hosts are trusted on first use into that `known_hosts`. A folder's own
//! remote keeps the folder's ssh setup. Made and read with the system `ssh-keygen`.

use super::RepoStore;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::process::Command;
use turnout_protocol::api::GitSshKey;

const KEY: &str = "git_key";

/// Who a `git` that talks to another computer is for.
#[derive(Clone, Copy, Debug)]
pub enum Ssh<'a> {
    /// The project's origin: the Hub's key if it has one, else the Hub user's ssh setup.
    Hub,
    /// The remote of a folder the project was imported from, with that folder's
    /// `core.sshCommand` if it has one.
    Folder(Option<&'a str>),
}

impl RepoStore {
    fn key_path(&self) -> PathBuf {
        self.ssh_dir.join(KEY)
    }

    /// `-o` options for the Hub's key, if there is one. Options given earlier win in ssh, so a
    /// command the user configured keeps its own choices.
    pub(super) fn hub_ssh_options(&self) -> Option<String> {
        let key = self.key_path();
        key.is_file().then(|| {
            format!(
                "-i {} -o IdentitiesOnly=yes -o IdentityAgent=none -o UserKnownHostsFile={} \
                 -o StrictHostKeyChecking=accept-new",
                quote(&key),
                quote(&self.ssh_dir.join("known_hosts"))
            )
        })
    }

    /// The public half of the Hub's key, if there is one.
    pub async fn ssh_key(&self) -> anyhow::Result<Option<GitSshKey>> {
        if !self.key_path().is_file() {
            return Ok(None);
        }
        Ok(Some(describe(&self.key_path()).await?))
    }

    /// Use `private_key`, or make a new ed25519 key. Replaces the one there was only once the
    /// new one is known to work.
    pub async fn set_ssh_key(&self, private_key: Option<&str>) -> anyhow::Result<GitSshKey> {
        make_private_dir(&self.ssh_dir).await?;
        let tmp = self.ssh_dir.join(format!(".{KEY}.new"));
        let tmp_pub = with_pub(&tmp);
        let _ = tokio::fs::remove_file(&tmp).await;
        let _ = tokio::fs::remove_file(&tmp_pub).await;
        let made = async {
            match private_key {
                None => {
                    keygen(
                        &["-q", "-t", "ed25519", "-N", "", "-C", "turnout-hub", "-f"],
                        &tmp,
                    )
                    .await?;
                }
                Some(text) => {
                    let mut text = text.trim().replace("\r\n", "\n");
                    anyhow::ensure!(
                        text.starts_with("-----BEGIN ") && text.contains("PRIVATE KEY-----"),
                        "that is not a private key: it starts with -----BEGIN … PRIVATE KEY-----"
                    );
                    // OpenSSH refuses a key file without the last line break.
                    text.push('\n');
                    write_private(&tmp, text.as_bytes()).await?;
                    let public = keygen(&["-y", "-P", "", "-f"], &tmp).await.map_err(|_| {
                        anyhow::anyhow!(
                            "ssh can't read that key. If it has a passphrase, remove it \
                             (ssh-keygen -p -N \"\" -f <file>) and paste it again"
                        )
                    })?;
                    tokio::fs::write(&tmp_pub, format!("{}\n", public.trim())).await?;
                }
            }
            describe(&tmp).await
        };
        match made.await {
            Ok(key) => {
                tokio::fs::rename(&tmp_pub, with_pub(&self.key_path())).await?;
                tokio::fs::rename(&tmp, self.key_path()).await?;
                Ok(key)
            }
            Err(e) => {
                let _ = tokio::fs::remove_file(&tmp).await;
                let _ = tokio::fs::remove_file(&tmp_pub).await;
                Err(e)
            }
        }
    }

    /// Forget the key (the known hosts stay). The Hub's `git` goes back to its user's ssh setup.
    pub async fn delete_ssh_key(&self) -> anyhow::Result<()> {
        for p in [self.key_path(), with_pub(&self.key_path())] {
            match tokio::fs::remove_file(&p).await {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        Ok(())
    }
}

fn with_pub(key: &Path) -> PathBuf {
    let mut s = key.as_os_str().to_owned();
    s.push(".pub");
    PathBuf::from(s)
}

/// Public key and fingerprint of the key at `key` (its `.pub` must be there).
async fn describe(key: &Path) -> anyhow::Result<GitSshKey> {
    let public_key = tokio::fs::read_to_string(with_pub(key))
        .await?
        .trim()
        .to_owned();
    let line = keygen(&["-l", "-f"], &with_pub(key)).await?;
    let fingerprint = line
        .split_whitespace()
        .nth(1)
        .unwrap_or_default()
        .to_owned();
    Ok(GitSshKey {
        public_key,
        fingerprint,
    })
}

/// `ssh-keygen <args> <file>` → stdout.
async fn keygen(args: &[&str], file: &Path) -> anyhow::Result<String> {
    let out = Command::new("ssh-keygen")
        .args(args)
        .arg(file)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => {
                anyhow::anyhow!("ssh-keygen isn't installed on the Hub's computer")
            }
            _ => e.into(),
        })?;
    anyhow::ensure!(
        out.status.success(),
        "ssh-keygen failed: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

async fn make_private_dir(dir: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    tokio::fs::create_dir_all(dir).await?;
    tokio::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).await?;
    Ok(())
}

async fn write_private(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    use tokio::io::AsyncWriteExt;
    let mut f = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .await?;
    f.write_all(bytes).await?;
    f.flush().await?;
    Ok(())
}

/// For `GIT_SSH_COMMAND`, which git runs through the shell.
fn quote(p: &Path) -> String {
    format!("'{}'", p.display().to_string().replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn make_paste_and_forget() {
        let dir = tempfile::tempdir().unwrap();
        let repos = RepoStore::new(dir.path().join("repos"));
        assert!(repos.ssh_key().await.unwrap().is_none());
        assert!(repos.hub_ssh_options().is_none());

        let made = repos.set_ssh_key(None).await.unwrap();
        assert!(made.public_key.starts_with("ssh-ed25519 "), "{made:?}");
        assert!(made.fingerprint.starts_with("SHA256:"), "{made:?}");
        assert_eq!(repos.ssh_key().await.unwrap(), Some(made.clone()));
        let opts = repos.hub_ssh_options().unwrap();
        assert!(opts.contains("IdentitiesOnly=yes"), "{opts}");

        // The same private key pasted back gives the same public key.
        let private = std::fs::read_to_string(dir.path().join("ssh/git_key")).unwrap();
        let pasted = repos
            .set_ssh_key(Some(&format!("\n{}", private.trim())))
            .await
            .unwrap();
        assert_eq!(pasted.fingerprint, made.fingerprint);

        // Nonsense changes nothing.
        let err = repos
            .set_ssh_key(Some("ssh-ed25519 AAAA"))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("not a private key"), "{err}");
        let broken = "-----BEGIN OPENSSH PRIVATE KEY-----\nnope\n-----END OPENSSH PRIVATE KEY-----";
        assert!(repos.set_ssh_key(Some(broken)).await.is_err());
        assert_eq!(repos.ssh_key().await.unwrap(), Some(made));

        repos.delete_ssh_key().await.unwrap();
        assert!(repos.ssh_key().await.unwrap().is_none());
        assert!(repos.hub_ssh_options().is_none());
    }
}
