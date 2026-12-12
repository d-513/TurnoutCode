//! Hub-side blob vault I/O for iroh `BlobPut` / `BlobGet` streams and `MissingBlobs`
//! ("has") queries. Uses the on-disk layout of [`turnout_cas::BlobStore`]
//! (`<root>/<hex[0..2]>/<hex>`); writes stream to `<root>/.tmp/` and are atomically renamed
//! into place only after the BLAKE3 hash and size verify.

use std::collections::HashSet;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use turnout_cas::BlobStore;
use turnout_protocol::cas::BlobHash;

/// Hard cap on a single blob upload (dirty-file vault, not an artifact store).
pub const MAX_BLOB_SIZE: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum VaultError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("size mismatch: declared {declared}, received {received}")]
    SizeMismatch { declared: u64, received: u64 },
    #[error("hash mismatch: expected {expected}, got {actual}")]
    HashMismatch {
        expected: BlobHash,
        actual: BlobHash,
    },
    #[error("blob too large: {0} bytes")]
    TooLarge(u64),
    #[error("blob not found: {0}")]
    NotFound(BlobHash),
}

pub async fn has(store: &BlobStore, hash: &BlobHash) -> bool {
    store.contains(hash).await
}

/// Subset of `hashes` not in the vault (order preserved, deduplicated).
pub async fn missing(store: &BlobStore, hashes: &[BlobHash]) -> Vec<BlobHash> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for h in hashes {
        if seen.insert(h) && !store.contains(h).await {
            out.push(h.clone());
        }
    }
    out
}

/// Stream exactly `size` bytes from `reader` into the vault, verifying `expected`.
/// Idempotent: if the blob already exists the verified temp file is discarded.
pub async fn put_stream<R: AsyncRead + Unpin>(
    store: &BlobStore,
    expected: &BlobHash,
    size: u64,
    reader: R,
) -> Result<u64, VaultError> {
    if size > MAX_BLOB_SIZE {
        return Err(VaultError::TooLarge(size));
    }
    let tmp_dir = store.root().join(".tmp");
    tokio::fs::create_dir_all(&tmp_dir).await?;
    let tmp = tmp_dir.join(uuid::Uuid::now_v7().to_string());
    let res = write_verified(&tmp, expected, size, reader).await;
    if let Err(e) = res {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(e);
    }
    let dest = store.blob_path(expected);
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    if tokio::fs::try_exists(&dest).await.unwrap_or(false) {
        let _ = tokio::fs::remove_file(&tmp).await;
    } else {
        tokio::fs::rename(&tmp, &dest).await?;
    }
    Ok(size)
}

async fn write_verified<R: AsyncRead + Unpin>(
    tmp: &std::path::Path,
    expected: &BlobHash,
    size: u64,
    reader: R,
) -> Result<(), VaultError> {
    let mut file = tokio::fs::File::create(tmp).await?;
    let mut hasher = blake3::Hasher::new();
    // Read one byte past `size` to detect oversend.
    let mut limited = reader.take(size + 1);
    let mut buf = vec![0u8; 64 * 1024];
    let mut received = 0u64;
    loop {
        let n = limited.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        received += n as u64;
        if received > size {
            return Err(VaultError::SizeMismatch {
                declared: size,
                received,
            });
        }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n]).await?;
    }
    if received != size {
        return Err(VaultError::SizeMismatch {
            declared: size,
            received,
        });
    }
    let actual = BlobHash::from_bytes(*hasher.finalize().as_bytes());
    if &actual != expected {
        return Err(VaultError::HashMismatch {
            expected: expected.clone(),
            actual,
        });
    }
    file.flush().await?;
    file.sync_all().await?;
    Ok(())
}

/// Open a blob for streaming. Returns `(file, size)`.
pub async fn open(
    store: &BlobStore,
    hash: &BlobHash,
) -> Result<(tokio::fs::File, u64), VaultError> {
    match tokio::fs::File::open(store.blob_path(hash)).await {
        Ok(f) => {
            let len = f.metadata().await?.len();
            Ok((f, len))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Err(VaultError::NotFound(hash.clone()))
        }
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(b: &[u8]) -> BlobHash {
        BlobHash::from_bytes(*blake3::hash(b).as_bytes())
    }

    #[tokio::test]
    async fn put_get_missing() {
        let tmp = tempfile::tempdir().unwrap();
        let store = BlobStore::open(tmp.path()).await.unwrap();
        let data = b"hello vault";
        let hash = h(data);
        assert_eq!(
            missing(&store, &[hash.clone(), hash.clone()]).await,
            vec![hash.clone()]
        );
        put_stream(&store, &hash, data.len() as u64, &data[..])
            .await
            .unwrap();
        assert!(has(&store, &hash).await);
        assert!(
            missing(&store, std::slice::from_ref(&hash))
                .await
                .is_empty()
        );
        // Idempotent.
        put_stream(&store, &hash, data.len() as u64, &data[..])
            .await
            .unwrap();
        let (mut f, len) = open(&store, &hash).await.unwrap();
        assert_eq!(len, data.len() as u64);
        let mut back = Vec::new();
        f.read_to_end(&mut back).await.unwrap();
        assert_eq!(back, data);

        let bad = h(b"other");
        assert!(matches!(
            put_stream(&store, &bad, data.len() as u64, &data[..]).await,
            Err(VaultError::HashMismatch { .. })
        ));
        assert!(matches!(
            put_stream(&store, &hash, 3, &data[..]).await,
            Err(VaultError::SizeMismatch { .. })
        ));
        assert!(matches!(
            put_stream(&store, &hash, 100, &data[..]).await,
            Err(VaultError::SizeMismatch { .. })
        ));
        assert!(!has(&store, &bad).await);
        assert!(matches!(
            open(&store, &bad).await,
            Err(VaultError::NotFound(_))
        ));
        // No temp files left behind.
        let mut rd = tokio::fs::read_dir(tmp.path().join(".tmp")).await.unwrap();
        assert!(rd.next_entry().await.unwrap().is_none());
    }
}
