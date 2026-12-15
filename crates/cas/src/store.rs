//! On-disk BLAKE3 blob store. Layout: `<root>/<hex[0..2]>/<hex>`; writes are atomic
//! (temp file + rename) and verified against the expected hash.
//!
//! OWNER: workstream W1 (cas). Signatures are a shared contract — Hub (`vault`, transport
//! BlobPut/BlobGet) and daemon (`runner::cas_sync`) call them.

use crate::{CasError, Result, hash_bytes};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use turnout_protocol::cas::{BLOB_HASH_PREFIX, BlobHash};

/// Temp files live inside the store root so `rename` never crosses filesystems.
const TMP_DIR: &str = "tmp";
const CHUNK: usize = 64 * 1024;

/// Blobs arrive before the manifest that refers to them. Until this long after they were last
/// stored or asked for, [`BlobStore::sweep`] callers must leave them alone.
pub const GRACE: Duration = Duration::from_secs(60 * 60);

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug)]
pub struct BlobStore {
    root: PathBuf,
}

impl BlobStore {
    /// Open (creating directories if needed).
    pub async fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        tokio::fs::create_dir_all(root.join(TMP_DIR)).await?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Path where `hash` is (or would be) stored.
    pub fn blob_path(&self, hash: &BlobHash) -> PathBuf {
        let hex = hash.hex();
        self.root.join(&hex[..2]).join(hex)
    }

    /// Whoever asks is about to refer to the blob, so it counts as new again (see [`GRACE`]).
    pub async fn contains(&self, hash: &BlobHash) -> bool {
        let path = self.blob_path(hash);
        let Ok(meta) = tokio::fs::metadata(&path).await else {
            return false;
        };
        let aged = |t: SystemTime| t.elapsed().is_ok_and(|age| age > GRACE / 4);
        if meta.modified().is_ok_and(aged) {
            let _ = tokio::task::spawn_blocking(move || {
                std::fs::File::open(path)?.set_modified(SystemTime::now())
            })
            .await;
        }
        true
    }

    /// Delete the blobs that are not in `keep` and older than `grace`, and leftovers of broken
    /// uploads. Returns how many bytes that freed.
    pub async fn sweep(&self, keep: HashSet<BlobHash>, grace: Duration) -> Result<u64> {
        let root = self.root.clone();
        tokio::task::spawn_blocking(move || {
            let mut freed = 0;
            for dir in std::fs::read_dir(&root)? {
                let dir = dir?;
                if !dir.file_type()?.is_dir() {
                    continue;
                }
                for f in std::fs::read_dir(dir.path())? {
                    let f = f?;
                    let name = format!("{BLOB_HASH_PREFIX}{}", f.file_name().to_string_lossy());
                    if name.parse().is_ok_and(|h: BlobHash| keep.contains(&h)) {
                        continue;
                    }
                    let Ok(meta) = f.metadata() else { continue };
                    let old = meta.modified()?.elapsed().is_ok_and(|age| age >= grace);
                    if meta.is_file() && old && std::fs::remove_file(f.path()).is_ok() {
                        freed += meta.len();
                    }
                }
            }
            Ok(freed)
        })
        .await
        .map_err(|e| CasError::Io(std::io::Error::other(e)))?
    }

    /// Subset of `hashes` not present in the store (order preserved, deduplicated).
    pub async fn missing(&self, hashes: &[BlobHash]) -> Vec<BlobHash> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for h in hashes {
            if seen.insert(h) && !self.contains(h).await {
                out.push(h.clone());
            }
        }
        out
    }

    /// Store bytes; returns their hash. Idempotent.
    pub async fn put_bytes(&self, bytes: &[u8]) -> Result<BlobHash> {
        let hash = hash_bytes(bytes);
        if self.contains(&hash).await {
            return Ok(hash);
        }
        let (tmp, mut f) = self.temp_file().await?;
        let res = async {
            f.write_all(bytes).await?;
            f.sync_all().await?;
            drop(f);
            self.commit_temp(&tmp, &hash).await
        }
        .await;
        cleanup_on_err(&tmp, res).await?;
        Ok(hash)
    }

    /// Hash + store a file from disk (streaming). Idempotent.
    pub async fn put_file(&self, path: &Path) -> Result<BlobHash> {
        let src = tokio::fs::File::open(path).await?;
        let (tmp, dst) = self.temp_file().await?;
        let res = async {
            let (hash, _) = copy_hashing(src, dst).await?;
            if self.contains(&hash).await {
                let _ = tokio::fs::remove_file(&tmp).await;
            } else {
                self.commit_temp(&tmp, &hash).await?;
            }
            Ok(hash)
        }
        .await;
        cleanup_on_err(&tmp, res).await
    }

    /// Stream `reader` into the store, verifying it hashes to `expected`.
    /// Used by the Hub for iroh `BlobPut` and by daemons downloading via `BlobGet`.
    /// Returns the number of bytes received.
    pub async fn put_verified<R: AsyncRead + Unpin + Send>(
        &self,
        expected: &BlobHash,
        reader: R,
    ) -> Result<u64> {
        let (tmp, dst) = self.temp_file().await?;
        let res = async {
            let (actual, n) = copy_hashing(reader, dst).await?;
            if &actual != expected {
                return Err(CasError::HashMismatch {
                    expected: expected.clone(),
                    actual,
                });
            }
            if self.contains(expected).await {
                let _ = tokio::fs::remove_file(&tmp).await;
            } else {
                self.commit_temp(&tmp, expected).await?;
            }
            Ok(n)
        }
        .await;
        cleanup_on_err(&tmp, res).await
    }

    /// Open a blob for streaming reads. Returns `(file, size)`.
    pub async fn open_blob(&self, hash: &BlobHash) -> Result<(tokio::fs::File, u64)> {
        let f = match tokio::fs::File::open(self.blob_path(hash)).await {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(CasError::BlobNotFound(hash.clone()));
            }
            Err(e) => return Err(e.into()),
        };
        let len = f.metadata().await?.len();
        Ok((f, len))
    }

    /// Read a whole blob, verifying its content still hashes to `hash`.
    pub async fn read_bytes(&self, hash: &BlobHash) -> Result<Vec<u8>> {
        let bytes = match tokio::fs::read(self.blob_path(hash)).await {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(CasError::BlobNotFound(hash.clone()));
            }
            Err(e) => return Err(e.into()),
        };
        let actual = hash_bytes(&bytes);
        if &actual != hash {
            return Err(CasError::HashMismatch {
                expected: hash.clone(),
                actual,
            });
        }
        Ok(bytes)
    }

    /// Re-hash a stored blob. `Ok(false)` if missing or corrupt.
    pub async fn verify(&self, hash: &BlobHash) -> Result<bool> {
        match self.read_bytes(hash).await {
            Ok(_) => Ok(true),
            Err(CasError::BlobNotFound(_) | CasError::HashMismatch { .. }) => Ok(false),
            Err(e) => Err(e),
        }
    }

    async fn temp_file(&self) -> Result<(PathBuf, tokio::fs::File)> {
        let dir = self.root.join(TMP_DIR);
        tokio::fs::create_dir_all(&dir).await?;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let name = format!(
            "{}-{}-{}.tmp",
            std::process::id(),
            nanos,
            TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let path = dir.join(name);
        let f = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .await?;
        Ok((path, f))
    }

    async fn commit_temp(&self, tmp: &Path, hash: &BlobHash) -> Result<()> {
        let dst = self.blob_path(hash);
        if let Some(parent) = dst.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::rename(tmp, &dst).await?;
        Ok(())
    }
}

async fn cleanup_on_err<T>(tmp: &Path, res: Result<T>) -> Result<T> {
    if res.is_err() {
        let _ = tokio::fs::remove_file(tmp).await;
    }
    res
}

/// Copy `reader` into `dst`, hashing on the way. Returns `(hash, bytes)`; fsyncs `dst`.
async fn copy_hashing<R: AsyncRead + Unpin>(
    mut reader: R,
    mut dst: tokio::fs::File,
) -> Result<(BlobHash, u64)> {
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; CHUNK];
    let mut total = 0u64;
    loop {
        let n = reader.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        dst.write_all(&buf[..n]).await?;
        total += n as u64;
    }
    dst.flush().await?;
    dst.sync_all().await?;
    Ok((BlobHash::from_bytes(*hasher.finalize().as_bytes()), total))
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn store() -> (tempfile::TempDir, BlobStore) {
        let dir = tempfile::tempdir().unwrap();
        let s = BlobStore::open(dir.path().join("vault")).await.unwrap();
        (dir, s)
    }

    #[tokio::test]
    async fn put_and_read_roundtrip() {
        let (_d, s) = store().await;
        let h = s.put_bytes(b"hello").await.unwrap();
        assert_eq!(h, hash_bytes(b"hello"));
        assert!(s.contains(&h).await);
        assert_eq!(s.read_bytes(&h).await.unwrap(), b"hello");
        let p = s.blob_path(&h);
        assert!(p.starts_with(s.root().join(&h.hex()[..2])));
        // idempotent
        assert_eq!(s.put_bytes(b"hello").await.unwrap(), h);
        let (_f, len) = s.open_blob(&h).await.unwrap();
        assert_eq!(len, 5);
        assert!(s.verify(&h).await.unwrap());
    }

    #[tokio::test]
    async fn empty_blob() {
        let (_d, s) = store().await;
        let h = s.put_bytes(b"").await.unwrap();
        assert_eq!(s.read_bytes(&h).await.unwrap(), b"");
    }

    #[tokio::test]
    async fn put_file_streams_large() {
        let (d, s) = store().await;
        let data: Vec<u8> = (0..(3 * CHUNK + 17)).map(|i| (i % 251) as u8).collect();
        let p = d.path().join("big.bin");
        std::fs::write(&p, &data).unwrap();
        let h = s.put_file(&p).await.unwrap();
        assert_eq!(h, hash_bytes(&data));
        assert_eq!(s.read_bytes(&h).await.unwrap(), data);
        // second put of same content leaves no temp files behind
        s.put_file(&p).await.unwrap();
        assert_eq!(
            std::fs::read_dir(s.root().join(TMP_DIR)).unwrap().count(),
            0
        );
    }

    #[tokio::test]
    async fn put_verified_accepts_and_rejects() {
        let (_d, s) = store().await;
        let good = hash_bytes(b"payload");
        let n = s.put_verified(&good, &b"payload"[..]).await.unwrap();
        assert_eq!(n, 7);
        assert!(s.contains(&good).await);

        let wrong = hash_bytes(b"other");
        let err = s.put_verified(&wrong, &b"payload!"[..]).await.unwrap_err();
        assert!(matches!(err, CasError::HashMismatch { .. }));
        assert!(!s.contains(&wrong).await);
        assert_eq!(
            std::fs::read_dir(s.root().join(TMP_DIR)).unwrap().count(),
            0
        );
    }

    #[tokio::test]
    async fn missing_dedups_and_preserves_order() {
        let (_d, s) = store().await;
        let a = s.put_bytes(b"a").await.unwrap();
        let b = hash_bytes(b"b");
        let c = hash_bytes(b"c");
        let m = s
            .missing(&[c.clone(), a.clone(), b.clone(), c.clone(), a])
            .await;
        assert_eq!(m, vec![c, b]);
    }

    #[tokio::test]
    async fn sweep_spares_what_is_kept_or_new() {
        let (_d, s) = store().await;
        let age = |h: &BlobHash| {
            let f = std::fs::File::open(s.blob_path(h)).unwrap();
            f.set_modified(SystemTime::now() - 2 * GRACE).unwrap();
        };
        let kept = s.put_bytes(b"kept").await.unwrap();
        let old = s.put_bytes(b"old").await.unwrap();
        let wanted = s.put_bytes(b"wanted").await.unwrap();
        let new = s.put_bytes(b"new").await.unwrap();
        for path in [&kept, &old, &wanted] {
            age(path);
        }
        // Somebody is about to commit a manifest with it.
        assert!(s.missing(std::slice::from_ref(&wanted)).await.is_empty());

        let keep = HashSet::from([kept.clone()]);
        assert_eq!(s.sweep(keep.clone(), GRACE).await.unwrap(), 3);
        let all = [old.clone(), kept.clone(), wanted, new];
        assert_eq!(s.missing(&all).await, vec![old]);
        std::fs::write(s.root().join(TMP_DIR).join("broken.tmp"), "xy").unwrap();
        assert_eq!(s.sweep(keep, Duration::ZERO).await.unwrap(), 6 + 3 + 2);
        assert!(s.contains(&kept).await);
    }

    #[tokio::test]
    async fn not_found_and_corruption() {
        let (_d, s) = store().await;
        let h = hash_bytes(b"nope");
        assert!(matches!(
            s.read_bytes(&h).await,
            Err(CasError::BlobNotFound(_))
        ));
        assert!(matches!(
            s.open_blob(&h).await,
            Err(CasError::BlobNotFound(_))
        ));
        let h = s.put_bytes(b"orig").await.unwrap();
        std::fs::write(s.blob_path(&h), b"tampered").unwrap();
        assert!(matches!(
            s.read_bytes(&h).await,
            Err(CasError::HashMismatch { .. })
        ));
        assert!(!s.verify(&h).await.unwrap());
    }
}
