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
};
use turnout_protocol::api::{GitHost, GitHostCheck, UpsertGitHostRequest};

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
