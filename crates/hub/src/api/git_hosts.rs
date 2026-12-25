//! `/git-hosts/**`: per-user accounts on GitHub, GitLab and Gitea/Forgejo hosts + per-user SSH key.

use super::body;
use crate::{
    auth::AuthUser,
    error::{ApiErr, ApiResult},
    forge::{self, hosts},
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, State, rejection::JsonRejection},
    http::StatusCode,
};
use turnout_protocol::api::{
    GitHost, GitHostCheck, GitSshKey, SetGitSshKeyRequest, UpsertGitHostRequest,
};

pub async fn list(State(state): State<AppState>, auth: AuthUser) -> ApiResult<Json<Vec<GitHost>>> {
    Ok(Json(hosts::list(&state, auth.user_id).await?))
}

pub async fn upsert(
    State(state): State<AppState>,
    auth: AuthUser,
    req: Result<Json<UpsertGitHostRequest>, JsonRejection>,
) -> ApiResult<Json<GitHost>> {
    Ok(Json(hosts::upsert(&state, auth.user_id, body(req)?).await?))
}

pub async fn delete(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<GitHost>> {
    Ok(Json(hosts::delete(&state, auth.user_id, &id).await?))
}

/// Ask the host who the token belongs to.
pub async fn check(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
) -> ApiResult<Json<GitHostCheck>> {
    let a = hosts::get(&state, auth.user_id, &id).await?;
    let Some(token) = a.token.as_deref() else {
        return Ok(Json(GitHostCheck {
            ok: false,
            login: None,
            error: Some("No token is set.".into()),
        }));
    };
    let client = forge::client(a.kind, &a.base_url, token).map_err(ApiErr::Internal)?;
    Ok(Json(match client.whoami().await {
        Ok(login) => GitHostCheck {
            ok: true,
            login: Some(login),
            error: None,
        },
        Err(e) => GitHostCheck {
            ok: false,
            login: None,
            error: Some(format!("{e:#}")),
        },
    }))
}

/// `GET /git-ssh-key`: the public half of this user's SSH key for Git, if they have one.
pub async fn ssh_key(
    State(state): State<AppState>,
    auth: AuthUser,
) -> ApiResult<Json<Option<GitSshKey>>> {
    Ok(Json(state.repos.ssh_key(auth.user_id).await?))
}

/// `PUT /git-ssh-key`: use a pasted private key, or make a new one for this user.
pub async fn set_ssh_key(
    State(state): State<AppState>,
    auth: AuthUser,
    req: Result<Json<SetGitSshKeyRequest>, JsonRejection>,
) -> ApiResult<Json<GitSshKey>> {
    let req = body(req)?;
    let pasted = req.private_key.as_deref().filter(|k| !k.trim().is_empty());
    state
        .repos
        .set_ssh_key(auth.user_id, pasted)
        .await
        .map(Json)
        .map_err(|e| ApiErr::BadRequest(e.to_string()))
}

/// `DELETE /git-ssh-key`.
pub async fn delete_ssh_key(
    State(state): State<AppState>,
    auth: AuthUser,
) -> ApiResult<StatusCode> {
    state.repos.delete_ssh_key(auth.user_id).await?;
    Ok(StatusCode::NO_CONTENT)
}
