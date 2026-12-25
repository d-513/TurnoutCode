//! The credential store (docs/Credentials.md): values sealed with `TURNOUT_SECRET_KEY`, names in
//! the clear. Who gets one and how is in `scheduler/credentials.rs`.

use crate::{
    crypto::{self, SecretKey},
    db::{self, credentials::CredentialRow},
    error::{ApiErr, ApiResult},
    state::AppState,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use turnout_protocol::{
    agent_setup,
    credentials::{
        self as creds, Credential, Delivered, LoginRead, SaveCredentialRequest, valid_file,
        valid_var,
    },
    ids::{CredentialId, HarnessProfileId, ProjectId, UserId},
    model::{CredentialPolicy, HarnessKind, HarnessProfileSecret},
    now_ms,
};

/// What is sealed.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Values {
    pub env: BTreeMap<String, String>,
    pub files: BTreeMap<String, String>,
}

fn aad(id: CredentialId) -> Vec<u8> {
    format!("turnout/credential/v1/{id}").into_bytes()
}

pub fn key(state: &AppState) -> ApiResult<SecretKey> {
    SecretKey::from_hex(&state.config.secret_key)
        .map_err(|e| ApiErr::Internal(anyhow::anyhow!("TURNOUT_SECRET_KEY: {e}")))
}

pub fn seal(key: &SecretKey, id: CredentialId, v: &Values) -> ApiResult<Vec<u8>> {
    let json = serde_json::to_vec(v).map_err(|e| ApiErr::Internal(e.into()))?;
    key.seal(&aad(id), &json)
        .map_err(|e| ApiErr::Internal(anyhow::anyhow!("{e}")))
}

pub async fn values(state: &AppState, c: &CredentialRow) -> ApiResult<Values> {
    let blob = db::credentials::sealed(&state.db, c.id)
        .await?
        .ok_or_else(|| ApiErr::NotFound(format!("credential {}", c.id)))?;
    let json = key(state)?.open(&aad(c.id), &blob).map_err(|e| {
        ApiErr::Conflict(format!(
            "\"{}\" can't be decrypted ({e}). Was TURNOUT_SECRET_KEY changed? Delete it and make it again.",
            c.name
        ))
    })?;
    serde_json::from_slice(&json).map_err(|e| ApiErr::Internal(e.into()))
}

pub async fn delivered(state: &AppState, c: &CredentialRow) -> ApiResult<Delivered> {
    let v = values(state, c).await?;
    Ok(Delivered {
        id: c.id,
        name: c.name.clone(),
        tool: c.tool.clone(),
        env: v.env,
        files: v.files,
    })
}

/// `Err(why)`: not for a chat of `project` on a computer (`sandbox` false) or in a sandbox.
pub async fn allowed(
    state: &AppState,
    c: &CredentialRow,
    project: ProjectId,
    sandbox: bool,
) -> ApiResult<Result<(), String>> {
    if sandbox && !c.in_sandboxes {
        return Ok(Err("only for computers, not for sandboxes".into()));
    }
    if !sandbox && !c.on_computers {
        return Ok(Err("only for sandboxes".into()));
    }
    if !c.all_projects && !db::credentials::in_project(&state.db, c.id, project).await? {
        return Ok(Err("not for this project".into()));
    }
    Ok(Ok(()))
}

pub async fn view(state: &AppState, c: CredentialRow) -> ApiResult<Credential> {
    let projects = if c.all_projects {
        None
    } else {
        Some(db::credentials::projects(&state.db, c.id).await?)
    };
    Ok(Credential {
        uses: db::credentials::uses(&state.db, c.id).await?,
        id: c.id,
        name: c.name,
        tool: c.tool,
        policy: c.policy,
        computers: c.on_computers,
        sandboxes: c.in_sandboxes,
        projects,
        check: c.check_cmd,
        env: c.env_names,
        files: c.file_paths,
        read_from: c.read_from,
        read_at: c.read_at,
        updated_at: c.updated_at,
    })
}

pub async fn list(state: &AppState, owner: UserId) -> ApiResult<Vec<Credential>> {
    let mut out = Vec::new();
    for c in db::credentials::list_for_user(&state.db, owner).await? {
        out.push(view(state, c).await?);
    }
    Ok(out)
}

fn check_values(env: &BTreeMap<String, String>, files: &BTreeMap<String, String>) -> ApiResult<()> {
    if let Some(k) = env.keys().find(|k| !valid_var(k)) {
        return Err(ApiErr::BadRequest(format!(
            "{k:?} is not a valid variable name"
        )));
    }
    if let Some(p) = files.keys().find(|p| !valid_file(p)) {
        return Err(ApiErr::BadRequest(format!(
            "{p:?} must be a file path in the home directory, like .config/gh/hosts.yml"
        )));
    }
    Ok(())
}

/// Create (`id` None) or change a credential owned by `owner`. `read`: values from *Use my login*
/// and the node's name; they replace all others.
pub async fn save(
    state: &AppState,
    owner: UserId,
    id: Option<CredentialId>,
    req: SaveCredentialRequest,
    read: Option<(LoginRead, String)>,
) -> ApiResult<CredentialRow> {
    let name = req.name.trim();
    if name.is_empty() {
        return Err(ApiErr::BadRequest("a credential needs a name".into()));
    }
    if creds::preset(&req.tool).is_none() {
        return Err(ApiErr::BadRequest(format!(
            "there is no preset {:?}",
            req.tool
        )));
    }
    if !req.computers && !req.sandboxes {
        return Err(ApiErr::BadRequest(
            "allow it for computers, sandboxes or both".into(),
        ));
    }
    if let Some(projects) = &req.projects {
        for pid in projects {
            if !db::projects::is_owned(&state.db, *pid, owner).await? {
                return Err(ApiErr::NotFound(format!("project {pid}")));
            }
        }
    }
    // Read-modify-write of a sealed blob: one at a time.
    static SAVING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = SAVING.lock().await;

    let current = match id {
        Some(id) => Some(
            db::credentials::get_owned(&state.db, id, owner)
                .await?
                .ok_or_else(|| ApiErr::NotFound(format!("credential {id}")))?,
        ),
        None => None,
    };
    if let Some(other) = db::credentials::by_name(&state.db, owner, name).await?
        && Some(other.id) != id
    {
        return Err(ApiErr::Conflict(format!(
            "there is a credential called \"{name}\" already"
        )));
    }
    let mut values = match &current {
        Some(c) => self::values(state, c).await?,
        None => Values::default(),
    };
    let (mut read_from, mut read_at) = current
        .as_ref()
        .map_or((None, None), |c| (c.read_from.clone(), c.read_at));
    match read {
        Some((r, node)) => {
            values = Values {
                env: r.env,
                files: r.files,
            };
            read_from = Some(node);
            read_at = Some(now_ms());
        }
        None => {
            let merge = |into: &mut BTreeMap<String, String>,
                         patch: BTreeMap<String, Option<String>>| {
                for (k, v) in patch {
                    match v {
                        Some(v) => into.insert(k, v),
                        None => into.remove(&k),
                    };
                }
            };
            merge(&mut values.env, req.env);
            merge(&mut values.files, req.files);
        }
    }
    check_values(&values.env, &values.files)?;
    if values.env.is_empty() && values.files.is_empty() {
        return Err(ApiErr::BadRequest(
            "a credential needs at least one variable or file".into(),
        ));
    }
    let row = CredentialRow {
        id: id.unwrap_or_default(),
        owner_user_id: owner,
        name: name.to_owned(),
        tool: req.tool.clone(),
        // Agents' logins are there before the agent can ask for anything.
        policy: if creds::agents_of(&req.tool).is_empty() {
            req.policy
        } else {
            CredentialPolicy::Auto
        },
        on_computers: req.computers,
        in_sandboxes: req.sandboxes,
        all_projects: req.projects.is_none(),
        check_cmd: req.check.filter(|c| !c.trim().is_empty()),
        env_names: values.env.keys().cloned().collect(),
        file_paths: values.files.keys().cloned().collect(),
        read_from,
        read_at,
        updated_at: now_ms(),
    };
    let sealed = seal(&key(state)?, row.id, &values)?;
    let mut tx = db::begin_write(&state.db).await?;
    db::credentials::upsert(&mut *tx, &row, &sealed).await?;
    db::credentials::clear_projects(&mut *tx, row.id).await?;
    for p in req.projects.iter().flatten() {
        db::credentials::add_project(&mut *tx, row.id, *p).await?;
    }
    tx.commit().await?;
    Ok(row)
}

// ---------------------------------------------------------------------------
// Agents' logins used to be part of their harness profile
// ---------------------------------------------------------------------------

/// Move agents' logins out of their harness profiles into credentials of their agent's preset,
/// for computers and sandboxes and every project, as before. Runs at every start; once a profile
/// holds no login there is nothing left to do.
pub async fn adopt_agent_logins(state: &AppState) -> anyhow::Result<()> {
    let key = SecretKey::from_hex(&state.config.secret_key)?;
    for (owner, meta) in db::harness::list_all_with_owner(&state.db).await? {
        let bound = db::harness::bound_to(&state.db, meta.id).await?;
        let Some(blob) = db::harness::get_blob(&state.db, meta.id).await? else {
            continue;
        };
        let mut secret = match crypto::decrypt_profile(&key, meta.id, &blob) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(profile = %meta.name, error = %e, "can't open a harness profile to move its login");
                continue;
            }
        };
        let logins = split_logins(&mut secret, &bound);
        if logins.is_empty() {
            continue;
        }
        for (harness, values) in logins {
            let preset = creds::agent_preset(harness);
            let mut name = preset.name.to_owned();
            let mut n = 2;
            while db::credentials::by_name(&state.db, owner, &name)
                .await?
                .is_some()
            {
                name = format!("{} {n}", preset.name);
                n += 1;
            }
            let row = CredentialRow {
                id: CredentialId::new(),
                owner_user_id: owner,
                name,
                tool: preset.id.to_owned(),
                policy: CredentialPolicy::Auto,
                on_computers: true,
                in_sandboxes: true,
                all_projects: true,
                check_cmd: None,
                env_names: values.env.keys().cloned().collect(),
                file_paths: values.files.keys().cloned().collect(),
                read_from: None,
                read_at: None,
                updated_at: now_ms(),
            };
            let sealed = seal(&key, row.id, &values).map_err(|e| anyhow::anyhow!("{e}"))?;
            db::credentials::upsert(&state.db, &row, &sealed).await?;
            tracing::info!(credential = %row.name, "moved an agent's login into the credentials");
        }
        rewrite_profile(state, owner, &key, meta.id, &meta.name, &secret).await?;
    }
    Ok(())
}

async fn rewrite_profile(
    state: &AppState,
    owner: UserId,
    key: &SecretKey,
    id: HarnessProfileId,
    name: &str,
    secret: &HarnessProfileSecret,
) -> anyhow::Result<()> {
    let blob = crypto::encrypt_profile(key, id, secret)?;
    db::harness::upsert(&state.db, owner, id, name, &blob, now_ms()).await?;
    Ok(())
}

/// Takes the login variables and files of the agents in `bound` out of `secret`, per agent.
fn split_logins(
    secret: &mut HarnessProfileSecret,
    bound: &[HarnessKind],
) -> Vec<(HarnessKind, Values)> {
    let mut out: Vec<(HarnessKind, Values)> = Vec::new();
    for h in bound {
        let mut v = Values::default();
        for k in agent_setup::login_vars(*h) {
            if let Some(val) = secret.env.get(*k) {
                v.env.insert((*k).to_owned(), val.clone());
            }
        }
        for f in agent_setup::login_files(*h) {
            if let Some(text) = secret.files.get(*f) {
                v.files.insert((*f).to_owned(), text.clone());
            }
        }
        if !(v.env.is_empty() && v.files.is_empty()) {
            out.push((*h, v));
        }
    }
    for (_, v) in &out {
        for k in v.env.keys() {
            secret.env.remove(k);
        }
        for f in v.files.keys() {
            secret.files.remove(f);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logins_leave_the_profile() {
        let mut s = HarnessProfileSecret {
            env: [
                ("ANTHROPIC_API_KEY", "sk"),
                ("GEMINI_API_KEY", "g"),
                ("FOO", "bar"),
            ]
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .into(),
            files: [
                (".claude/.credentials.json", "{}"),
                (".claude/settings.json", "{}"),
            ]
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .into(),
            ..Default::default()
        };
        let got = split_logins(&mut s, &[HarnessKind::ClaudeCode, HarnessKind::Antigravity]);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].0, HarnessKind::ClaudeCode);
        assert_eq!(
            got[0].1.env.keys().collect::<Vec<_>>(),
            ["ANTHROPIC_API_KEY"]
        );
        assert_eq!(
            got[0].1.files.keys().collect::<Vec<_>>(),
            [".claude/.credentials.json"]
        );
        assert_eq!(got[1].1.env.keys().collect::<Vec<_>>(), ["GEMINI_API_KEY"]);
        assert_eq!(s.env.keys().collect::<Vec<_>>(), ["FOO"]);
        assert_eq!(
            s.files.keys().collect::<Vec<_>>(),
            [".claude/settings.json"]
        );
        assert!(split_logins(&mut s, &[HarnessKind::ClaudeCode]).is_empty());
    }
}
