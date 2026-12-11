//! BLAKE3 CAS manifest (blueprint §4, Layer 2). Describes the *dirty working tree only*
//! relative to `base_commit`. Never contains `.git` objects or build artifacts.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

/// Content address of a blob: `"blake3:<64 lowercase hex chars>"`.
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, specta::Type,
)]
#[serde(try_from = "String", into = "String")]
pub struct BlobHash(String);

pub const BLOB_HASH_PREFIX: &str = "blake3:";

#[derive(Debug, Clone, thiserror::Error)]
#[error("invalid blob hash {0:?} (expected \"blake3:<64 hex>\")")]
pub struct InvalidBlobHash(pub String);

impl BlobHash {
    /// Build from raw 32-byte BLAKE3 digest.
    pub fn from_bytes(digest: [u8; 32]) -> Self {
        let mut s = String::with_capacity(BLOB_HASH_PREFIX.len() + 64);
        s.push_str(BLOB_HASH_PREFIX);
        for b in digest {
            s.push_str(&format!("{b:02x}"));
        }
        Self(s)
    }
    /// The 64-char hex part (used as the on-disk blob filename).
    pub fn hex(&self) -> &str {
        &self.0[BLOB_HASH_PREFIX.len()..]
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for BlobHash {
    type Err = InvalidBlobHash;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let hex = s
            .strip_prefix(BLOB_HASH_PREFIX)
            .ok_or_else(|| InvalidBlobHash(s.into()))?;
        if hex.len() == 64
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            Ok(Self(s.to_owned()))
        } else {
            Err(InvalidBlobHash(s.into()))
        }
    }
}
impl TryFrom<String> for BlobHash {
    type Error = InvalidBlobHash;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        s.parse()
    }
}
impl From<BlobHash> for String {
    fn from(h: BlobHash) -> String {
        h.0
    }
}
impl fmt::Display for BlobHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Monotonic dirty-tree snapshot for `(project, branch)`. Stored as
/// `cas_snapshots.manifest_json`. Paths are repo-relative, `/`-separated.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct CasManifest {
    /// Monotonic per `(project, branch)`; strictly increasing.
    #[specta(type = specta_typescript::Number)]
    pub seq: i64,
    pub branch: String,
    /// Commit the dirty tree applies on top of (must exist in the Hub bare repo).
    pub base_commit: String,
    /// Modified + untracked files (respecting `.gitignore`).
    pub files: BTreeMap<String, BlobHash>,
    /// Tracked files deleted in the working tree.
    pub deleted: Vec<String>,
    /// `.turnout.toml` `include_ignored` files (e.g. `.env.local`).
    pub env_files: BTreeMap<String, BlobHash>,
}

impl CasManifest {
    /// Every blob referenced by this manifest (files + env_files), deduplicated.
    pub fn blob_hashes(&self) -> std::collections::BTreeSet<&BlobHash> {
        self.files.values().chain(self.env_files.values()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blueprint_manifest_shape() {
        let h = BlobHash::from_bytes([0xab; 32]);
        let m = CasManifest {
            seq: 42,
            branch: "feat/auth-api".into(),
            base_commit: "a1b2c3d4e5f6".into(),
            files: [("crates/auth/src/routes.rs".to_string(), h.clone())].into(),
            deleted: vec!["crates/auth/src/old.rs".into()],
            env_files: [(".env.local".to_string(), h.clone())].into(),
        };
        let json = serde_json::to_value(&m).unwrap();
        assert_eq!(json["files"]["crates/auth/src/routes.rs"], h.as_str());
        let back: CasManifest = serde_json::from_value(json).unwrap();
        assert_eq!(back, m);
        assert!("blake3:xyz".parse::<BlobHash>().is_err());
        assert_eq!(m.blob_hashes().len(), 1);
    }
}
