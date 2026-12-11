//! # turnout-cas
//!
//! Layer 2 of the two-layer sync (blueprint §4): the BLAKE3 CAS vault for the **dirty
//! working tree only**. Used by the Hub (authoritative vault) and by `turnoutd` (local
//! blob cache + snapshot/hydrate).
//!
//! * [`store::BlobStore`] — on-disk blob store at `<root>/<hex[0..2]>/<hex>`.
//! * [`walker`] — `git status --porcelain -z -uall` parser -> [`walker::DirtyTree`].
//! * [`snapshot`] — build a [`turnout_protocol::cas::CasManifest`] from a worktree.
//! * [`hydrate`] — apply a manifest onto a worktree checked out at `base_commit`.
//!
//! Never stores `.git` objects or build artifacts. All git access goes through the system
//! `git` binary (`tokio::process::Command`) for 100% `.gitignore` fidelity.

pub mod hydrate;
pub mod snapshot;
pub mod store;
pub mod walker;

pub use store::BlobStore;

#[derive(Debug, thiserror::Error)]
pub enum CasError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("git command failed: {cmd}: {stderr}")]
    Git { cmd: String, stderr: String },
    #[error("blob not found: {0}")]
    BlobNotFound(turnout_protocol::cas::BlobHash),
    #[error("hash mismatch: expected {expected}, got {actual}")]
    HashMismatch {
        expected: turnout_protocol::cas::BlobHash,
        actual: turnout_protocol::cas::BlobHash,
    },
    #[error("invalid path in manifest: {0}")]
    InvalidPath(String),
    #[error("not implemented: {0}")]
    NotImplemented(&'static str),
}

pub type Result<T, E = CasError> = std::result::Result<T, E>;

/// Hash bytes into a [`turnout_protocol::cas::BlobHash`].
pub fn hash_bytes(bytes: &[u8]) -> turnout_protocol::cas::BlobHash {
    turnout_protocol::cas::BlobHash::from_bytes(*blake3::hash(bytes).as_bytes())
}
