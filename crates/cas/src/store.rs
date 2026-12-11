//! On-disk BLAKE3 blob store. Layout: `<root>/<hex[0..2]>/<hex>`; writes are atomic
//! (temp file + rename) and verified against the expected hash.
//!
//! OWNER: workstream W1 (cas). Signatures are a shared contract — Hub (`vault`, transport
//! BlobPut/BlobGet) and daemon (`runner::cas_sync`) call them.

use crate::{CasError, Result};
use std::path::{Path, PathBuf};
use tokio::io::AsyncRead;
use turnout_protocol::cas::BlobHash;

#[derive(Clone, Debug)]
pub struct BlobStore {
    root: PathBuf,
}

impl BlobStore {
    /// Open (creating directories if needed).
    pub async fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        tokio::fs::create_dir_all(&root).await?;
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

    pub async fn contains(&self, hash: &BlobHash) -> bool {
        tokio::fs::try_exists(self.blob_path(hash))
            .await
            .unwrap_or(false)
    }

    /// Subset of `hashes` not present in the store (order preserved, deduplicated).
    pub async fn missing(&self, hashes: &[BlobHash]) -> Vec<BlobHash> {
        let _ = hashes;
        todo!("W1: BlobStore::missing")
    }

    /// Store bytes; returns their hash. Idempotent.
    pub async fn put_bytes(&self, bytes: &[u8]) -> Result<BlobHash> {
        let _ = bytes;
        Err(CasError::NotImplemented("BlobStore::put_bytes"))
    }

    /// Hash + store a file from disk (streaming). Idempotent.
    pub async fn put_file(&self, path: &Path) -> Result<BlobHash> {
        let _ = path;
        Err(CasError::NotImplemented("BlobStore::put_file"))
    }

    /// Stream `reader` into the store, verifying it hashes to `expected`.
    /// Used by the Hub for iroh `BlobPut` and by daemons downloading via `BlobGet`.
    pub async fn put_verified<R: AsyncRead + Unpin + Send>(
        &self,
        expected: &BlobHash,
        reader: R,
    ) -> Result<u64> {
        let _ = (expected, reader);
        Err(CasError::NotImplemented("BlobStore::put_verified"))
    }

    /// Open a blob for streaming reads. Returns `(file, size)`.
    pub async fn open_blob(&self, hash: &BlobHash) -> Result<(tokio::fs::File, u64)> {
        let _ = hash;
        Err(CasError::NotImplemented("BlobStore::open_blob"))
    }

    pub async fn read_bytes(&self, hash: &BlobHash) -> Result<Vec<u8>> {
        let _ = hash;
        Err(CasError::NotImplemented("BlobStore::read_bytes"))
    }
}
