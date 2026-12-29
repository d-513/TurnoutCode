//! Multi-user accounts, personal API tokens, and authentication methods (password + OIDC).

use crate::ids::{UserId, UserTokenId};
use serde::{Deserialize, Serialize};
use std::{fmt, str::FromStr};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum UserRole {
    Admin,
    User,
}

impl UserRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::User => "user",
        }
    }

    pub fn is_admin(self) -> bool {
        matches!(self, Self::Admin)
    }
}

impl fmt::Display for UserRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, thiserror::Error)]
#[error("invalid user role: {0}")]
pub struct ParseUserRoleError(String);

impl FromStr for UserRole {
    type Err = ParseUserRoleError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "admin" => Ok(Self::Admin),
            "user" => Ok(Self::User),
            other => Err(ParseUserRoleError(other.to_owned())),
        }
    }
}

/// Public representation of a Hub user (never includes `password_hash`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct User {
    pub id: UserId,
    pub username: String,
    pub display_name: Option<String>,
    pub email: Option<String>,
    /// Git `user.name` injected into sandboxes (never overrides normal computers).
    /// Auto-populated from a connecting host node when unset.
    #[serde(default)]
    pub git_name: Option<String>,
    /// Git `user.email` injected into sandboxes (never overrides normal computers).
    /// Auto-populated from a connecting host node when unset.
    #[serde(default)]
    pub git_email: Option<String>,
    /// Optional Git repository URL cloned into newly provisioned sandboxes (`install.sh` /
    /// `bootstrap.sh` / `setup.sh`). Never applied on normal computers.
    #[serde(default)]
    pub dotfiles_repo: Option<String>,
    pub role: UserRole,
    pub has_password: bool,
    /// OIDC issuer identifiers linked to this user.
    pub oidc_providers: Vec<String>,
    pub disabled: bool,
    #[specta(type = specta_typescript::Number)]
    pub created_at: i64,
    #[specta(type = specta_typescript::Number)]
    pub updated_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct OidcMethod {
    pub name: String,
}

/// Public sign-in methods advertised by `GET /api/v1/auth/methods`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct AuthMethods {
    pub password: bool,
    pub oidc: Option<OidcMethod>,
}

/// Metadata for a revocable personal API token (never includes the raw token or its hash).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct UserToken {
    pub id: UserTokenId,
    pub label: String,
    #[specta(type = specta_typescript::Number)]
    pub created_at: i64,
    #[specta(type = Option<specta_typescript::Number>)]
    pub last_used_at: Option<i64>,
    #[specta(type = Option<specta_typescript::Number>)]
    pub expires_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct CreateUserTokenRequest {
    pub label: String,
    /// Optional lifetime in days; `None` = does not expire until revoked.
    #[serde(default)]
    pub expires_in_days: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct CreateUserTokenResponse {
    /// Raw bearer token (`tu_...`). Shown once and never stored in plaintext.
    pub token: String,
    pub info: UserToken,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct ChangePasswordRequest {
    /// Required when the user already has a password set.
    #[serde(default)]
    pub current_password: Option<String>,
    pub new_password: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct CreateUserRequest {
    pub username: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default = "default_user_role")]
    pub role: UserRole,
}

fn default_user_role() -> UserRole {
    UserRole::User
}

/// `PATCH /api/v1/auth/me`: update the signed-in user's own sandbox identity & dotfiles settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct UpdateProfileRequest {
    /// `Some(Some(v))` sets, `Some(None)` (or empty string) clears, `None` leaves unchanged.
    #[serde(default)]
    pub git_name: Option<Option<String>>,
    /// `Some(Some(v))` sets, `Some(None)` (or empty string) clears, `None` leaves unchanged.
    #[serde(default)]
    pub git_email: Option<Option<String>>,
    /// `Some(Some(url))` sets, `Some(None)` (or empty string) clears, `None` leaves unchanged.
    #[serde(default)]
    pub dotfiles_repo: Option<Option<String>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct UpdateUserRequest {
    /// `Some(Some(name))` sets, `Some(None)` clears, `None` leaves unchanged.
    #[serde(default)]
    pub display_name: Option<Option<String>>,
    /// `Some(Some(email))` sets, `Some(None)` clears, `None` leaves unchanged.
    #[serde(default)]
    pub email: Option<Option<String>>,
    #[serde(default)]
    pub role: Option<UserRole>,
    #[serde(default)]
    pub disabled: Option<bool>,
    /// Reset the user's password (non-empty sets a new Argon2id hash; empty clears password login).
    #[serde(default)]
    pub password: Option<String>,
}
