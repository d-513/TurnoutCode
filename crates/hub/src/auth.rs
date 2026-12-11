//! Single-user auth (blueprint §10). OWNER: W2.
//!
//! TODO(W2):
//! * `POST /auth/login`: constant-time compare against `config.admin_user/admin_password`
//!   (`subtle`), issue random token, store `blake3(token)` in `api_sessions`.
//! * `require_auth` middleware: accept `Authorization: Bearer <token>` (session or
//!   `config.api_token`), or `?token=` for WebSocket upgrades.
