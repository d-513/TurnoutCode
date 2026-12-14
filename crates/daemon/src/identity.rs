//! iroh node identity at `<state_dir>/node.key` (32 raw bytes, mode `0600`), shared by
//! standalone `turnoutd` and the Desktop app (Smart Attach). OWNER: W4.

use anyhow::Context;
use std::path::Path;

/// Load the node's iroh secret key, creating (and persisting) a fresh one if missing.
///
/// The file holds exactly 32 raw bytes. It is created atomically (temp file + rename) with
/// mode `0600`; an existing key with looser permissions is tightened.
pub async fn load_or_create(path: &Path) -> anyhow::Result<iroh::SecretKey> {
    match tokio::fs::read(path).await {
        Ok(bytes) => {
            let arr: [u8; 32] = bytes.as_slice().try_into().map_err(|_| {
                anyhow::anyhow!(
                    "{} must contain exactly 32 raw bytes (found {})",
                    path.display(),
                    bytes.len()
                )
            })?;
            restrict_permissions(path).await?;
            Ok(iroh::SecretKey::from_bytes(&arr))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let key = iroh::SecretKey::generate();
            write_key(path, &key.to_bytes()).await?;
            tracing::info!(path = %path.display(), endpoint_id = %key.public(), "generated node identity");
            Ok(key)
        }
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

async fn write_key(path: &Path, bytes: &[u8; 32]) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    {
        use tokio::io::AsyncWriteExt;
        let mut opts = tokio::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        opts.mode(0o600);
        let mut f = opts
            .open(&tmp)
            .await
            .with_context(|| format!("creating {}", tmp.display()))?;
        f.write_all(bytes).await?;
        f.sync_all().await?;
    }
    restrict_permissions(&tmp).await?;
    // Another process (Desktop vs standalone) may have raced us: keep the first key.
    if tokio::fs::try_exists(path).await.unwrap_or(false) {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Ok(());
    }
    tokio::fs::rename(&tmp, path).await?;
    Ok(())
}

async fn restrict_permissions(path: &Path) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = tokio::fs::metadata(path).await?;
        if meta.permissions().mode() & 0o077 != 0 {
            tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).await?;
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn key_persists_with_0600() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/node.key");
        let k1 = load_or_create(&path).await.unwrap();
        let k2 = load_or_create(&path).await.unwrap();
        assert_eq!(k1.to_bytes(), k2.to_bytes());
        assert_eq!(k1.public(), k2.public());
        assert_eq!(std::fs::read(&path).unwrap().len(), 32);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
            // Loose permissions get tightened on load.
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            load_or_create(&path).await.unwrap();
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[tokio::test]
    async fn rejects_corrupt_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("node.key");
        std::fs::write(&path, b"short").unwrap();
        assert!(load_or_create(&path).await.is_err());
    }
}
