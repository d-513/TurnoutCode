//! `users`, `user_identities`, and `user_tokens` tables.

use super::parse_col;
use sqlx::{Row, SqliteExecutor, sqlite::SqliteRow};
use turnout_protocol::{
    ids::{UserId, UserTokenId},
    users::{User, UserRole, UserToken},
};

#[derive(Clone, Debug)]
pub struct UserRow {
    pub id: UserId,
    pub username: String,
    pub display_name: Option<String>,
    pub email: Option<String>,
    pub git_name: Option<String>,
    pub git_email: Option<String>,
    pub dotfiles_repo: Option<String>,
    pub password_hash: Option<String>,
    pub role: UserRole,
    pub disabled_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl UserRow {
    pub fn is_disabled(&self) -> bool {
        self.disabled_at.is_some()
    }

    pub fn into_public(self, oidc_providers: Vec<String>) -> User {
        User {
            id: self.id,
            username: self.username,
            display_name: self.display_name,
            email: self.email,
            git_name: self.git_name,
            git_email: self.git_email,
            dotfiles_repo: self.dotfiles_repo,
            role: self.role,
            has_password: self.password_hash.is_some(),
            oidc_providers,
            disabled: self.disabled_at.is_some(),
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }
}

const COLS: &str = "id, username, display_name, email, git_name, git_email, dotfiles_repo, \
    password_hash, role, disabled_at, created_at, updated_at";

fn from_row(r: &SqliteRow) -> Result<UserRow, sqlx::Error> {
    Ok(UserRow {
        id: parse_col("id", &r.try_get::<String, _>("id")?)?,
        username: r.try_get("username")?,
        display_name: r.try_get("display_name")?,
        email: r.try_get("email")?,
        git_name: r.try_get("git_name")?,
        git_email: r.try_get("git_email")?,
        dotfiles_repo: r.try_get("dotfiles_repo")?,
        password_hash: r.try_get("password_hash")?,
        role: parse_col("role", &r.try_get::<String, _>("role")?)?,
        disabled_at: r.try_get("disabled_at")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

pub async fn insert(e: impl SqliteExecutor<'_>, u: &UserRow) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO users (id, username, display_name, email, git_name, git_email, dotfiles_repo, \
         password_hash, role, disabled_at, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(u.id.to_string())
    .bind(&u.username)
    .bind(&u.display_name)
    .bind(&u.email)
    .bind(&u.git_name)
    .bind(&u.git_email)
    .bind(&u.dotfiles_repo)
    .bind(&u.password_hash)
    .bind(u.role.as_str())
    .bind(u.disabled_at)
    .bind(u.created_at)
    .bind(u.updated_at)
    .execute(e)
    .await?;
    Ok(())
}

pub async fn get(e: impl SqliteExecutor<'_>, id: UserId) -> Result<Option<UserRow>, sqlx::Error> {
    sqlx::query(&format!("SELECT {COLS} FROM users WHERE id = ?"))
        .bind(id.to_string())
        .fetch_optional(e)
        .await?
        .as_ref()
        .map(from_row)
        .transpose()
}

pub async fn by_username(
    e: impl SqliteExecutor<'_>,
    username: &str,
) -> Result<Option<UserRow>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM users WHERE username = ? COLLATE NOCASE"
    ))
    .bind(username)
    .fetch_optional(e)
    .await?
    .as_ref()
    .map(from_row)
    .transpose()
}

pub async fn by_email(
    e: impl SqliteExecutor<'_>,
    email: &str,
) -> Result<Option<UserRow>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM users WHERE email = ? COLLATE NOCASE"
    ))
    .bind(email)
    .fetch_optional(e)
    .await?
    .as_ref()
    .map(from_row)
    .transpose()
}

pub async fn first_admin(e: impl SqliteExecutor<'_>) -> Result<Option<UserRow>, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT {COLS} FROM users WHERE role = 'admin' AND disabled_at IS NULL \
         ORDER BY created_at, id LIMIT 1"
    ))
    .fetch_optional(e)
    .await?
    .as_ref()
    .map(from_row)
    .transpose()
}

pub async fn count_active_admins(e: impl SqliteExecutor<'_>) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE role = 'admin' AND disabled_at IS NULL")
        .fetch_one(e)
        .await
}

pub async fn list(e: impl SqliteExecutor<'_>) -> Result<Vec<UserRow>, sqlx::Error> {
    sqlx::query(&format!("SELECT {COLS} FROM users ORDER BY created_at, id"))
        .fetch_all(e)
        .await?
        .iter()
        .map(from_row)
        .collect()
}

pub async fn update(e: impl SqliteExecutor<'_>, u: &UserRow) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query(
        "UPDATE users SET display_name = ?, email = ?, git_name = ?, git_email = ?, \
         dotfiles_repo = ?, password_hash = ?, role = ?, disabled_at = ?, updated_at = ? \
         WHERE id = ?",
    )
    .bind(&u.display_name)
    .bind(&u.email)
    .bind(&u.git_name)
    .bind(&u.git_email)
    .bind(&u.dotfiles_repo)
    .bind(&u.password_hash)
    .bind(u.role.as_str())
    .bind(u.disabled_at)
    .bind(u.updated_at)
    .bind(u.id.to_string())
    .execute(e)
    .await?
    .rows_affected()
        > 0)
}

/// Auto-populate a user's `git_name` and/or `git_email` from a connecting host node when
/// currently unset (`NULL` or empty). Never overwrites values already configured by the user.
pub async fn fill_git_identity_if_unset(
    e: impl SqliteExecutor<'_>,
    id: UserId,
    git_name: Option<&str>,
    git_email: Option<&str>,
    now: i64,
) -> Result<bool, sqlx::Error> {
    let name = git_name.map(str::trim).filter(|s| !s.is_empty());
    let email = git_email.map(str::trim).filter(|s| !s.is_empty());
    if name.is_none() && email.is_none() {
        return Ok(false);
    }
    Ok(sqlx::query(
        "UPDATE users SET \
         git_name = CASE WHEN git_name IS NULL OR TRIM(git_name) = '' THEN COALESCE(?, git_name) ELSE git_name END, \
         git_email = CASE WHEN git_email IS NULL OR TRIM(git_email) = '' THEN COALESCE(?, git_email) ELSE git_email END, \
         updated_at = ? \
         WHERE id = ? AND (\
           (? IS NOT NULL AND (git_name IS NULL OR TRIM(git_name) = '')) OR \
           (? IS NOT NULL AND (git_email IS NULL OR TRIM(git_email) = ''))\
         )",
    )
    .bind(name)
    .bind(email)
    .bind(now)
    .bind(id.to_string())
    .bind(name)
    .bind(email)
    .execute(e)
    .await?
    .rows_affected()
        > 0)
}

pub async fn set_password_hash(
    e: impl SqliteExecutor<'_>,
    id: UserId,
    password_hash: Option<&str>,
    now: i64,
) -> Result<bool, sqlx::Error> {
    Ok(
        sqlx::query("UPDATE users SET password_hash = ?, updated_at = ? WHERE id = ?")
            .bind(password_hash)
            .bind(now)
            .bind(id.to_string())
            .execute(e)
            .await?
            .rows_affected()
            > 0,
    )
}

pub async fn delete(e: impl SqliteExecutor<'_>, id: UserId) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query("DELETE FROM users WHERE id = ?")
        .bind(id.to_string())
        .execute(e)
        .await?
        .rows_affected()
        > 0)
}

// ---------------------------------------------------------------------------
// OIDC identities (`user_identities`)
// ---------------------------------------------------------------------------

pub async fn find_by_identity(
    e: impl SqliteExecutor<'_>,
    provider: &str,
    subject: &str,
) -> Result<Option<UserRow>, sqlx::Error> {
    sqlx::query(
        "SELECT u.id, u.username, u.display_name, u.email, u.git_name, u.git_email, \
         u.dotfiles_repo, u.password_hash, u.role, u.disabled_at, u.created_at, u.updated_at \
         FROM users u JOIN user_identities i ON i.user_id = u.id \
         WHERE i.provider = ? AND i.subject = ?",
    )
    .bind(provider)
    .bind(subject)
    .fetch_optional(e)
    .await?
    .as_ref()
    .map(from_row)
    .transpose()
}

pub async fn link_identity(
    e: impl SqliteExecutor<'_>,
    user_id: UserId,
    provider: &str,
    subject: &str,
    email: Option<&str>,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO user_identities (id, user_id, provider, subject, email, created_at) \
         VALUES (?, ?, ?, ?, ?, ?) \
         ON CONFLICT(provider, subject) DO UPDATE SET email = COALESCE(excluded.email, user_identities.email)",
    )
    .bind(uuid::Uuid::now_v7().to_string())
    .bind(user_id.to_string())
    .bind(provider)
    .bind(subject)
    .bind(email)
    .bind(now)
    .execute(e)
    .await?;
    Ok(())
}

pub async fn providers_for_user(
    e: impl SqliteExecutor<'_>,
    user_id: UserId,
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT DISTINCT provider FROM user_identities WHERE user_id = ? ORDER BY provider",
    )
    .bind(user_id.to_string())
    .fetch_all(e)
    .await
}

pub async fn to_public(db: &sqlx::SqlitePool, row: UserRow) -> Result<User, sqlx::Error> {
    let providers = providers_for_user(db, row.id).await?;
    Ok(row.into_public(providers))
}

// ---------------------------------------------------------------------------
// Personal API tokens (`user_tokens`)
// ---------------------------------------------------------------------------

fn token_from_row(r: &SqliteRow) -> Result<UserToken, sqlx::Error> {
    Ok(UserToken {
        id: parse_col("id", &r.try_get::<String, _>("id")?)?,
        label: r.try_get("label")?,
        created_at: r.try_get("created_at")?,
        last_used_at: r.try_get("last_used_at")?,
        expires_at: r.try_get("expires_at")?,
    })
}

pub async fn insert_token(
    e: impl SqliteExecutor<'_>,
    id: UserTokenId,
    user_id: UserId,
    label: &str,
    token_hash: &str,
    created_at: i64,
    expires_at: Option<i64>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO user_tokens (id, user_id, label, token_hash, created_at, expires_at) \
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(id.to_string())
    .bind(user_id.to_string())
    .bind(label)
    .bind(token_hash)
    .bind(created_at)
    .bind(expires_at)
    .execute(e)
    .await?;
    Ok(())
}

pub async fn list_tokens(
    e: impl SqliteExecutor<'_>,
    user_id: UserId,
) -> Result<Vec<UserToken>, sqlx::Error> {
    sqlx::query(
        "SELECT id, label, created_at, last_used_at, expires_at \
         FROM user_tokens WHERE user_id = ? ORDER BY created_at DESC, id DESC",
    )
    .bind(user_id.to_string())
    .fetch_all(e)
    .await?
    .iter()
    .map(token_from_row)
    .collect()
}

pub async fn delete_token(
    e: impl SqliteExecutor<'_>,
    user_id: UserId,
    id: UserTokenId,
) -> Result<bool, sqlx::Error> {
    Ok(
        sqlx::query("DELETE FROM user_tokens WHERE id = ? AND user_id = ?")
            .bind(id.to_string())
            .bind(user_id.to_string())
            .execute(e)
            .await?
            .rows_affected()
            > 0,
    )
}

/// Resolve a personal API token hash -> `(token_id, UserRow)` if not expired and user not disabled.
pub async fn resolve_token(
    e: impl SqliteExecutor<'_>,
    token_hash: &str,
    now: i64,
) -> Result<Option<(UserTokenId, UserRow)>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT t.id AS token_id, u.id, u.username, u.display_name, u.email, u.git_name, \
         u.git_email, u.dotfiles_repo, u.password_hash, u.role, u.disabled_at, u.created_at, \
         u.updated_at \
         FROM user_tokens t JOIN users u ON u.id = t.user_id \
         WHERE t.token_hash = ? AND (t.expires_at IS NULL OR t.expires_at > ?)",
    )
    .bind(token_hash)
    .bind(now)
    .fetch_optional(e)
    .await?;
    row.map(|r| {
        let tid: UserTokenId = parse_col("token_id", &r.try_get::<String, _>("token_id")?)?;
        let u = from_row(&r)?;
        Ok((tid, u))
    })
    .transpose()
}

pub async fn touch_token(
    e: impl SqliteExecutor<'_>,
    id: UserTokenId,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE user_tokens SET last_used_at = ? WHERE id = ?")
        .bind(now)
        .bind(id.to_string())
        .execute(e)
        .await?;
    Ok(())
}

/// Adopt any pre-multi-user rows (`owner_user_id IS NULL`) into `owner`.
pub async fn adopt_unowned(db: &sqlx::SqlitePool, owner: UserId) -> Result<(), sqlx::Error> {
    let uid = owner.to_string();
    for table in [
        "projects",
        "nodes",
        "join_tokens",
        "sandbox_backends",
        "built_in_backend_settings",
    ] {
        sqlx::query(&format!(
            "UPDATE {table} SET owner_user_id = ? WHERE owner_user_id IS NULL"
        ))
        .bind(&uid)
        .execute(db)
        .await?;
    }
    Ok(())
}
