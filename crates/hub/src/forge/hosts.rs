//! Accounts on Git hosts: one per host name, token sealed with `TURNOUT_SECRET_KEY`. `TURNOUT_GITHUB_TOKEN`
//! from the Hub's configuration is the github.com account unless one is configured here.
//!
//! The Hub's own `git` (fetch, push to origin) authenticates with them over https through
//! `http.<base_url>/.extraHeader`, passed in the environment ([`crate::git::RepoStore`]).

use super::origin::{HostLike, host_of, normalize_base};
use crate::{
    crypto::SecretKey,
    db::{self, git_hosts::GitHostRow},
    error::{ApiErr, ApiResult},
    state::AppState,
};
use turnout_protocol::{
    api::{GitHost, UpsertGitHostRequest},
    model::ForgeKind,
    now_ms,
};

/// Id of the account that `TURNOUT_GITHUB_TOKEN` gives the Hub.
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

/// Every account, with tokens.
pub async fn accounts(state: &AppState) -> anyhow::Result<Vec<Account>> {
    let key = key(state)?;
    let mut out = Vec::new();
    for r in db::git_hosts::list(&state.db).await? {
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
    let env = state
        .config
        .github_token
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty());
    if let Some(token) = env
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

pub async fn list(state: &AppState) -> ApiResult<Vec<GitHost>> {
    Ok(accounts(state)
        .await
        .map_err(ApiErr::Internal)?
        .iter()
        .map(Account::public)
        .collect())
}

pub async fn get(state: &AppState, id: &str) -> ApiResult<Account> {
    accounts(state)
        .await
        .map_err(ApiErr::Internal)?
        .into_iter()
        .find(|a| a.id == id)
        .ok_or_else(|| ApiErr::NotFound(format!("Git host {id}")))
}

/// Add an account, or replace the one of the same host.
pub async fn upsert(state: &AppState, req: UpsertGitHostRequest) -> ApiResult<GitHost> {
    let base_url = normalize_base(&req.base_url).ok_or_else(|| {
        ApiErr::BadRequest("base_url must be an http(s) address, e.g. https://gitlab.com".into())
    })?;
    let host = host_of(&base_url).expect("normalized");
    let existing = db::git_hosts::by_host(&state.db, &host).await?;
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
        kind: req.kind.as_str().into(),
        base_url,
        host,
        encrypted_token,
        updated_at: now_ms(),
    };
    db::git_hosts::upsert(&state.db, &row).await?;
    apply_credentials(state).await;
    Ok(get(state, &id).await?.public())
}

pub async fn delete(state: &AppState, id: &str) -> ApiResult<GitHost> {
    let account = get(state, id).await?;
    if account.from_env {
        return Err(ApiErr::Conflict(
            "this account comes from the Hub's github_token (TURNOUT_GITHUB_TOKEN)".into(),
        ));
    }
    db::git_hosts::delete(&state.db, id).await?;
    apply_credentials(state).await;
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

/// Hand the current tokens to the Hub's `git`. At start and after every change.
pub async fn apply_credentials(state: &AppState) {
    match accounts(state).await {
        Ok(a) => state.repos.set_credentials(git_credentials(&a)),
        Err(e) => tracing::warn!(error = %e, "can't load the accounts of Git hosts"),
    }
}
