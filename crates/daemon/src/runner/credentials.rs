//! Credentials in chats (docs/Credentials.md). Every chat on this node has a private folder,
//! `$TURNOUT_CREDENTIALS` (RAM-backed where possible, `0700`, gone when the chat leaves the node):
//!
//! * `home/`: files of the credentials it was given, by their path in a home directory. In
//!   sandboxes also the agent's own setup ([`super::profile`]), and tool-specific path variables
//!   (`GH_CONFIG_DIR`, `DOCKER_CONFIG`, …) point there from the start without overriding
//!   `XDG_CONFIG_HOME`, so sandbox `$HOME/.config` dotfiles stay visible. On computers nothing is
//!   ever written into the user's home.
//! * `env`: an `export` per variable, for commands of processes that started before
//!   (`. "$TURNOUT_CREDENTIALS/env"`); Claude Code reads it before each command (`CLAUDE_ENV_FILE`).
//! * `git-credentials`, `ssh-key`: what Git uses in sandboxes ([`use_chat_logins`]).
//!
//! Agents ask through Turnout's tools ([`definitions`]); the Hub decides.

use super::Runner;
use crate::mask::Masker;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::oneshot;
use turnout_protocol::{
    credentials::{Delivered, Offer, OfferState, PATH_VARS, RequestOutcome, SSH_KEY, git_logins},
    ids::{BlockId, CredentialId, GrantId},
    model::HarnessKind,
    rpc::{DaemonRequest, HubResponse},
};

/// How long `request_credential` waits for the user.
const WAIT: Duration = Duration::from_secs(120);

pub const INSTRUCTIONS: &str = "If a command needs a login (gh, git push, wrangler, gcloud, npm, \
docker, aws, ...), look at `credentials` before logging in yourself or asking the user for a token \
in the chat, and ask for one with `request_credential`.";

// ---------------------------------------------------------------------------
// One chat's folder
// ---------------------------------------------------------------------------

pub struct ChatFolder {
    dir: PathBuf,
    sandbox: bool,
    given: BTreeMap<CredentialId, Delivered>,
    git_name: Option<String>,
    git_email: Option<String>,
}

impl Drop for ChatFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn private_dir(p: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(p)
}

fn private_file(p: &Path, contents: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(p)?;
    f.write_all(contents.as_bytes())
}

/// `'…'` for `sh`.
fn quoted(v: &str) -> String {
    format!("'{}'", v.replace('\'', "'\\''"))
}

fn pct(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub const FOLDER_PREFIX: &str = "turnout-chat-";

impl ChatFolder {
    /// `<base>/turnout-chat-<name>`, empty.
    pub fn create(base: &Path, name: &str, sandbox: bool) -> std::io::Result<Self> {
        let dir = base.join(format!("{FOLDER_PREFIX}{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        private_dir(&dir.join("home"))?;
        let f = Self {
            dir,
            sandbox,
            given: BTreeMap::new(),
            git_name: None,
            git_email: None,
        };
        f.rewrite()?;
        Ok(f)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn home(&self) -> PathBuf {
        self.dir.join("home")
    }

    fn env_file(&self) -> PathBuf {
        self.dir.join("env")
    }

    pub fn has(&self, id: CredentialId) -> bool {
        self.given.contains_key(&id)
    }

    pub fn given(&self) -> impl Iterator<Item = &Delivered> {
        self.given.values()
    }

    /// Variables that tell tools where the given files are, beyond those set from the start.
    fn file_vars(&self) -> Vec<(String, String)> {
        let home = self.home().display().to_string();
        let files: Vec<&String> = self.given.values().flat_map(|d| d.files.keys()).collect();
        let mut out = Vec::new();
        for pv in PATH_VARS {
            if (!self.sandbox || !pv.always) && files.iter().any(|f| pv.covers(f)) {
                out.push((pv.var.to_owned(), pv.value(&home)));
            }
        }
        if files.iter().any(|f| *f == SSH_KEY) {
            let key = self.dir.join("ssh-key").display().to_string();
            let cmd = format!("ssh -i {} -o IdentitiesOnly=yes", quoted(&key));
            out.push(("GIT_SSH_COMMAND".to_owned(), cmd));
        }
        // Only point XDG_CONFIG_HOME at the chat folder if a delivered credential actually has a
        // `.config/` file not covered by any tool-specific PATH_VARS entry (e.g. `tea`).
        let needs_xdg = files
            .iter()
            .any(|f| f.starts_with(".config/") && !PATH_VARS.iter().any(|pv| pv.covers(f)));
        if needs_xdg {
            out.push(("XDG_CONFIG_HOME".to_owned(), format!("{home}/.config")));
        }
        out
    }

    /// The variables of the given credentials, and where their files are.
    fn given_vars(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = self
            .given
            .values()
            .flat_map(|d| d.env.iter().map(|(k, v)| (k.clone(), v.clone())))
            .collect();
        out.extend(self.file_vars());
        out
    }

    /// Sandbox-only Git author/committer identity from the owning user's account.
    /// Never applied on normal computers (`!self.sandbox`).
    pub fn set_git_identity(
        &mut self,
        name: Option<String>,
        email: Option<String>,
    ) -> std::io::Result<()> {
        if !self.sandbox {
            return Ok(());
        }
        self.git_name = name.filter(|s| !s.trim().is_empty());
        self.git_email = email.filter(|s| !s.trim().is_empty());
        self.rewrite()
    }

    fn git_identity_vars(&self) -> Vec<(String, String)> {
        if !self.sandbox {
            return Vec::new();
        }
        let mut out = Vec::new();
        if let Some(ref name) = self.git_name {
            out.push(("GIT_AUTHOR_NAME".to_owned(), name.clone()));
            out.push(("GIT_COMMITTER_NAME".to_owned(), name.clone()));
        }
        if let Some(ref email) = self.git_email {
            out.push(("GIT_AUTHOR_EMAIL".to_owned(), email.clone()));
            out.push(("GIT_COMMITTER_EMAIL".to_owned(), email.clone()));
        }
        out
    }

    /// What every process of the chat starts with.
    pub fn env(&self) -> Vec<(String, String)> {
        let dir = self.dir.display().to_string();
        let mut out = vec![
            ("TURNOUT_CREDENTIALS".to_owned(), dir),
            (
                "CLAUDE_ENV_FILE".to_owned(),
                self.env_file().display().to_string(),
            ),
        ];
        if self.sandbox {
            let home = self.home().display().to_string();
            for pv in PATH_VARS.iter().filter(|p| p.always) {
                out.push((pv.var.to_owned(), pv.value(&home)));
            }
            out.extend(self.git_identity_vars());
        }
        out.extend(self.given_vars());
        out
    }

    pub fn give(&mut self, d: Delivered) -> std::io::Result<()> {
        if let Some(old) = self.given.remove(&d.id) {
            self.remove_files(&old);
        }
        let home = self.home();
        for (rel, text) in &d.files {
            if !turnout_protocol::credentials::valid_file(rel) {
                continue;
            }
            let p = home.join(rel);
            if let Some(parent) = p.parent() {
                private_dir(parent)?;
            }
            private_file(&p, text)?;
        }
        self.given.insert(d.id, d);
        self.rewrite()
    }

    pub fn take(&mut self, id: CredentialId) -> std::io::Result<bool> {
        let Some(old) = self.given.remove(&id) else {
            return Ok(false);
        };
        self.remove_files(&old);
        self.rewrite()?;
        Ok(true)
    }

    fn remove_files(&self, d: &Delivered) {
        for rel in d.files.keys() {
            // Another credential may have the same file.
            if !self.given.values().any(|o| o.files.contains_key(rel)) {
                let _ = std::fs::remove_file(self.home().join(rel));
            }
        }
    }

    fn rewrite(&self) -> std::io::Result<()> {
        let mut env =
            String::from("# Credentials of this chat (Turnout). Rewritten when they change.\n");
        for (k, v) in self.given_vars() {
            env.push_str(&format!("export {k}={}\n", quoted(&v)));
        }
        private_file(&self.env_file(), &env)?;
        let mut git = String::new();
        for d in self.given.values() {
            for l in git_logins(d) {
                git.push_str(&format!(
                    "https://{}:{}@{}\n",
                    pct(&l.user),
                    pct(&l.token),
                    l.host
                ));
            }
        }
        private_file(&self.dir.join("git-credentials"), &git)?;
        let link = self.dir.join("ssh-key");
        let _ = std::fs::remove_file(&link);
        if self.given.values().any(|d| d.files.contains_key(SSH_KEY)) {
            std::os::unix::fs::symlink(self.home().join(SSH_KEY), &link)?;
        }
        Ok(())
    }

    /// What an agent is told when it gets `d`.
    pub fn usage(&self, d: &Delivered, harness: HarnessKind) -> String {
        let mut out = format!("\"{}\" is here.", d.name);
        let home = self.home();
        if !d.files.is_empty() {
            out.push_str("\nFiles:");
            for rel in d.files.keys() {
                let var = PATH_VARS.iter().find(|p| p.covers(rel)).map(|p| p.var);
                let at = if rel == SSH_KEY {
                    self.dir.join("ssh-key")
                } else {
                    home.join(rel)
                };
                out.push_str(&format!("\n- {} (where ~/{rel} would be", at.display()));
                if let Some(v) = var {
                    out.push_str(&format!("; ${v} points there"));
                }
                out.push(')');
            }
        }
        let started_with =
            |k: &str| self.sandbox && PATH_VARS.iter().any(|p| p.always && p.var == k);
        let mut vars: Vec<String> = d.env.keys().cloned().collect();
        let fv = self.file_vars();
        vars.extend(
            fv.iter()
                .filter(|(k, _)| {
                    PATH_VARS
                        .iter()
                        .any(|p| p.var == k && d.files.keys().any(|f| p.covers(f)))
                        || (k == "GIT_SSH_COMMAND" && d.files.contains_key(SSH_KEY))
                })
                .filter(|(k, _)| !started_with(k))
                .map(|(k, _)| k.clone()),
        );
        if !vars.is_empty() {
            out.push_str(&format!("\nVariables: {}.", vars.join(", ")));
            if harness == HarnessKind::ClaudeCode {
                out.push_str(
                    " Your next commands have them: Claude Code reads \"$TURNOUT_CREDENTIALS/env\" \
                     before each command.",
                );
            } else {
                out.push_str(
                    " Commands you run now don't have them yet: start each one that needs them \
                     with `. \"$TURNOUT_CREDENTIALS/env\" && `. From your next turn on you have \
                     them anyway.",
                );
            }
        } else if !d.files.is_empty() {
            out.push_str("\nTools find them from your next command on.");
        }
        let hosts: Vec<String> = git_logins(d).into_iter().map(|l| l.host).collect();
        if !hosts.is_empty() && self.sandbox {
            out.push_str(&format!(
                "\nGit uses it for https remotes on {}: `git push` works now.",
                hosts.join(", ")
            ));
        }
        if d.files.contains_key(SSH_KEY) && self.sandbox {
            out.push_str("\nGit uses the SSH key for ssh remotes now.");
        }
        out.push_str("\nNever print or copy the values; output that contains them is masked.");
        out
    }
}

/// In a sandbox folder: Git takes `https` logins and the SSH key from the chat's folder, whichever
/// chat runs it.
pub async fn use_chat_logins(repo: &Path) -> anyhow::Result<()> {
    let helper = "!f() { test \"$1\" = get && test -n \"$TURNOUT_CREDENTIALS\" && \
                  git credential-store --file=\"$TURNOUT_CREDENTIALS/git-credentials\" get; }; f";
    let ssh = "sh -c 'k=\"$TURNOUT_CREDENTIALS/ssh-key\"; if [ -n \"$TURNOUT_CREDENTIALS\" ] && \
               [ -r \"$k\" ]; then exec ssh -i \"$k\" -o IdentitiesOnly=yes \
               -o StrictHostKeyChecking=accept-new \"$@\"; fi; exec ssh \"$@\"' ssh";
    let git = |args: Vec<&str>| {
        let mut c = tokio::process::Command::new("git");
        c.arg("-C").arg(repo).args(args);
        c
    };
    let _ = git(vec!["config", "--unset-all", "credential.helper"])
        .output()
        .await?;
    for value in ["", helper] {
        let out = git(vec!["config", "--add", "credential.helper", value])
            .output()
            .await?;
        anyhow::ensure!(out.status.success(), "git config credential.helper failed");
    }
    let out = git(vec!["config", "core.sshCommand", ssh]).output().await?;
    anyhow::ensure!(out.status.success(), "git config core.sshCommand failed");
    Ok(())
}

// ---------------------------------------------------------------------------
// The chats of this node
// ---------------------------------------------------------------------------

pub struct Credentials {
    base: PathBuf,
    sandbox: bool,
    chats: Mutex<HashMap<BlockId, ChatFolder>>,
    /// `request_credential` calls waiting for the user.
    waiting: Mutex<HashMap<GrantId, oneshot::Sender<bool>>>,
    /// What to tell an agent with its next message.
    news: Mutex<HashMap<BlockId, Vec<String>>>,
    pub masker: Masker,
}

impl Credentials {
    /// Folders of chats from an earlier run are gone with it.
    pub fn new(base: PathBuf, sandbox: bool, masker: Masker) -> Self {
        for e in std::fs::read_dir(&base).into_iter().flatten().flatten() {
            if e.file_name().to_string_lossy().starts_with(FOLDER_PREFIX) {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
        Self {
            base,
            sandbox,
            chats: Default::default(),
            waiting: Default::default(),
            news: Default::default(),
            masker,
        }
    }

    /// Where the chats' folders are.
    pub fn base(&self) -> PathBuf {
        self.base.clone()
    }

    /// The chat's folder, made if needed. Returns its home and the variables to start with.
    pub fn open(&self, id: BlockId) -> anyhow::Result<(PathBuf, Vec<(String, String)>)> {
        let mut chats = self.chats.lock().unwrap();
        let f = match chats.entry(id) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => e.insert(ChatFolder::create(
                &self.base,
                &id.to_string(),
                self.sandbox,
            )?),
        };
        Ok((f.home(), f.env()))
    }

    pub fn env(&self, id: BlockId) -> Vec<(String, String)> {
        self.chats
            .lock()
            .unwrap()
            .get(&id)
            .map(ChatFolder::env)
            .unwrap_or_default()
    }

    /// The chat left: its folder goes.
    pub fn close(&self, id: BlockId) {
        self.chats.lock().unwrap().remove(&id);
    }

    /// Put `list` into the chat's folder. `false`: the chat isn't here.
    pub fn give(&self, id: BlockId, list: Vec<Delivered>) -> anyhow::Result<bool> {
        let mut chats = self.chats.lock().unwrap();
        let Some(f) = chats.get_mut(&id) else {
            return Ok(false);
        };
        for d in list {
            self.masker.add(d.secrets());
            f.give(d)?;
        }
        Ok(true)
    }

    /// Set sandbox Git identity on the chat's folder (no-op on normal computers).
    pub fn set_git_identity(
        &self,
        id: BlockId,
        name: Option<String>,
        email: Option<String>,
    ) -> anyhow::Result<()> {
        let mut chats = self.chats.lock().unwrap();
        if let Some(f) = chats.get_mut(&id) {
            f.set_git_identity(name, email)?;
        }
        Ok(())
    }

    pub fn take(&self, id: BlockId, list: &[CredentialId]) -> anyhow::Result<bool> {
        let mut chats = self.chats.lock().unwrap();
        let Some(f) = chats.get_mut(&id) else {
            return Ok(false);
        };
        let mut any = false;
        for c in list {
            any |= f.take(*c)?;
        }
        Ok(any)
    }

    fn usage(&self, id: BlockId, c: CredentialId, harness: HarnessKind) -> Option<String> {
        let chats = self.chats.lock().unwrap();
        let f = chats.get(&id)?;
        let d = f.given.get(&c)?;
        Some(f.usage(d, harness))
    }

    fn wait_for(&self, request: GrantId) -> oneshot::Receiver<bool> {
        let (tx, rx) = oneshot::channel();
        self.waiting.lock().unwrap().insert(request, tx);
        rx
    }

    /// The user answered: to the waiting tool call, or with the agent's next message.
    pub fn answered(&self, block: BlockId, request: GrantId, allowed: bool, what: String) {
        let waiter = self.waiting.lock().unwrap().remove(&request);
        if let Some(tx) = waiter
            && tx.send(allowed).is_ok()
        {
            return;
        }
        self.news
            .lock()
            .unwrap()
            .entry(block)
            .or_default()
            .push(what);
    }

    pub fn take_news(&self, block: BlockId) -> Vec<String> {
        self.news.lock().unwrap().remove(&block).unwrap_or_default()
    }
}

// ---------------------------------------------------------------------------
// Tools
// ---------------------------------------------------------------------------

pub fn definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "credentials",
            "description": "Logins the user keeps for agents (GitHub, Cloudflare, Google, npm, ...): which ones this chat has, which you can ask for with `request_credential`, and which aren't for this place. Names only, never values.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
            "annotations": {"readOnlyHint": true},
        }),
        json!({
            "name": "request_credential",
            "description": "Ask for a credential by its name from `credentials`. Some are given at once; for others the user is asked, and this waits up to two minutes for the answer. The answer says where the files and variables are and how to use them.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "Name of the credential"},
                    "reason": {"type": "string", "description": "What you need it for, in a few words the user will read"},
                },
                "required": ["name", "reason"],
                "additionalProperties": false,
            },
        }),
    ]
}

pub fn is_tool(name: &str) -> bool {
    matches!(name, "credentials" | "request_credential")
}

fn listing(offers: &[Offer], here: &[String]) -> String {
    if offers.is_empty() {
        return "There are no credentials. The user can add them in Settings → Credentials.".into();
    }
    let mut out = String::from("Credentials (names only):");
    for o in offers {
        let state = match &o.state {
            OfferState::Given => "here",
            OfferState::Auto => "given when you ask",
            OfferState::Ask => "the user is asked when you ask",
            OfferState::Asked => "asked for, the user hasn't answered yet",
            OfferState::NotHere(why) => why,
        };
        let mut what: Vec<String> = o.env.clone();
        what.extend(o.files.iter().map(|f| format!("~/{f}")));
        out.push_str(&format!("\n- {} ({}): {state}", o.name, o.tool));
        if !what.is_empty() {
            out.push_str(&format!(". {}", what.join(", ")));
        }
    }
    if !here.is_empty() {
        out.push_str(
            "\nThe variables of those that are here are in \"$TURNOUT_CREDENTIALS/env\" \
             (`. \"$TURNOUT_CREDENTIALS/env\" && <command>`).",
        );
    }
    out
}

impl Runner {
    /// `credentials` and `request_credential`.
    pub(super) async fn credential_tool(
        &self,
        chat: BlockId,
        name: &str,
        args: &Value,
    ) -> anyhow::Result<String> {
        let harness = self
            .block(chat)
            .map(|b| b.acp.harness)
            .unwrap_or(HarnessKind::ClaudeCode);
        if name == "credentials" {
            let HubResponse::Offers(offers) = self
                .link
                .request(DaemonRequest::Credentials { block_id: chat })
                .await?
            else {
                anyhow::bail!("unexpected answer from the Hub");
            };
            let here: Vec<String> = offers
                .iter()
                .filter(|o| o.state == OfferState::Given)
                .map(|o| o.name.clone())
                .collect();
            return Ok(listing(&offers, &here));
        }
        let arg = |k: &str| {
            args[k]
                .as_str()
                .map(str::trim)
                .unwrap_or_default()
                .to_owned()
        };
        let (wanted, reason) = (arg("name"), arg("reason"));
        anyhow::ensure!(!wanted.is_empty(), "name is missing");
        anyhow::ensure!(!reason.is_empty(), "say what you need it for in `reason`");
        let req = DaemonRequest::RequestCredential {
            block_id: chat,
            name: wanted.clone(),
            reason,
        };
        let HubResponse::Requested(outcome) = self.link.request(req).await? else {
            anyhow::bail!("unexpected answer from the Hub");
        };
        let request = match outcome {
            RequestOutcome::Given(d) => {
                let id = d.id;
                self.receive_credentials(chat, vec![d], &[])?;
                return self
                    .credentials
                    .usage(chat, id, harness)
                    .ok_or_else(|| anyhow::anyhow!("this chat has no folder here"));
            }
            RequestOutcome::Asked(r) => r,
        };
        let rx = self.credentials.wait_for(request);
        match tokio::time::timeout(WAIT, rx).await {
            Ok(Ok(true)) => {
                let given = self
                    .credentials
                    .chats
                    .lock()
                    .unwrap()
                    .get(&chat)
                    .and_then(|f| {
                        f.given()
                            .find(|d| d.name.eq_ignore_ascii_case(&wanted))
                            .map(|d| d.id)
                    });
                Ok(given
                    .and_then(|id| self.credentials.usage(chat, id, harness))
                    .unwrap_or_else(|| format!("The user allowed \"{wanted}\".")))
            }
            Ok(Ok(false)) => Ok(format!(
                "The user denied \"{wanted}\". Don't ask for it again in this turn; say what you \
                 couldn't do without it."
            )),
            _ => Ok(format!(
                "The user hasn't answered yet. Go on with something else, or end your turn and say \
                 what you are waiting for. If they allow \"{wanted}\" later, you'll be told with \
                 the next message."
            )),
        }
    }

    /// Put credentials into a chat's folder, or take them out. A live agent whose variables
    /// changed is started again from its next turn on (its session is resumed), so it has them.
    pub(super) fn receive_credentials(
        &self,
        chat: BlockId,
        give: Vec<Delivered>,
        take: &[CredentialId],
    ) -> anyhow::Result<bool> {
        let vars = give
            .iter()
            .any(|d| !d.env.is_empty() || !d.files.is_empty());
        let mut here = self.credentials.give(chat, give)?;
        here |= self.credentials.take(chat, take)?;
        if here && (vars || !take.is_empty()) {
            self.refresh_agent_env(chat);
        }
        Ok(here)
    }

    /// `HubRequest::Credentials`.
    pub(super) fn credentials_update(
        &self,
        chat: BlockId,
        give: Vec<Delivered>,
        take: Vec<CredentialId>,
        answered: Option<(GrantId, bool)>,
    ) -> anyhow::Result<()> {
        let names: Vec<String> = give.iter().map(|d| d.name.clone()).collect();
        self.receive_credentials(chat, give, &take)?;
        if let Some((request, allowed)) = answered {
            let what = if allowed {
                format!(
                    "The user allowed {} that you asked for: `credentials` says how to use it.",
                    names.join(", ")
                )
            } else {
                "The user denied a credential you asked for.".to_owned()
            };
            self.credentials.answered(chat, request, allowed, what);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cred(env: &[(&str, &str)], files: &[(&str, &str)]) -> Delivered {
        let own = |l: &[(&str, &str)]| {
            l.iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect()
        };
        Delivered {
            id: CredentialId::new(),
            name: "GitHub".into(),
            tool: "gh".into(),
            env: own(env),
            files: own(files),
        }
    }

    fn vars(f: &ChatFolder) -> HashMap<String, String> {
        f.env().into_iter().collect()
    }

    #[test]
    fn a_chat_folder_on_a_computer() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let mut f = ChatFolder::create(tmp.path(), "a", false).unwrap();
        let dir = f.dir().to_owned();
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        // Nothing points anywhere before something is given.
        assert!(!vars(&f).contains_key("DOCKER_CONFIG"));
        let gh = cred(&[("GH_TOKEN", "ghp_x'y")], &[]);
        let docker = cred(&[], &[(".docker/config.json", "{\"auths\":{}}")]);
        let gh_id = gh.id;
        f.give(gh).unwrap();
        f.give(docker).unwrap();
        let v = vars(&f);
        assert_eq!(v["GH_TOKEN"], "ghp_x'y");
        assert_eq!(
            v["DOCKER_CONFIG"],
            format!("{}/home/.docker", dir.display())
        );
        assert_eq!(v["TURNOUT_CREDENTIALS"], dir.display().to_string());
        let file = dir.join("home/.docker/config.json");
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let env = std::fs::read_to_string(dir.join("env")).unwrap();
        assert!(env.contains("export GH_TOKEN='ghp_x'\\''y'\n"), "{env}");
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(". \"$0\" && printf %s \"$GH_TOKEN|$DOCKER_CONFIG\"")
            .arg(dir.join("env"))
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            format!("ghp_x'y|{}/home/.docker", dir.display())
        );
        // Git in sandboxes only; the file is there anyway.
        let git = std::fs::read_to_string(dir.join("git-credentials")).unwrap();
        assert_eq!(git, "https://x-access-token:ghp_x%27y@github.com\n");

        assert!(f.take(gh_id).unwrap());
        assert!(
            !std::fs::read_to_string(dir.join("env"))
                .unwrap()
                .contains("GH_TOKEN")
        );
        assert!(
            std::fs::read_to_string(dir.join("git-credentials"))
                .unwrap()
                .is_empty()
        );
        drop(f);
        assert!(!dir.exists());
    }

    #[test]
    fn a_chat_folder_in_a_sandbox() {
        let tmp = tempfile::tempdir().unwrap();
        let mut f = ChatFolder::create(tmp.path(), "b", true).unwrap();
        let home = f.home().display().to_string();
        let v = vars(&f);
        // Tool-specific vars point into the folder from the start, without hijacking
        // XDG_CONFIG_HOME (so sandbox $HOME/.config dotfiles remain visible).
        assert_eq!(v["DOCKER_CONFIG"], format!("{home}/.docker"));
        assert_eq!(v["GH_CONFIG_DIR"], format!("{home}/.config/gh"));
        assert!(!v.contains_key("XDG_CONFIG_HOME"));
        assert!(!v.contains_key("GOOGLE_APPLICATION_CREDENTIALS"));
        let adc = cred(
            &[],
            &[(".config/gcloud/application_default_credentials.json", "{}")],
        );
        let ssh = cred(&[], &[(SSH_KEY, "-----BEGIN OPENSSH PRIVATE KEY-----\n")]);
        f.give(adc.clone()).unwrap();
        f.give(ssh).unwrap();
        let text = f.usage(&adc, HarnessKind::Codex);
        let v = vars(&f);
        assert!(
            v["GOOGLE_APPLICATION_CREDENTIALS"].ends_with("application_default_credentials.json")
        );
        assert!(v["GIT_SSH_COMMAND"].contains("ssh-key"));
        assert!(f.dir().join("ssh-key").exists());
        assert!(text.contains("TURNOUT_CREDENTIALS/env"), "{text}");
    }

    #[tokio::test]
    async fn git_takes_the_chats_login() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let git = |args: &[&str], env: &[(String, String)]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .envs(env.iter().cloned())
                .env("GIT_TERMINAL_PROMPT", "0")
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        git(&["init", "-q"], &[]);
        use_chat_logins(&repo).await.unwrap();
        use_chat_logins(&repo).await.unwrap();
        let mut f = ChatFolder::create(tmp.path(), "c", true).unwrap();
        f.give(cred(&[("GH_TOKEN", "ghp_secret")], &[])).unwrap();
        let ask = |env: &[(String, String)]| {
            let mut c = std::process::Command::new("git");
            c.arg("-C")
                .arg(&repo)
                .args(["credential", "fill"])
                .envs(env.iter().cloned())
                .env("GIT_TERMINAL_PROMPT", "0")
                .env("GIT_ASKPASS", "true")
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped());
            let mut child = c.spawn().unwrap();
            use std::io::Write;
            child
                .stdin
                .take()
                .unwrap()
                .write_all(b"protocol=https\nhost=github.com\n\n")
                .unwrap();
            String::from_utf8_lossy(&child.wait_with_output().unwrap().stdout).into_owned()
        };
        let got = ask(&f.env());
        assert!(got.contains("password=ghp_secret"), "{got}");
        assert!(got.contains("username=x-access-token"), "{got}");
        // Another chat, without it.
        let other = ChatFolder::create(tmp.path(), "d", true).unwrap();
        assert!(!ask(&other.env()).contains("ghp_secret"));
        assert_eq!(
            // The repo's own: the system's or the user's config may name helpers too.
            git(
                &["config", "--local", "--get-all", "credential.helper"],
                &[]
            )
            .lines()
            .count(),
            2
        );
    }
}
