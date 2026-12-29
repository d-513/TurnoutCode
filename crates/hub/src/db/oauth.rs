//! `oauth_clients`, `oauth_auth_codes`, and `oauth_tokens` tables for the Hub MCP OAuth 2.1 server.

use super::{json_col, parse_col, to_json};
use sqlx::{Row, SqliteExecutor, sqlite::SqliteRow};
use turnout_protocol::{ids::UserId, oauth::OAuthGrant};

#[derive(Clone, Debug)]
pub struct OAuthClientRow {
    pub client_id: String,
    pub client_secret_hash: Option<String>,
    pub client_name: String,
    pub client_uri: Option<String>,
    pub redirect_uris: Vec<String>,
    pub grant_types: Vec<String>,
    pub response_types: Vec<String>,
    pub token_endpoint_auth_method: String,
    pub scope: String,
    pub created_at: i64,
}

#[derive(Clone, Debug)]
pub struct OAuthAuthCodeRow {
    pub code_hash: String,
    pub client_id: String,
    pub user_id: UserId,
    pub redirect_uri: String,
    pub scope: String,
    pub code_challenge: String,
    pub code_challenge_method: String,
    pub resource: Option<String>,
    pub created_at: i64,
    pub expires_at: i64,
    pub used_at: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct OAuthTokenRow {
    pub id: String,
    pub client_id: String,
    pub user_id: UserId,
    pub access_token_hash: String,
    pub refresh_token_hash: Option<String>,
    pub scope: String,
    pub resource: Option<String>,
    pub created_at: i64,
    pub access_expires_at: i64,
    pub refresh_expires_at: Option<i64>,
    pub last_used_at: Option<i64>,
    pub revoked_at: Option<i64>,
}

fn client_from_row(r: &SqliteRow) -> Result<OAuthClientRow, sqlx::Error> {
    Ok(OAuthClientRow {
        client_id: r.try_get("client_id")?,
        client_secret_hash: r.try_get("client_secret_hash")?,
        client_name: r.try_get("client_name")?,
        client_uri: r.try_get("client_uri")?,
        redirect_uris: json_col(
            "redirect_uris_json",
            &r.try_get::<String, _>("redirect_uris_json")?,
        )?,
        grant_types: json_col(
            "grant_types_json",
            &r.try_get::<String, _>("grant_types_json")?,
        )?,
        response_types: json_col(
            "response_types_json",
            &r.try_get::<String, _>("response_types_json")?,
        )?,
        token_endpoint_auth_method: r.try_get("token_endpoint_auth_method")?,
        scope: r.try_get("scope")?,
        created_at: r.try_get("created_at")?,
    })
}

fn auth_code_from_row(r: &SqliteRow) -> Result<OAuthAuthCodeRow, sqlx::Error> {
    Ok(OAuthAuthCodeRow {
        code_hash: r.try_get("code_hash")?,
        client_id: r.try_get("client_id")?,
        user_id: parse_col("user_id", &r.try_get::<String, _>("user_id")?)?,
        redirect_uri: r.try_get("redirect_uri")?,
        scope: r.try_get("scope")?,
        code_challenge: r.try_get("code_challenge")?,
        code_challenge_method: r.try_get("code_challenge_method")?,
        resource: r.try_get("resource")?,
        created_at: r.try_get("created_at")?,
        expires_at: r.try_get("expires_at")?,
        used_at: r.try_get("used_at")?,
    })
}

fn token_from_row(r: &SqliteRow) -> Result<OAuthTokenRow, sqlx::Error> {
    Ok(OAuthTokenRow {
        id: r.try_get("id")?,
        client_id: r.try_get("client_id")?,
        user_id: parse_col("user_id", &r.try_get::<String, _>("user_id")?)?,
        access_token_hash: r.try_get("access_token_hash")?,
        refresh_token_hash: r.try_get("refresh_token_hash")?,
        scope: r.try_get("scope")?,
        resource: r.try_get("resource")?,
        created_at: r.try_get("created_at")?,
        access_expires_at: r.try_get("access_expires_at")?,
        refresh_expires_at: r.try_get("refresh_expires_at")?,
        last_used_at: r.try_get("last_used_at")?,
        revoked_at: r.try_get("revoked_at")?,
    })
}

pub async fn insert_client(
    e: impl SqliteExecutor<'_>,
    c: &OAuthClientRow,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO oauth_clients (client_id, client_secret_hash, client_name, client_uri, \
         redirect_uris_json, grant_types_json, response_types_json, token_endpoint_auth_method, \
         scope, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&c.client_id)
    .bind(&c.client_secret_hash)
    .bind(&c.client_name)
    .bind(&c.client_uri)
    .bind(to_json(&c.redirect_uris)?)
    .bind(to_json(&c.grant_types)?)
    .bind(to_json(&c.response_types)?)
    .bind(&c.token_endpoint_auth_method)
    .bind(&c.scope)
    .bind(c.created_at)
    .execute(e)
    .await?;
    Ok(())
}

pub async fn get_client(
    e: impl SqliteExecutor<'_>,
    client_id: &str,
) -> Result<Option<OAuthClientRow>, sqlx::Error> {
    sqlx::query(
        "SELECT client_id, client_secret_hash, client_name, client_uri, redirect_uris_json, \
         grant_types_json, response_types_json, token_endpoint_auth_method, scope, created_at \
         FROM oauth_clients WHERE client_id = ?",
    )
    .bind(client_id)
    .fetch_optional(e)
    .await?
    .as_ref()
    .map(client_from_row)
    .transpose()
}

pub async fn insert_auth_code(
    e: impl SqliteExecutor<'_>,
    c: &OAuthAuthCodeRow,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO oauth_auth_codes (code_hash, client_id, user_id, redirect_uri, scope, \
         code_challenge, code_challenge_method, resource, created_at, expires_at, used_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&c.code_hash)
    .bind(&c.client_id)
    .bind(c.user_id.to_string())
    .bind(&c.redirect_uri)
    .bind(&c.scope)
    .bind(&c.code_challenge)
    .bind(&c.code_challenge_method)
    .bind(&c.resource)
    .bind(c.created_at)
    .bind(c.expires_at)
    .bind(c.used_at)
    .execute(e)
    .await?;
    Ok(())
}

pub async fn get_auth_code(
    e: impl SqliteExecutor<'_>,
    code_hash: &str,
) -> Result<Option<OAuthAuthCodeRow>, sqlx::Error> {
    sqlx::query(
        "SELECT code_hash, client_id, user_id, redirect_uri, scope, code_challenge, \
         code_challenge_method, resource, created_at, expires_at, used_at \
         FROM oauth_auth_codes WHERE code_hash = ?",
    )
    .bind(code_hash)
    .fetch_optional(e)
    .await?
    .as_ref()
    .map(auth_code_from_row)
    .transpose()
}

pub async fn mark_auth_code_used(
    e: impl SqliteExecutor<'_>,
    code_hash: &str,
    used_at: i64,
) -> Result<bool, sqlx::Error> {
    let res = sqlx::query(
        "UPDATE oauth_auth_codes SET used_at = ? WHERE code_hash = ? AND used_at IS NULL",
    )
    .bind(used_at)
    .bind(code_hash)
    .execute(e)
    .await?;
    Ok(res.rows_affected() > 0)
}

pub async fn prune_expired_auth_codes(
    e: impl SqliteExecutor<'_>,
    now: i64,
) -> Result<u64, sqlx::Error> {
    let res = sqlx::query("DELETE FROM oauth_auth_codes WHERE expires_at <= ?")
        .bind(now)
        .execute(e)
        .await?;
    Ok(res.rows_affected())
}

pub async fn insert_token(
    e: impl SqliteExecutor<'_>,
    t: &OAuthTokenRow,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO oauth_tokens (id, client_id, user_id, access_token_hash, refresh_token_hash, \
         scope, resource, created_at, access_expires_at, refresh_expires_at, last_used_at, \
         revoked_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&t.id)
    .bind(&t.client_id)
    .bind(t.user_id.to_string())
    .bind(&t.access_token_hash)
    .bind(&t.refresh_token_hash)
    .bind(&t.scope)
    .bind(&t.resource)
    .bind(t.created_at)
    .bind(t.access_expires_at)
    .bind(t.refresh_expires_at)
    .bind(t.last_used_at)
    .bind(t.revoked_at)
    .execute(e)
    .await?;
    Ok(())
}

/// Resolve an active, non-expired, non-revoked OAuth access token.
pub async fn resolve_access_token(
    e: impl SqliteExecutor<'_>,
    access_token_hash: &str,
    now: i64,
) -> Result<Option<OAuthTokenRow>, sqlx::Error> {
    sqlx::query(
        "SELECT id, client_id, user_id, access_token_hash, refresh_token_hash, scope, resource, \
         created_at, access_expires_at, refresh_expires_at, last_used_at, revoked_at \
         FROM oauth_tokens \
         WHERE access_token_hash = ? AND revoked_at IS NULL AND access_expires_at > ?",
    )
    .bind(access_token_hash)
    .bind(now)
    .fetch_optional(e)
    .await?
    .as_ref()
    .map(token_from_row)
    .transpose()
}

pub async fn get_by_refresh_hash(
    e: impl SqliteExecutor<'_>,
    refresh_token_hash: &str,
) -> Result<Option<OAuthTokenRow>, sqlx::Error> {
    sqlx::query(
        "SELECT id, client_id, user_id, access_token_hash, refresh_token_hash, scope, resource, \
         created_at, access_expires_at, refresh_expires_at, last_used_at, revoked_at \
         FROM oauth_tokens WHERE refresh_token_hash = ? AND revoked_at IS NULL",
    )
    .bind(refresh_token_hash)
    .fetch_optional(e)
    .await?
    .as_ref()
    .map(token_from_row)
    .transpose()
}

/// Look up an active (non-revoked) OAuth token row by either its access or refresh token hash.
pub async fn get_token_by_any_hash(
    e: impl SqliteExecutor<'_>,
    token_hash: &str,
) -> Result<Option<OAuthTokenRow>, sqlx::Error> {
    sqlx::query(
        "SELECT id, client_id, user_id, access_token_hash, refresh_token_hash, scope, resource, \
         created_at, access_expires_at, refresh_expires_at, last_used_at, revoked_at \
         FROM oauth_tokens \
         WHERE (access_token_hash = ? OR refresh_token_hash = ?) AND revoked_at IS NULL",
    )
    .bind(token_hash)
    .bind(token_hash)
    .fetch_optional(e)
    .await?
    .as_ref()
    .map(token_from_row)
    .transpose()
}

/// Atomically rotate access + refresh tokens on a grant row.
#[allow(clippy::too_many_arguments)]
pub async fn rotate_token(
    e: impl SqliteExecutor<'_>,
    id: &str,
    expected_refresh_hash: &str,
    new_access_hash: &str,
    new_refresh_hash: &str,
    new_scope: &str,
    new_access_expires_at: i64,
    new_refresh_expires_at: i64,
    now: i64,
) -> Result<bool, sqlx::Error> {
    let res = sqlx::query(
        "UPDATE oauth_tokens \
         SET access_token_hash = ?, refresh_token_hash = ?, scope = ?, \
             access_expires_at = ?, refresh_expires_at = ?, last_used_at = ? \
         WHERE id = ? AND refresh_token_hash = ? AND revoked_at IS NULL",
    )
    .bind(new_access_hash)
    .bind(new_refresh_hash)
    .bind(new_scope)
    .bind(new_access_expires_at)
    .bind(new_refresh_expires_at)
    .bind(now)
    .bind(id)
    .bind(expected_refresh_hash)
    .execute(e)
    .await?;
    Ok(res.rows_affected() > 0)
}

pub async fn touch_token(
    e: impl SqliteExecutor<'_>,
    id: &str,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE oauth_tokens SET last_used_at = ? WHERE id = ?")
        .bind(now)
        .bind(id)
        .execute(e)
        .await?;
    Ok(())
}

pub async fn revoke_by_hash(
    e: impl SqliteExecutor<'_>,
    token_hash: &str,
    client_id: Option<&str>,
    now: i64,
) -> Result<u64, sqlx::Error> {
    let res = match client_id {
        Some(cid) => {
            sqlx::query(
                "UPDATE oauth_tokens SET revoked_at = ? \
                 WHERE (access_token_hash = ? OR refresh_token_hash = ?) \
                   AND client_id = ? AND revoked_at IS NULL",
            )
            .bind(now)
            .bind(token_hash)
            .bind(token_hash)
            .bind(cid)
            .execute(e)
            .await?
        }
        None => {
            sqlx::query(
                "UPDATE oauth_tokens SET revoked_at = ? \
                 WHERE (access_token_hash = ? OR refresh_token_hash = ?) AND revoked_at IS NULL",
            )
            .bind(now)
            .bind(token_hash)
            .bind(token_hash)
            .execute(e)
            .await?
        }
    };
    Ok(res.rows_affected())
}

pub async fn list_grants_for_user(
    e: impl SqliteExecutor<'_>,
    user_id: UserId,
) -> Result<Vec<OAuthGrant>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT t.id, t.client_id, c.client_name, c.client_uri, t.scope, \
                t.created_at, t.last_used_at, t.access_expires_at, t.refresh_expires_at \
         FROM oauth_tokens t \
         JOIN oauth_clients c ON c.client_id = t.client_id \
         WHERE t.user_id = ? AND t.revoked_at IS NULL \
         ORDER BY t.created_at DESC",
    )
    .bind(user_id.to_string())
    .fetch_all(e)
    .await?;
    rows.iter()
        .map(|r| {
            Ok(OAuthGrant {
                id: r.try_get("id")?,
                client_id: r.try_get("client_id")?,
                client_name: r.try_get("client_name")?,
                client_uri: r.try_get("client_uri")?,
                scope: r.try_get("scope")?,
                created_at: r.try_get("created_at")?,
                last_used_at: r.try_get("last_used_at")?,
                access_expires_at: r.try_get("access_expires_at")?,
                refresh_expires_at: r.try_get("refresh_expires_at")?,
            })
        })
        .collect()
}

pub async fn revoke_grant_for_user(
    e: impl SqliteExecutor<'_>,
    user_id: UserId,
    grant_id: &str,
    now: i64,
) -> Result<bool, sqlx::Error> {
    let res = sqlx::query(
        "UPDATE oauth_tokens SET revoked_at = ? \
         WHERE id = ? AND user_id = ? AND revoked_at IS NULL",
    )
    .bind(now)
    .bind(grant_id)
    .bind(user_id.to_string())
    .execute(e)
    .await?;
    Ok(res.rows_affected() > 0)
}
