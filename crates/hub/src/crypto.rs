//! Secrets at rest + token helpers. OWNER: W2.
//!
//! * AEAD: ChaCha20-Poly1305 keyed by `TURNOUT_SECRET_KEY` (32-byte hex). Blob layout:
//!   `nonce(12) || ciphertext+tag`. A random 96-bit nonce per seal. Callers pass
//!   *associated data* binding the ciphertext to its row (e.g. the harness profile id), so a
//!   blob copied onto another row fails to open.
//! * Harness profiles: plaintext is JSON of `turnout_protocol::model::HarnessProfileSecret`.
//! * Tokens: random 256-bit secrets rendered as `<prefix>_<hex>`; only `blake3(token)` hex
//!   is persisted (`api_sessions`, `join_tokens`).

use argon2::{
    Algorithm, Argon2, Params, Version,
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
};
use chacha20poly1305::{
    ChaCha20Poly1305, Key, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use std::sync::OnceLock;
use turnout_protocol::{ids::HarnessProfileId, model::HarnessProfileSecret};

pub const NONCE_LEN: usize = 12;
/// Poly1305 tag length.
pub const TAG_LEN: usize = 16;

#[derive(Debug, thiserror::Error)]
pub enum CryptoError {
    #[error("secret key must be 64 hex chars (32 bytes)")]
    InvalidKey,
    #[error("ciphertext too short")]
    Truncated,
    #[error("decryption failed (wrong key, wrong associated data, or tampered blob)")]
    Decrypt,
    #[error("encryption failed")]
    Encrypt,
    #[error("invalid plaintext JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("password hashing failed: {0}")]
    PasswordHash(String),
}

/// Parsed `TURNOUT_SECRET_KEY`.
#[derive(Clone)]
pub struct SecretKey(Key);

impl std::fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretKey(..)")
    }
}

impl SecretKey {
    pub fn from_hex(s: &str) -> Result<Self, CryptoError> {
        let bytes = hex::decode(s.trim()).map_err(|_| CryptoError::InvalidKey)?;
        let arr: [u8; 32] = bytes.try_into().map_err(|_| CryptoError::InvalidKey)?;
        Ok(Self(arr.into()))
    }

    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes.into())
    }

    /// The `.env.example` placeholder (all zeros). Usable in dev, but warn about it.
    pub fn is_placeholder(&self) -> bool {
        self.0.iter().all(|b| *b == 0)
    }

    /// Encrypt `plaintext`; returns `nonce || ciphertext`.
    pub fn seal(&self, aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let cipher = ChaCha20Poly1305::new(&self.0);
        let mut nonce = [0u8; NONCE_LEN];
        rand::fill(&mut nonce);
        let ct = cipher
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: plaintext,
                    aad,
                },
            )
            .map_err(|_| CryptoError::Encrypt)?;
        let mut out = Vec::with_capacity(NONCE_LEN + ct.len());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&ct);
        Ok(out)
    }

    /// Inverse of [`SecretKey::seal`].
    pub fn open(&self, aad: &[u8], blob: &[u8]) -> Result<Vec<u8>, CryptoError> {
        if blob.len() < NONCE_LEN + TAG_LEN {
            return Err(CryptoError::Truncated);
        }
        let (nonce, ct) = blob.split_at(NONCE_LEN);
        ChaCha20Poly1305::new(&self.0)
            .decrypt(Nonce::from_slice(nonce), Payload { msg: ct, aad })
            .map_err(|_| CryptoError::Decrypt)
    }
}

fn profile_aad(id: HarnessProfileId) -> Vec<u8> {
    format!("turnout/harness_profile/v1/{id}").into_bytes()
}

pub fn encrypt_profile(
    key: &SecretKey,
    id: HarnessProfileId,
    secret: &HarnessProfileSecret,
) -> Result<Vec<u8>, CryptoError> {
    let json = serde_json::to_vec(secret)?;
    key.seal(&profile_aad(id), &json)
}

pub fn decrypt_profile(
    key: &SecretKey,
    id: HarnessProfileId,
    blob: &[u8],
) -> Result<HarnessProfileSecret, CryptoError> {
    let json = key.open(&profile_aad(id), blob)?;
    Ok(serde_json::from_slice(&json)?)
}

/// New random secret token: `<prefix>_<64 hex>`.
pub fn random_token(prefix: &str) -> String {
    let mut b = [0u8; 32];
    rand::fill(&mut b);
    format!("{prefix}_{}", hex::encode(b))
}

/// What we store for a token: lowercase hex `blake3(token)`.
pub fn hash_token(token: &str) -> String {
    blake3::hash(token.as_bytes()).to_hex().to_string()
}

/// Constant-time string equality (compares fixed-size digests so length is not leaked).
pub fn ct_eq(a: &str, b: &str) -> bool {
    use subtle::ConstantTimeEq;
    let ha = blake3::hash(a.as_bytes());
    let hb = blake3::hash(b.as_bytes());
    ha.as_bytes().ct_eq(hb.as_bytes()).into()
}

fn argon2_instance() -> Argon2<'static> {
    // OWASP Argon2id minimum: 19 MiB memory, 2 iterations, 1 lane.
    let params = Params::new(19 * 1024, 2, 1, None).expect("valid Argon2id params");
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
}

/// Hash a password with Argon2id and a random 128-bit salt, returning a PHC string.
pub fn hash_password(password: &str) -> Result<String, CryptoError> {
    let mut salt_bytes = [0u8; 16];
    rand::fill(&mut salt_bytes);
    let salt = SaltString::encode_b64(&salt_bytes)
        .map_err(|e| CryptoError::PasswordHash(e.to_string()))?;
    argon2_instance()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| CryptoError::PasswordHash(e.to_string()))
}

/// Constant-time Argon2id verification against a stored PHC string.
pub fn verify_password(password: &str, phc: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(phc) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// Run an Argon2id verification against a fixed dummy hash so failed logins for unknown
/// usernames take the same wall time as wrong-password logins.
pub fn dummy_verify_password(password: &str) {
    static DUMMY: OnceLock<String> = OnceLock::new();
    let hash = DUMMY.get_or_init(|| {
        hash_password("turnout-dummy-password-timing-equalizer").expect("dummy argon2 hash")
    });
    let _ = verify_password(password, hash);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> SecretKey {
        SecretKey::from_hex(&"ab".repeat(32)).unwrap()
    }

    #[test]
    fn seal_open_roundtrip_and_layout() {
        let k = key();
        let blob = k.seal(b"aad", b"hello").unwrap();
        assert_eq!(blob.len(), NONCE_LEN + 5 + TAG_LEN);
        assert_eq!(k.open(b"aad", &blob).unwrap(), b"hello");
        // fresh nonce each time
        assert_ne!(k.seal(b"aad", b"hello").unwrap(), blob);
    }

    #[test]
    fn open_rejects_wrong_key_aad_and_tamper() {
        let k = key();
        let blob = k.seal(b"aad", b"secret").unwrap();
        let other = SecretKey::from_hex(&"cd".repeat(32)).unwrap();
        assert!(matches!(
            other.open(b"aad", &blob),
            Err(CryptoError::Decrypt)
        ));
        assert!(matches!(k.open(b"other", &blob), Err(CryptoError::Decrypt)));
        let mut bad = blob.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert!(matches!(k.open(b"aad", &bad), Err(CryptoError::Decrypt)));
        assert!(matches!(
            k.open(b"aad", &blob[..10]),
            Err(CryptoError::Truncated)
        ));
    }

    #[test]
    fn key_parsing() {
        assert!(SecretKey::from_hex("zz").is_err());
        assert!(SecretKey::from_hex(&"00".repeat(31)).is_err());
        assert!(
            SecretKey::from_hex(&"00".repeat(32))
                .unwrap()
                .is_placeholder()
        );
        assert!(!key().is_placeholder());
    }

    #[test]
    fn profile_roundtrip_bound_to_id() {
        let k = key();
        let id = HarnessProfileId::new();
        let mut s = HarnessProfileSecret {
            mcp_servers: serde_json::json!({"mcpServers": {"x": {"command": "y"}}}),
            global_instructions: Some("be nice".into()),
            ..Default::default()
        };
        s.env.insert("ANTHROPIC_API_KEY".into(), "sk-test".into());
        let blob = encrypt_profile(&k, id, &s).unwrap();
        assert!(!blob.windows(7).any(|w| w == b"sk-test"));
        assert_eq!(decrypt_profile(&k, id, &blob).unwrap(), s);
        assert!(decrypt_profile(&k, HarnessProfileId::new(), &blob).is_err());
    }

    #[test]
    fn tokens() {
        let t = random_token("ts");
        assert!(t.starts_with("ts_") && t.len() == 3 + 64);
        assert_ne!(t, random_token("ts"));
        assert_eq!(hash_token(&t), hash_token(&t));
        assert_eq!(hash_token(&t).len(), 64);
        assert!(ct_eq("abc", "abc"));
        assert!(!ct_eq("abc", "abd"));
        assert!(!ct_eq("abc", "abcd"));
    }
}
