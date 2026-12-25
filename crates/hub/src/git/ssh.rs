//! Per-user SSH keys for Git: `<data_dir>/ssh/<user_id>.key` (+ `.pub`), and
//! `<user_id>.known_hosts` next to it.
//! While a user has a key, the Hub's fetches and pushes to origin over ssh for that user's
//! projects use only that user's key (`IdentitiesOnly`). Made and read with system `ssh-keygen`.

use super::RepoStore;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::process::Command;
use turnout_protocol::{
    api::GitSshKey,
    ids::{ProjectId, UserId},
};

/// Who a `git` that talks to another computer is for.
#[derive(Clone, Copy, Debug)]
pub enum Ssh<'a> {
    /// The project's origin: the owning user's key if they have one, else the Hub user's ssh setup.
    Hub,
    /// The remote of a folder the project was imported from, with that folder's
    /// `core.sshCommand` if it has one.
    Folder(Option<&'a str>),
}

impl RepoStore {
    fn key_path(&self, owner: UserId) -> PathBuf {
        self.ssh_dir.join(format!("{owner}.key"))
    }

    fn known_hosts_path(&self, owner: UserId) -> PathBuf {
        self.ssh_dir.join(format!("{owner}.known_hosts"))
    }

    /// Migrate a legacy single-user `<data_dir>/ssh/git_key` to `<admin_id>.key` on startup.
    pub async fn migrate_legacy_ssh_key(&self, admin: UserId) -> anyhow::Result<()> {
        let legacy = self.ssh_dir.join("git_key");
        let dest = self.key_path(admin);
        if legacy.is_file() && !dest.is_file() {
            tokio::fs::rename(&legacy, &dest).await?;
            let legacy_pub = with_pub(&legacy);
            if legacy_pub.is_file() {
                let _ = tokio::fs::rename(&legacy_pub, with_pub(&dest)).await;
            }
            let legacy_kh = self.ssh_dir.join("known_hosts");
            let dest_kh = self.known_hosts_path(admin);
            if legacy_kh.is_file() && !dest_kh.is_file() {
                let _ = tokio::fs::rename(&legacy_kh, &dest_kh).await;
            }
        }
        Ok(())
    }

    /// `-o` options for the owning user's key on `project_id`, if they have one.
    pub(super) fn hub_ssh_options(&self, project_id: ProjectId) -> Option<String> {
        let owner = self.project_owner(project_id)?;
        self.user_ssh_options(owner)
    }

    pub(super) fn user_ssh_options(&self, owner: UserId) -> Option<String> {
        let key = self.key_path(owner);
        key.is_file().then(|| {
            format!(
                "-i {} -o IdentitiesOnly=yes -o IdentityAgent=none -o UserKnownHostsFile={} \
                 -o StrictHostKeyChecking=accept-new",
                quote(&key),
                quote(&self.known_hosts_path(owner))
            )
        })
    }

    /// The public half of `owner`'s SSH key, if they have one.
    pub async fn ssh_key(&self, owner: UserId) -> anyhow::Result<Option<GitSshKey>> {
        let path = self.key_path(owner);
        if !path.is_file() {
            return Ok(None);
        }
        Ok(Some(describe(&path).await?))
    }

    /// Use `private_key`, or make a new ed25519 key for `owner`. Replaces the old one only once
    /// the new one is known to work.
    pub async fn set_ssh_key(
        &self,
        owner: UserId,
        private_key: Option<&str>,
    ) -> anyhow::Result<GitSshKey> {
        make_private_dir(&self.ssh_dir).await?;
        let dest = self.key_path(owner);
        let tmp = self.ssh_dir.join(format!(".{owner}.key.new"));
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
                tokio::fs::rename(&tmp_pub, with_pub(&dest)).await?;
                tokio::fs::rename(&tmp, &dest).await?;
                Ok(key)
            }
            Err(e) => {
                let _ = tokio::fs::remove_file(&tmp).await;
                let _ = tokio::fs::remove_file(&tmp_pub).await;
                Err(e)
            }
        }
    }

    /// Forget `owner`'s key (the known hosts stay).
    pub async fn delete_ssh_key(&self, owner: UserId) -> anyhow::Result<()> {
        let dest = self.key_path(owner);
        for p in [dest.clone(), with_pub(&dest)] {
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
        let uid = UserId::new();
        let other = UserId::new();
        assert!(repos.ssh_key(uid).await.unwrap().is_none());
        assert!(repos.user_ssh_options(uid).is_none());

        let made = repos.set_ssh_key(uid, None).await.unwrap();
        assert!(made.public_key.starts_with("ssh-ed25519 "), "{made:?}");
        assert!(made.fingerprint.starts_with("SHA256:"), "{made:?}");
        assert_eq!(repos.ssh_key(uid).await.unwrap(), Some(made.clone()));
        assert!(repos.ssh_key(other).await.unwrap().is_none());
        let opts = repos.user_ssh_options(uid).unwrap();
        assert!(opts.contains("IdentitiesOnly=yes"), "{opts}");

        // The same private key pasted back gives the same public key.
        let private = std::fs::read_to_string(dir.path().join(format!("ssh/{uid}.key"))).unwrap();
        let pasted = repos
            .set_ssh_key(uid, Some(&format!("\n{}", private.trim())))
            .await
            .unwrap();
        assert_eq!(pasted.fingerprint, made.fingerprint);

        // Nonsense changes nothing.
        let err = repos
            .set_ssh_key(uid, Some("ssh-ed25519 AAAA"))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("not a private key"), "{err}");
        let broken = "-----BEGIN OPENSSH PRIVATE KEY-----\nnope\n-----END OPENSSH PRIVATE KEY-----";
        assert!(repos.set_ssh_key(uid, Some(broken)).await.is_err());
        assert_eq!(repos.ssh_key(uid).await.unwrap(), Some(made));

        repos.delete_ssh_key(uid).await.unwrap();
        assert!(repos.ssh_key(uid).await.unwrap().is_none());
        assert!(repos.user_ssh_options(uid).is_none());
    }
}
