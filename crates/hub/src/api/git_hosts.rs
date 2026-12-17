//! `/git-hosts/**`: accounts on GitHub, GitLab and Gitea/Forgejo hosts (see `crate::forge::hosts`).

use super::body;
use crate::{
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

pub async fn list(State(state): State<AppState>) -> ApiResult<Json<Vec<GitHost>>> {
    Ok(Json(hosts::list(&state).await?))
}

pub async fn upsert(
    State(state): State<AppState>,
    req: Result<Json<UpsertGitHostRequest>, JsonRejection>,
) -> ApiResult<Json<GitHost>> {
    Ok(Json(hosts::upsert(&state, body(req)?).await?))
}

pub async fn delete(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<GitHost>> {
    Ok(Json(hosts::delete(&state, &id).await?))
}

/// Ask the host who the token belongs to.
pub async fn check(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<Json<GitHostCheck>> {
    let a = hosts::get(&state, &id).await?;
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

/// `GET /git-ssh-key`: the public half of the Hub's SSH key for Git, if it has one.
pub async fn ssh_key(State(state): State<AppState>) -> ApiResult<Json<Option<GitSshKey>>> {
    Ok(Json(state.repos.ssh_key().await?))
}

/// `PUT /git-ssh-key`: use a pasted private key, or make a new one.
pub async fn set_ssh_key(
    State(state): State<AppState>,
    req: Result<Json<SetGitSshKeyRequest>, JsonRejection>,
) -> ApiResult<Json<GitSshKey>> {
    let req = body(req)?;
    let pasted = req.private_key.as_deref().filter(|k| !k.trim().is_empty());
    state
        .repos
        .set_ssh_key(pasted)
        .await
        .map(Json)
        .map_err(|e| ApiErr::BadRequest(e.to_string()))
}

/// `DELETE /git-ssh-key`.
pub async fn delete_ssh_key(State(state): State<AppState>) -> ApiResult<StatusCode> {
    state.repos.delete_ssh_key().await?;
    Ok(StatusCode::NO_CONTENT)
}
