//! Per-user accounts on Git hosts: one per `(owner_user_id, host)`, token sealed with
//! `TURNOUT_SECRET_KEY`. `TURNOUT_GITHUB_TOKEN` from the Hub's configuration is the fallback
//! github.com account for administrators only (unless they configured their own).

use super::origin::{HostLike, host_of, normalize_base};
use crate::{
    crypto::SecretKey,
    db::{self, git_hosts::GitHostRow},
    error::{ApiErr, ApiResult},
    state::AppState,
};
use turnout_protocol::{
    api::{GitHost, UpsertGitHostRequest},
    ids::UserId,
    model::ForgeKind,
    now_ms,
};

/// Id of the account that `TURNOUT_GITHUB_TOKEN` gives admin users.
pub const ENV_GITHUB: &str = "env:github.com";

/// An account with its token in the clear. Never logged, never sent.
#[derive(Clone)]
pub struct Account {
    pub id: String,
    pub kind: ForgeKind,
    pub base_url: String,
    pub host: String,
    pub token: Option<String>,
    pub from_env: bool,
}

impl std::fmt::Debug for Account {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Account")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("base_url", &self.base_url)
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

impl HostLike for Account {
    fn kind(&self) -> ForgeKind {
        self.kind
    }
    fn base_url(&self) -> &str {
        &self.base_url
    }
}

impl Account {
    pub fn public(&self) -> GitHost {
        GitHost {
            id: self.id.clone(),
            kind: self.kind,
            base_url: self.base_url.clone(),
            host: self.host.clone(),
            token_set: self.token.is_some(),
            from_env: self.from_env,
        }
    }
}

fn key(state: &AppState) -> anyhow::Result<SecretKey> {
    SecretKey::from_hex(&state.config.secret_key)
        .map_err(|e| anyhow::anyhow!("TURNOUT_SECRET_KEY: {e}"))
}

fn aad(id: &str) -> Vec<u8> {
    format!("turnout/git_host/v1/{id}").into_bytes()
}

/// Every account of `owner`, with tokens. `TURNOUT_GITHUB_TOKEN` fallback applies only to admins.
pub async fn accounts(state: &AppState, owner: UserId) -> anyhow::Result<Vec<Account>> {
    let key = key(state)?;
    let mut out = Vec::new();
    for r in db::git_hosts::list_for_user(&state.db, owner).await? {
        let token = match &r.encrypted_token {
            Some(blob) => match key.open(&aad(&r.id), blob) {
                Ok(t) => Some(String::from_utf8(t)?),
                Err(e) => {
                    tracing::warn!(host = %r.host, error = %e, "can't read the token of a Git host");
                    None
                }
            },
            None => None,
        };
        out.push(Account {
            kind: r.kind.parse()?,
            id: r.id,
            base_url: r.base_url,
            host: r.host,
            token,
            from_env: false,
        });
    }
    let is_admin = db::users::get(&state.db, owner)
        .await?
        .is_some_and(|u| u.role.is_admin());
    let env = state
        .config
        .github_token
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty());
    if is_admin
        && let Some(token) = env
        && !out.iter().any(|a| a.host == "github.com")
    {
        out.push(Account {
            id: ENV_GITHUB.into(),
            kind: ForgeKind::Github,
            base_url: "https://github.com".into(),
            host: "github.com".into(),
            token: Some(token.to_owned()),
            from_env: true,
        });
    }
    Ok(out)
}

pub async fn list(state: &AppState, owner: UserId) -> ApiResult<Vec<GitHost>> {
    Ok(accounts(state, owner)
        .await
        .map_err(ApiErr::Internal)?
        .iter()
        .map(Account::public)
        .collect())
}

pub async fn get(state: &AppState, owner: UserId, id: &str) -> ApiResult<Account> {
    accounts(state, owner)
        .await
        .map_err(ApiErr::Internal)?
        .into_iter()
        .find(|a| a.id == id)
        .ok_or_else(|| ApiErr::NotFound(format!("Git host {id}")))
}

/// Add an account for `owner`, or replace the one of the same host.
pub async fn upsert(
    state: &AppState,
    owner: UserId,
    req: UpsertGitHostRequest,
) -> ApiResult<GitHost> {
    let base_url = normalize_base(&req.base_url).ok_or_else(|| {
        ApiErr::BadRequest("base_url must be an http(s) address, e.g. https://gitlab.com".into())
    })?;
    let host = host_of(&base_url).expect("normalized");
    let existing = db::git_hosts::by_host(&state.db, owner, &host).await?;
    let id = existing
        .as_ref()
        .map_or_else(|| uuid::Uuid::now_v7().to_string(), |r| r.id.clone());
    let token = req.token.as_deref().map(str::trim);
    let encrypted_token = match token {
        Some("") => None,
        Some(t) => Some(
            key(state)
                .and_then(|k| Ok(k.seal(&aad(&id), t.as_bytes())?))
                .map_err(ApiErr::Internal)?,
        ),
        None => existing.and_then(|r| r.encrypted_token),
    };
    let row = GitHostRow {
        id: id.clone(),
        owner_user_id: owner,
        kind: req.kind.as_str().into(),
        base_url,
        host,
        encrypted_token,
        updated_at: now_ms(),
    };
    db::git_hosts::upsert(&state.db, &row).await?;
    apply_credentials_for(state, owner).await;
    Ok(get(state, owner, &id).await?.public())
}

pub async fn delete(state: &AppState, owner: UserId, id: &str) -> ApiResult<GitHost> {
    let account = get(state, owner, id).await?;
    if account.from_env {
        return Err(ApiErr::Conflict(
            "this account comes from the Hub's github_token (TURNOUT_GITHUB_TOKEN)".into(),
        ));
    }
    db::git_hosts::delete(&state.db, owner, id).await?;
    apply_credentials_for(state, owner).await;
    Ok(account.public())
}

/// User name Git sends with a token as its password.
fn git_user(kind: ForgeKind) -> &'static str {
    match kind {
        ForgeKind::Gitlab => "oauth2",
        ForgeKind::Github | ForgeKind::Gitea => "x-access-token",
    }
}

/// `(url prefix, header)` for every account with a token.
pub fn git_credentials(accounts: &[Account]) -> Vec<(String, String)> {
    accounts
        .iter()
        .filter_map(|a| {
            let token = a.token.as_deref()?;
            let basic =
                crate::git::base64_encode(format!("{}:{token}", git_user(a.kind)).as_bytes());
            Some((
                format!("{}/", a.base_url.trim_end_matches('/')),
                format!("Authorization: Basic {basic}"),
            ))
        })
        .collect()
}

/// Hand `owner`'s tokens to the Hub's `git`.
pub async fn apply_credentials_for(state: &AppState, owner: UserId) {
    match accounts(state, owner).await {
        Ok(a) => state.repos.set_credentials(owner, git_credentials(&a)),
        Err(e) => tracing::warn!(%owner, error = %e, "can't load Git host accounts"),
    }
}

/// Load every user's Git credentials and project-owner mappings into `RepoStore` (at startup).
pub async fn apply_all_credentials(state: &AppState) {
    if let Ok(projects) = db::projects::list_with_owner(&state.db).await {
        for (p, owner) in projects {
            if let Some(u) = owner {
                state.remember_project_owner(p.id, u);
            }
        }
    }
    if let Ok(users) = db::users::list(&state.db).await {
        for u in users {
            apply_credentials_for(state, u.id).await;
        }
    }
}
