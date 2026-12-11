//! Harness profile encryption at rest (ChaCha20-Poly1305 keyed by `TURNOUT_SECRET_KEY`).
//! OWNER: W2. Blob layout: `nonce(12) || ciphertext`. Plaintext is JSON of
//! `turnout_protocol::model::HarnessProfileSecret`.
