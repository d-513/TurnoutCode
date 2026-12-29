//! Hub MCP Server & OAuth 2.1 Authorization Server contracts (RFC 9728, 8414, 7591, 7636, 7009).

use serde::{Deserialize, Serialize};

/// Supported OAuth scopes for the Hub MCP server.
pub const SCOPE_FULL: &str = "mcp:full";
pub const SCOPE_READ: &str = "mcp:read";
pub const SUPPORTED_SCOPES: &[&str] = &[SCOPE_FULL, SCOPE_READ];

/// Route constants for MCP OAuth discovery, authorization, token lifecycle, and the MCP endpoint.
pub mod routes {
    /// Root-level RFC 9728 OAuth 2.0 Protected Resource Metadata.
    pub const WELL_KNOWN_PROTECTED_RESOURCE: &str = "/.well-known/oauth-protected-resource";
    /// Path-specific RFC 9728 Protected Resource Metadata for `/mcp`.
    pub const WELL_KNOWN_PROTECTED_RESOURCE_MCP: &str = "/.well-known/oauth-protected-resource/mcp";
    /// Root-level RFC 8414 OAuth 2.0 Authorization Server Metadata.
    pub const WELL_KNOWN_AUTH_SERVER: &str = "/.well-known/oauth-authorization-server";
    /// Root-level Streamable HTTP MCP endpoint (`POST`, `GET`, `DELETE`).
    pub const MCP: &str = "/mcp";

    /// Relative to `/api/v1`: RFC 7591 Dynamic Client Registration.
    pub const OAUTH_REGISTER: &str = "/oauth/register";
    /// Relative to `/api/v1`: OAuth 2.1 browser authorization entry (redirects to SPA consent screen).
    pub const OAUTH_AUTHORIZE: &str = "/oauth/authorize";
    /// Relative to `/api/v1`: Authenticated consent screen details (`GET`).
    pub const OAUTH_AUTHORIZE_INFO: &str = "/oauth/authorize/info";
    /// Relative to `/api/v1`: Authenticated consent approval/denial (`POST`).
    pub const OAUTH_AUTHORIZE_DECISION: &str = "/oauth/authorize/decision";
    /// Relative to `/api/v1`: OAuth 2.1 token exchange & refresh (`POST`).
    pub const OAUTH_TOKEN: &str = "/oauth/token";
    /// Relative to `/api/v1`: RFC 7009 token revocation (`POST`).
    pub const OAUTH_REVOKE: &str = "/oauth/revoke";
    /// Relative to `/api/v1`: List the signed-in user's active OAuth grants (`GET`).
    pub const OAUTH_GRANTS: &str = "/oauth/grants";
    /// Relative to `/api/v1`: Revoke one of the signed-in user's OAuth grants (`DELETE`).
    pub const OAUTH_GRANT: &str = "/oauth/grants/{grant_id}";
}

/// Human-readable scope entry shown on the OAuth consent page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct OAuthConsentScope {
    pub name: String,
    pub description: String,
}

/// Returned by `GET /api/v1/oauth/authorize/info` for the Web consent screen (`#/oauth/authorize`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct OAuthConsentInfo {
    pub client_id: String,
    pub client_name: String,
    pub client_uri: Option<String>,
    pub redirect_uri: String,
    pub scopes: Vec<OAuthConsentScope>,
    pub state: Option<String>,
    pub resource: Option<String>,
}

/// Sent by the Web consent screen to `POST /api/v1/oauth/authorize/decision`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct OAuthDecisionRequest {
    pub approved: bool,
    pub client_id: String,
    pub redirect_uri: String,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    pub code_challenge: String,
    pub code_challenge_method: String,
    #[serde(default)]
    pub resource: Option<String>,
}

/// Returned by `POST /api/v1/oauth/authorize/decision` with the validated redirect URL.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct OAuthDecisionResponse {
    pub redirect_to: String,
}

/// An active OAuth client authorization shown in Settings -> Account (`GET /api/v1/oauth/grants`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct OAuthGrant {
    pub id: String,
    pub client_id: String,
    pub client_name: String,
    pub client_uri: Option<String>,
    pub scope: String,
    #[specta(type = specta_typescript::Number)]
    pub created_at: i64,
    #[specta(type = Option<specta_typescript::Number>)]
    pub last_used_at: Option<i64>,
    #[specta(type = specta_typescript::Number)]
    pub access_expires_at: i64,
    #[specta(type = Option<specta_typescript::Number>)]
    pub refresh_expires_at: Option<i64>,
}
