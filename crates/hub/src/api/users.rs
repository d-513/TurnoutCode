//! Admin-only `/users` CRUD handlers (`turnout_protocol::users`).

use super::{body, parse_id};
use crate::{
    auth::{AuthUser, MIN_PASSWORD_LEN},
    crypto,
    db::{self, users::UserRow},
    error::{ApiErr, ApiResult},
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, State, rejection::JsonRejection},
    http::StatusCode,
};
use turnout_protocol::{
    ids::UserId,
    model::BlockStatus,
    now_ms,
    users::{CreateUserRequest, UpdateUserRequest, User, UserRole},
};

fn validate_username(raw: &str) -> ApiResult<String> {
    let s = raw.trim();
    if s.is_empty() || s.len() > 64 {
        return Err(ApiErr::BadRequest(
            "username must be between 1 and 64 characters".into(),
        ));
    }
    if !s
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        || s.starts_with('.')
        || s.starts_with('-')
    {
        return Err(ApiErr::BadRequest(
            "username may only contain letters, digits, '.', '_' and '-'".into(),
        ));
    }
    Ok(s.to_owned())
}

fn clean_email(raw: Option<String>) -> ApiResult<Option<String>> {
    let Some(e) = raw
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    if e.len() > 254 || !e.contains('@') || e.bytes().any(|b| b.is_ascii_control() || b == b' ') {
        return Err(ApiErr::BadRequest("invalid email address".into()));
    }
    Ok(Some(e))
}

fn clean_display_name(raw: Option<String>) -> ApiResult<Option<String>> {
    let Some(s) = raw.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if s.len() > 120 || s.bytes().any(|b| b.is_ascii_control()) {
        return Err(ApiErr::BadRequest("invalid display_name".into()));
    }
    Ok(Some(s))
}

/// `GET /api/v1/users` (admin only).
pub async fn list(State(state): State<AppState>, auth: AuthUser) -> ApiResult<Json<Vec<User>>> {
    auth.require_admin()?;
    let rows = db::users::list(&state.db).await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(db::users::to_public(&state.db, row).await?);
    }
    Ok(Json(out))
}

/// `GET /api/v1/users/{user_id}` (admin only).
pub async fn get_one(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<User>> {
    auth.require_admin()?;
    let id: UserId = parse_id(&id, "user")?;
    let row = db::users::get(&state.db, id)
        .await?
        .ok_or_else(|| ApiErr::NotFound(format!("user {id}")))?;
    Ok(Json(db::users::to_public(&state.db, row).await?))
}

/// `POST /api/v1/users` (admin only).
pub async fn create(
    State(state): State<AppState>,
    auth: AuthUser,
    req: Result<Json<CreateUserRequest>, JsonRejection>,
) -> ApiResult<Json<User>> {
    auth.require_admin()?;
    let req = body(req)?;
    let username = validate_username(&req.username)?;
    let display_name = clean_display_name(req.display_name)?;
    let email = clean_email(req.email)?;

    if db::users::by_username(&state.db, &username)
        .await?
        .is_some()
    {
        return Err(ApiErr::Conflict(format!(
            "a user named \"{username}\" already exists"
        )));
    }
    if let Some(ref e) = email
        && db::users::by_email(&state.db, e).await?.is_some()
    {
        return Err(ApiErr::Conflict(format!(
            "a user with email \"{e}\" already exists"
        )));
    }

    let password_hash = match req.password.filter(|p| !p.is_empty()) {
        Some(pw) => {
            if pw.len() < MIN_PASSWORD_LEN {
                return Err(ApiErr::BadRequest(format!(
                    "password must be at least {MIN_PASSWORD_LEN} characters"
                )));
            }
            Some(
                tokio::task::spawn_blocking(move || crypto::hash_password(&pw))
                    .await
                    .map_err(|e| ApiErr::Internal(e.into()))?
                    .map_err(|e| ApiErr::Internal(e.into()))?,
            )
        }
        None => None,
    };

    let now = now_ms();
    let row = UserRow {
        id: UserId::new(),
        username,
        display_name,
        email,
        git_name: None,
        git_email: None,
        dotfiles_repo: None,
        password_hash,
        role: req.role,
        disabled_at: None,
        created_at: now,
        updated_at: now,
    };
    db::users::insert(&state.db, &row).await?;
    Ok(Json(db::users::to_public(&state.db, row).await?))
}

/// `PATCH /api/v1/users/{user_id}` (admin only).
pub async fn update(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
    req: Result<Json<UpdateUserRequest>, JsonRejection>,
) -> ApiResult<Json<User>> {
    auth.require_admin()?;
    let id: UserId = parse_id(&id, "user")?;
    let req = body(req)?;

    let mut row = db::users::get(&state.db, id)
        .await?
        .ok_or_else(|| ApiErr::NotFound(format!("user {id}")))?;

    if id == auth.user_id {
        if req.disabled == Some(true) {
            return Err(ApiErr::Conflict(
                "you cannot disable your own account".into(),
            ));
        }
        if req.role == Some(UserRole::User) {
            return Err(ApiErr::Conflict(
                "you cannot remove your own administrator role".into(),
            ));
        }
    }

    let was_active_admin = row.role.is_admin() && !row.is_disabled();
    let next_role = req.role.unwrap_or(row.role);
    let next_disabled = req.disabled.unwrap_or(row.is_disabled());
    let stays_active_admin = next_role.is_admin() && !next_disabled;
    if was_active_admin && !stays_active_admin {
        let count = db::users::count_active_admins(&state.db).await?;
        if count <= 1 {
            return Err(ApiErr::Conflict(
                "cannot demote or disable the last active administrator".into(),
            ));
        }
    }

    if let Some(dn) = req.display_name {
        row.display_name = clean_display_name(dn)?;
    }
    if let Some(em) = req.email {
        let cleaned = clean_email(em)?;
        if let Some(ref e) = cleaned
            && let Some(other) = db::users::by_email(&state.db, e).await?
            && other.id != id
        {
            return Err(ApiErr::Conflict(format!(
                "a user with email \"{e}\" already exists"
            )));
        }
        row.email = cleaned;
    }
    let mut password_changed = false;
    if let Some(pw) = req.password {
        password_changed = true;
        if pw.is_empty() {
            row.password_hash = None;
        } else {
            if pw.len() < MIN_PASSWORD_LEN {
                return Err(ApiErr::BadRequest(format!(
                    "password must be at least {MIN_PASSWORD_LEN} characters"
                )));
            }
            if pw.len() > crate::auth::MAX_PASSWORD_LEN {
                return Err(ApiErr::BadRequest(format!(
                    "password must be at most {} characters",
                    crate::auth::MAX_PASSWORD_LEN
                )));
            }
            row.password_hash = Some(
                tokio::task::spawn_blocking(move || crypto::hash_password(&pw))
                    .await
                    .map_err(|e| ApiErr::Internal(e.into()))?
                    .map_err(|e| ApiErr::Internal(e.into()))?,
            );
        }
    }

    let now = now_ms();
    row.role = next_role;
    let newly_disabled = !row.is_disabled() && next_disabled;
    row.disabled_at = if next_disabled {
        Some(row.disabled_at.unwrap_or(now))
    } else {
        None
    };
    row.updated_at = now;

    db::users::update(&state.db, &row).await?;
    if newly_disabled || password_changed {
        db::sessions::delete_for_user(&state.db, id).await?;
        state.disconnect_user(id);
    }
    Ok(Json(db::users::to_public(&state.db, row).await?))
}

/// `DELETE /api/v1/users/{user_id}` (admin only).
pub async fn delete(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    auth.require_admin()?;
    let id: UserId = parse_id(&id, "user")?;
    if id == auth.user_id {
        return Err(ApiErr::Conflict(
            "you cannot delete your own account".into(),
        ));
    }
    let row = db::users::get(&state.db, id)
        .await?
        .ok_or_else(|| ApiErr::NotFound(format!("user {id}")))?;
    if row.role.is_admin() && !row.is_disabled() {
        let count = db::users::count_active_admins(&state.db).await?;
        if count <= 1 {
            return Err(ApiErr::Conflict(
                "cannot delete the last active administrator".into(),
            ));
        }
    }

    // Refuse deletion while any of this user's chats are actively running.
    let projects = db::projects::list_for_user(&state.db, id).await?;
    for p in &projects {
        let blocks = db::blocks::list_page(&state.db, p.id, None, 200).await?;
        if blocks.iter().any(|b| b.status == BlockStatus::Running) {
            return Err(ApiErr::Conflict(format!(
                "user \"{}\" still has running chats in project \"{}\"; cancel them first",
                row.username, p.name
            )));
        }
    }

    db::users::delete(&state.db, id).await?;
    state.disconnect_user(id);

    // Clean up bare mirrors and per-user SSH key on disk.
    for p in projects {
        state.forget_project_owner(p.id);
        let _ = tokio::fs::remove_dir_all(state.repos.bare_path(p.id)).await;
    }
    let _ = state.repos.delete_ssh_key(id).await;
    state.repos.clear_credentials(id);

    Ok(StatusCode::NO_CONTENT)
}
