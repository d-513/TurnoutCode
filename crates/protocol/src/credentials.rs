//! Credentials: logins that agents can be given ([`docs/Credentials.md`]). A credential is a name,
//! some variables and/or files (relative to the home directory), a policy and where it may go. The
//! Hub stores them encrypted and decides who gets one; nodes put them into a private folder per
//! chat and read them from a computer for *Use my login* ([`PRESETS`]).
//!
//! Agents' own logins are credentials too, of a preset with [`Preset::agents`]: those are given to
//! every chat of that agent when it starts, and are nothing an agent can ask for.

use crate::{
    agent_setup,
    ids::{BlockId, CredentialId, GrantId, NodeId, ProjectId},
    model::{CredentialPolicy, GrantState, HarnessKind, HarnessProfileSecret},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

// ---------------------------------------------------------------------------
// Presets
// ---------------------------------------------------------------------------

/// How *Use my login* finds a login on a computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Read {
    /// Nothing to read: the user types or pastes the values.
    Typed,
    /// Run a command; what it prints is the value of `var` (`gh auth token`).
    Command {
        argv: &'static [&'static str],
        var: &'static str,
    },
    /// Copy these files (those that exist).
    Files(&'static [&'static str]),
    /// A file that holds nothing but the token.
    FileAsVar {
        path: &'static str,
        var: &'static str,
    },
    /// `hosts:` of glab's config: the first host with a token.
    GlabHosts,
    /// The `_authToken` of `~/.npmrc`, handed out as `NPM_TOKEN` and an `.npmrc` that uses it.
    NpmToken,
    /// A file the user names: an SSH key under `~/.ssh` ([`SSH_KEY`]), or for *custom* any file
    /// under the home directory.
    NamedFile,
    /// An agent's login files and the login variables the node itself has.
    Agent(HarnessKind),
}

#[derive(Clone, Copy, Debug)]
pub struct Preset {
    pub id: &'static str,
    pub label: &'static str,
    /// A good name for the first credential of this kind.
    pub name: &'static str,
    /// The agents whose login this is. Empty: a tool's login.
    pub agents: &'static [HarnessKind],
    /// Variables it is usually handed out as (suggestions when typing).
    pub vars: &'static [&'static str],
    pub read: Read,
    /// Shell command that tells whether the login works.
    pub check: Option<&'static str>,
    /// What to know before using your own login.
    pub careful: Option<&'static str>,
    /// Where to take it back at the provider.
    pub revoke_url: Option<&'static str>,
}

/// Where an SSH key for Git goes. `core.sshCommand` in sandboxes looks there.
pub const SSH_KEY: &str = ".ssh/turnout_git_key";

const CLAUDE: &[HarnessKind] = &[HarnessKind::ClaudeCode];
const CODEX: &[HarnessKind] = &[HarnessKind::Codex];
const ANTIGRAVITY: &[HarnessKind] = &[HarnessKind::Antigravity];
const OPENCODE: &[HarnessKind] = &[HarnessKind::Opencode];
const KIMI: &[HarnessKind] = &[HarnessKind::Kimi];
const COPILOT: &[HarnessKind] = &[HarnessKind::Copilot];
const GROK: &[HarnessKind] = &[HarnessKind::Grok];
const QWEN: &[HarnessKind] = &[HarnessKind::Qwen];

const fn tool(id: &'static str, label: &'static str, name: &'static str, read: Read) -> Preset {
    Preset {
        id,
        label,
        name,
        agents: &[],
        vars: &[],
        read,
        check: None,
        careful: None,
        revoke_url: None,
    }
}

const fn agent(
    id: &'static str,
    label: &'static str,
    name: &'static str,
    agents: &'static [HarnessKind],
) -> Preset {
    Preset {
        id,
        label,
        name,
        agents,
        vars: &[],
        read: Read::Agent(agents[0]),
        check: None,
        careful: None,
        revoke_url: None,
    }
}

const OWN_LOGIN: &str = "Your login can do everything you can. A token limited to the repositories \
                         it is for is safer.";

/// The preset whose login `var` is (an agent's API key or token, a tool's token): such values
/// belong in Settings → Credentials, not in an agent's variables.
pub fn login_variable(var: &str) -> Option<&'static Preset> {
    let secret = |v: &str| ["TOKEN", "KEY", "SECRET"].iter().any(|w| v.contains(w));
    PRESETS.iter().find(|p| {
        p.vars.iter().any(|v| *v == var && secret(v))
            || p.agents.iter().any(|h| {
                crate::agent_setup::login_vars(*h)
                    .iter()
                    .any(|v| *v == var && secret(v))
            })
    })
}

pub const PRESETS: &[Preset] = &[
    Preset {
        vars: &["GH_TOKEN", "GH_HOST"],
        check: Some("gh auth status"),
        careful: Some(OWN_LOGIN),
        revoke_url: Some("https://github.com/settings/tokens"),
        ..tool(
            "gh",
            "GitHub (gh)",
            "GitHub · my gh login",
            Read::Command {
                argv: &["gh", "auth", "token"],
                var: "GH_TOKEN",
            },
        )
    },
    Preset {
        vars: &["GITLAB_TOKEN", "GITLAB_HOST"],
        check: Some("glab auth status"),
        careful: Some(OWN_LOGIN),
        revoke_url: Some("https://gitlab.com/-/user_settings/personal_access_tokens"),
        ..tool(
            "glab",
            "GitLab (glab)",
            "GitLab · my glab login",
            Read::GlabHosts,
        )
    },
    Preset {
        check: Some("tea login list"),
        careful: Some(OWN_LOGIN),
        ..tool(
            "tea",
            "Gitea, Forgejo (tea)",
            "Gitea · my tea login",
            Read::Files(&[".config/tea/config.yml"]),
        )
    },
    Preset {
        vars: &["CLOUDFLARE_API_TOKEN", "CLOUDFLARE_ACCOUNT_ID"],
        check: Some("wrangler whoami"),
        careful: Some(
            "Your login renews itself, and two copies may log each other out. An API token \
             (CLOUDFLARE_API_TOKEN, CLOUDFLARE_ACCOUNT_ID) limited to one account is better.",
        ),
        revoke_url: Some("https://dash.cloudflare.com/profile/api-tokens"),
        ..tool(
            "wrangler",
            "Cloudflare (wrangler)",
            "Cloudflare · my wrangler login",
            Read::Files(&[".config/.wrangler/config/default.toml"]),
        )
    },
    Preset {
        check: Some("gcloud auth application-default print-access-token > /dev/null && echo ok"),
        careful: Some(
            "Made by `gcloud auth application-default login`. It reaches your whole Google \
             account. For Colab run `colab --auth=adc`.",
        ),
        revoke_url: Some("https://myaccount.google.com/connections"),
        ..tool(
            "gcloud",
            "Google Cloud, Colab",
            "Google · my application default login",
            Read::Files(&[".config/gcloud/application_default_credentials.json"]),
        )
    },
    Preset {
        vars: &["HF_TOKEN"],
        check: Some("hf auth whoami"),
        revoke_url: Some("https://huggingface.co/settings/tokens"),
        ..tool(
            "hf",
            "Hugging Face (hf)",
            "Hugging Face · my token",
            Read::FileAsVar {
                path: ".cache/huggingface/token",
                var: "HF_TOKEN",
            },
        )
    },
    Preset {
        vars: &["NPM_TOKEN"],
        check: Some("npm whoami"),
        careful: Some("Use a read-only token unless agents should publish."),
        revoke_url: Some("https://www.npmjs.com/settings/~/tokens"),
        ..tool("npm", "npm", "npm · my token", Read::NpmToken)
    },
    Preset {
        careful: Some(
            "Often the file only points at the keyring; then there is nothing to copy. A token \
             made for this is better.",
        ),
        ..tool(
            "docker",
            "Docker",
            "Docker · my login",
            Read::Files(&[".docker/config.json"]),
        )
    },
    Preset {
        vars: &["AWS_PROFILE"],
        check: Some("aws sts get-caller-identity"),
        careful: Some("SSO sessions expire within hours."),
        ..tool(
            "aws",
            "AWS",
            "AWS · my profiles",
            Read::Files(&[".aws/credentials", ".aws/config"]),
        )
    },
    Preset {
        check: Some("ssh -T -o BatchMode=yes git@github.com; test $? -eq 1"),
        careful: Some("Use a deploy key of one repository, not your own key."),
        ..tool("ssh", "SSH key for Git", "Deploy key", Read::NamedFile)
    },
    agent("claude_code", "Claude Code", "Claude · login", CLAUDE),
    agent("codex", "Codex", "Codex · login", CODEX),
    agent(
        "antigravity",
        "Antigravity",
        "Antigravity · login",
        ANTIGRAVITY,
    ),
    agent("opencode", "OpenCode", "OpenCode · login", OPENCODE),
    agent("kimi", "Kimi Code", "Kimi Code · login", KIMI),
    agent("copilot", "GitHub Copilot", "Copilot · login", COPILOT),
    agent("grok", "Grok Build", "Grok · login", GROK),
    agent("qwen", "Qwen Code", "Qwen Code · login", QWEN),
    tool("custom", "Custom", "", Read::NamedFile),
];

pub fn preset(id: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.id == id)
}

/// The preset of `harness`'s own login.
pub fn agent_preset(harness: HarnessKind) -> &'static Preset {
    PRESETS
        .iter()
        .find(|p| p.agents.contains(&harness))
        .expect("every agent has a login preset")
}

/// The agents a credential of `tool` logs in, if it is an agent login.
pub fn agents_of(tool: &str) -> &'static [HarnessKind] {
    preset(tool).map_or(&[], |p| p.agents)
}

// ---------------------------------------------------------------------------
// Where files go
// ---------------------------------------------------------------------------

/// A variable that tells a tool where its login is. A `path` ending in `/` is a folder.
#[derive(Clone, Copy, Debug)]
pub struct PathVar {
    pub path: &'static str,
    pub var: &'static str,
    /// Set in sandboxes from the start, so a file that arrives later is found at once. Not for
    /// variables that make a tool fail when the file is missing.
    pub always: bool,
}

const fn path_var(path: &'static str, var: &'static str, always: bool) -> PathVar {
    PathVar { path, var, always }
}

/// Tool-specific config path variables. Sandboxes set the `always: true` ones from the start
/// without overriding `XDG_CONFIG_HOME`, so real `$HOME/.config` dotfiles remain visible.
pub const PATH_VARS: &[PathVar] = &[
    path_var(".config/gh/", "GH_CONFIG_DIR", true),
    path_var(".config/glab-cli/", "GLAB_CONFIG_DIR", true),
    path_var(".config/gcloud/", "CLOUDSDK_CONFIG", true),
    path_var(
        ".config/gcloud/application_default_credentials.json",
        "GOOGLE_APPLICATION_CREDENTIALS",
        false,
    ),
    path_var(".config/.wrangler/", "WRANGLER_HOME", false),
    path_var(".docker/", "DOCKER_CONFIG", true),
    path_var(".aws/credentials", "AWS_SHARED_CREDENTIALS_FILE", true),
    path_var(".aws/config", "AWS_CONFIG_FILE", true),
    path_var(".npmrc", "NPM_CONFIG_USERCONFIG", true),
    path_var(".cache/huggingface/token", "HF_TOKEN_PATH", true),
];

impl PathVar {
    pub fn covers(&self, file: &str) -> bool {
        match self.path.strip_suffix('/') {
            Some(_) => file.starts_with(self.path),
            None => file == self.path,
        }
    }

    /// Its value for a home directory at `home` (no trailing `/`).
    pub fn value(&self, home: &str) -> String {
        format!("{home}/{}", self.path.trim_end_matches('/'))
    }
}

/// A file path relative to the home directory, without `..` or a leading `/`.
pub fn valid_file(path: &str) -> bool {
    !path.is_empty()
        && !path.ends_with('/')
        && std::path::Path::new(path)
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
}

pub fn valid_var(name: &str) -> bool {
    name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && name.bytes().next().is_some_and(|b| !b.is_ascii_digit())
}

// ---------------------------------------------------------------------------
// Git
// ---------------------------------------------------------------------------

/// What Git can push with: an `https` login for one host.
#[derive(Clone, PartialEq, Eq)]
pub struct GitLogin {
    pub host: String,
    pub user: String,
    pub token: String,
}

impl std::fmt::Debug for GitLogin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "GitLogin({}@{}, redacted)", self.user, self.host)
    }
}

fn bare_host(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.split('/').next().unwrap_or(rest).to_owned()
}

/// The `https` logins for Git in a credential: GitHub and GitLab tokens by their usual variable
/// names, glab's and tea's config files.
pub fn git_logins(c: &Delivered) -> Vec<GitLogin> {
    let var = |k: &str| c.env.get(k).filter(|v| !v.trim().is_empty());
    let mut out = Vec::new();
    if let Some(token) = var("GH_TOKEN").or(var("GITHUB_TOKEN")) {
        out.push(GitLogin {
            host: var("GH_HOST").map_or("github.com".into(), |h| bare_host(h)),
            user: "x-access-token".into(),
            token: token.trim().to_owned(),
        });
    }
    if let Some(token) = var("GITLAB_TOKEN") {
        out.push(GitLogin {
            host: var("GITLAB_HOST").map_or("gitlab.com".into(), |h| bare_host(h)),
            user: "oauth2".into(),
            token: token.trim().to_owned(),
        });
    }
    if let Some(text) = c.files.get(".config/glab-cli/config.yml") {
        for (host, token) in glab_hosts(text) {
            out.push(GitLogin {
                host,
                user: "oauth2".into(),
                token,
            });
        }
    }
    if let Some(text) = c.files.get(".config/tea/config.yml") {
        for item in yaml_list(text, "logins") {
            let (Some(url), Some(token)) = (item.get("url"), item.get("token")) else {
                continue;
            };
            out.push(GitLogin {
                host: bare_host(url),
                user: item.get("user").cloned().unwrap_or_else(|| "token".into()),
                token: token.clone(),
            });
        }
    }
    out
}

/// `key: value` of a YAML line, unquoted.
fn yaml_pair(line: &str) -> Option<(usize, &str, &str)> {
    let trimmed = line.trim_start();
    let indent = line.len() - trimmed.len();
    let trimmed = trimmed.trim_start_matches("- ");
    let (k, v) = trimmed.split_once(':')?;
    let v = v.trim().trim_matches(['"', '\'']);
    Some((indent, k.trim(), v))
}

/// glab's `hosts:` map: host and token, in order.
pub fn glab_hosts(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let (mut in_hosts, mut host) = (None, None::<(usize, String)>);
    for line in text
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
    {
        let Some((indent, k, v)) = yaml_pair(line) else {
            continue;
        };
        match in_hosts {
            None if k == "hosts" && v.is_empty() => in_hosts = Some(indent),
            Some(h) if indent <= h => {
                in_hosts = None;
                host = None;
            }
            Some(_) => match &host {
                Some((hi, name)) if indent > *hi => {
                    if k == "token" && !v.is_empty() {
                        out.push((name.clone(), v.to_owned()));
                    }
                }
                _ => host = Some((indent, k.to_owned())),
            },
            None => {}
        }
    }
    out
}

/// Items of a YAML list of maps under `key` (tea's `logins:`).
fn yaml_list(text: &str, key: &str) -> Vec<BTreeMap<String, String>> {
    let mut out: Vec<BTreeMap<String, String>> = Vec::new();
    let mut inside = None;
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let Some((indent, k, v)) = yaml_pair(line) else {
            continue;
        };
        match inside {
            None if k == key => inside = Some(indent),
            Some(i) if indent <= i && !line.trim_start().starts_with("- ") => inside = None,
            Some(_) => {
                if line.trim_start().starts_with("- ") || out.is_empty() {
                    out.push(BTreeMap::new());
                }
                if let Some(last) = out.last_mut() {
                    last.insert(k.to_owned(), v.to_owned());
                }
            }
            None => {}
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Values on their way to a chat
// ---------------------------------------------------------------------------

/// A credential with its values, Hub -> node only. `Debug` hides the values.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Delivered {
    pub id: CredentialId,
    pub name: String,
    pub tool: String,
    pub env: BTreeMap<String, String>,
    /// Relative to the home directory.
    pub files: BTreeMap<String, String>,
}

impl std::fmt::Debug for Delivered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Delivered({} {:?}, vars {:?}, files {:?}, values redacted)",
            self.id,
            self.name,
            self.env.keys().collect::<Vec<_>>(),
            self.files.keys().collect::<Vec<_>>()
        )
    }
}

impl Delivered {
    /// Values that must never show up in a chat: variables, and in files whatever looks like a
    /// key or token.
    pub fn secrets(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .env
            .values()
            .map(|v| v.trim().to_owned())
            .filter(|v| v.len() >= 6)
            .collect();
        for text in self.files.values() {
            let one_line = text.trim();
            if !one_line.contains(char::is_whitespace) && one_line.len() >= 12 {
                out.push(one_line.to_owned());
            }
            out.extend(
                text.split(|c: char| !(c.is_ascii_alphanumeric() || "_-.+/=".contains(c)))
                    .map(|w| w.trim_end_matches('='))
                    .filter(|w| w.len() >= 16 && agent_setup::looks_secret(w))
                    .map(str::to_owned),
            );
        }
        for l in git_logins(self) {
            out.push(l.token);
        }
        out.sort();
        out.dedup();
        out
    }
}

/// `text` with every one of `secrets` replaced by [`agent_setup::MASK`]. Longest first, so a value
/// that contains another is hidden whole.
pub fn mask_known(text: &str, secrets: &[String]) -> Option<String> {
    let mut hits: Vec<&String> = secrets
        .iter()
        .filter(|s| text.contains(s.as_str()))
        .collect();
    if hits.is_empty() {
        return None;
    }
    hits.sort_by_key(|s| std::cmp::Reverse(s.len()));
    let mut out = text.to_owned();
    for s in hits {
        out = out.replace(s.as_str(), agent_setup::MASK);
    }
    Some(out)
}

/// Everything a node needs to start an agent for a chat. Hub -> node only.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ChatSetup {
    /// The agent's own setup (Settings → Agents, merged with the shared all-agents layer),
    /// without its login.
    pub profile: Option<HarnessProfileSecret>,
    /// The agent's login: merged into the profile.
    pub logins: Vec<Delivered>,
    /// *auto* credentials allowed here, and those given to this chat before.
    pub credentials: Vec<Delivered>,
    /// User's Git `user.name` for sandboxed chats (never sent or applied on normal computers).
    #[serde(default)]
    pub git_name: Option<String>,
    /// User's Git `user.email` for sandboxed chats (never sent or applied on normal computers).
    #[serde(default)]
    pub git_email: Option<String>,
}

/// One credential as an agent sees it in `credentials()`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offer {
    pub name: String,
    pub tool: String,
    pub state: OfferState,
    /// Names of its variables and files: what it is, never its values.
    pub env: Vec<String>,
    pub files: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OfferState {
    /// Given to this chat.
    Given,
    /// Handed out when asked for.
    Auto,
    /// The user is asked.
    Ask,
    /// Asked for, not answered yet.
    Asked,
    /// Not for this place or project.
    NotHere(String),
}

/// Answer to [`crate::rpc::DaemonRequest::RequestCredential`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum RequestOutcome {
    Given(Delivered),
    /// A card is in the chat; the answer comes as [`crate::rpc::HubRequest::Credentials`].
    Asked(GrantId),
}

/// What *Use my login* found on a node. With `masked`, values are shown as the user may see them.
#[derive(Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct LoginRead {
    pub env: BTreeMap<String, String>,
    pub files: BTreeMap<String, String>,
    /// Why there is nothing, or what is missing.
    pub note: Option<String>,
}

impl std::fmt::Debug for LoginRead {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "LoginRead(vars {:?}, files {:?}, note {:?}, values redacted)",
            self.env.keys().collect::<Vec<_>>(),
            self.files.keys().collect::<Vec<_>>(),
            self.note
        )
    }
}

// ---------------------------------------------------------------------------
// API (Settings → Credentials)
// ---------------------------------------------------------------------------

/// `GET /credentials/presets`: one of [`PRESETS`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct CredentialPreset {
    pub id: String,
    pub label: String,
    pub name: String,
    /// An agent login: given to every chat of these agents, never asked for.
    pub agents: Vec<HarnessKind>,
    pub vars: Vec<String>,
    /// What *Use my login* reads, in words (`gh auth token`, `~/.aws/credentials`). `None`: it can't.
    pub reads: Option<String>,
    /// It reads a file the user names.
    pub named_file: bool,
    pub check: Option<String>,
    pub careful: Option<String>,
    pub revoke_url: Option<String>,
}

impl From<&Preset> for CredentialPreset {
    fn from(p: &Preset) -> Self {
        let reads = match p.read {
            Read::Typed | Read::NamedFile => None,
            Read::Command { argv, .. } => Some(argv.join(" ")),
            Read::Files(f) => Some(
                f.iter()
                    .map(|f| format!("~/{f}"))
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
            Read::FileAsVar { path, .. } => Some(format!("~/{path}")),
            Read::GlabHosts => Some("~/.config/glab-cli/config.yml".into()),
            Read::NpmToken => Some("~/.npmrc".into()),
            Read::Agent(h) => {
                let mut what: Vec<String> = agent_setup::login_files(h)
                    .iter()
                    .map(|f| format!("~/{f}"))
                    .collect();
                what.extend(agent_setup::login_vars(h).iter().map(|v| (*v).to_owned()));
                Some(what.join(", "))
            }
        };
        let mut vars: Vec<String> = p.vars.iter().map(|v| (*v).to_owned()).collect();
        if let Some(h) = p.agents.first() {
            vars.extend(agent_setup::login_vars(*h).iter().map(|v| (*v).to_owned()));
        }
        Self {
            id: p.id.into(),
            label: p.label.into(),
            name: p.name.into(),
            agents: p.agents.to_vec(),
            vars,
            reads,
            named_file: p.read == Read::NamedFile,
            check: p.check.map(Into::into),
            careful: p.careful.map(Into::into),
            revoke_url: p.revoke_url.map(Into::into),
        }
    }
}

/// `GET /credentials`: one credential, names only.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct Credential {
    pub id: CredentialId,
    pub name: String,
    /// [`CredentialPreset::id`].
    pub tool: String,
    pub policy: CredentialPolicy,
    pub computers: bool,
    pub sandboxes: bool,
    /// `None`: every project.
    pub projects: Option<Vec<ProjectId>>,
    pub check: Option<String>,
    pub env: Vec<String>,
    pub files: Vec<String>,
    /// *Use my login*: from which node, when.
    pub read_from: Option<String>,
    #[specta(type = Option<specta_typescript::Number>)]
    pub read_at: Option<i64>,
    #[specta(type = specta_typescript::Number)]
    pub updated_at: i64,
    /// Which chats asked for it or have it, newest first.
    pub uses: Vec<CredentialUse>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct CredentialUse {
    pub request_id: GrantId,
    pub block_id: BlockId,
    pub project_id: ProjectId,
    pub chat: String,
    pub node: Option<String>,
    pub state: GrantState,
    pub reason: Option<String>,
    #[specta(type = specta_typescript::Number)]
    pub at: i64,
}

/// `POST /credentials`, `PUT /credentials/{id}`. Variables and files: a value sets one, `null`
/// removes it, a missing name keeps it. With `from_node` they are read from there first
/// (*Use my login*), and replace all others.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct SaveCredentialRequest {
    pub name: String,
    pub tool: String,
    pub policy: CredentialPolicy,
    pub computers: bool,
    pub sandboxes: bool,
    pub projects: Option<Vec<ProjectId>>,
    pub check: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, Option<String>>,
    #[serde(default)]
    pub files: BTreeMap<String, Option<String>>,
    #[serde(default)]
    pub from_node: Option<NodeId>,
    /// With `from_node` and a preset that reads a file the user names.
    #[serde(default)]
    pub path: Option<String>,
}

/// `GET /credentials/presets/{tool}/login?node_id=&path=`: what *Use my login* would copy, masked.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct LoginPreview {
    pub node_name: String,
    pub env: BTreeMap<String, String>,
    pub files: BTreeMap<String, String>,
    pub note: Option<String>,
}

/// `POST /credentials/{id}/check`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct CheckCredentialRequest {
    /// Default: a computer that is online.
    pub node_id: Option<NodeId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct CredentialCheck {
    pub node_name: String,
    pub ok: bool,
    /// Masked.
    pub output: String,
}

/// `POST /blocks/{block_id}/credential-requests/{request_id}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct AnswerCredentialRequest {
    pub allow: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn delivered(env: &[(&str, &str)], files: &[(&str, &str)]) -> Delivered {
        let own = |l: &[(&str, &str)]| {
            l.iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect()
        };
        Delivered {
            id: CredentialId::new(),
            name: "x".into(),
            tool: "custom".into(),
            env: own(env),
            files: own(files),
        }
    }

    #[test]
    fn every_agent_has_a_login_preset() {
        for h in HarnessKind::ALL {
            assert!(agent_preset(*h).agents.contains(h));
        }
        let ids: std::collections::HashSet<_> = PRESETS.iter().map(|p| p.id).collect();
        assert_eq!(ids.len(), PRESETS.len());
    }

    #[test]
    fn git_logins_from_variables_and_files() {
        let c = delivered(
            &[
                ("GH_TOKEN", "ghp_1"),
                ("GITLAB_TOKEN", "glpat-2"),
                ("GITLAB_HOST", "https://git.example.com/"),
            ],
            &[
                (
                    ".config/glab-cli/config.yml",
                    "git_protocol: ssh\nhosts:\n  gitlab.com:\n    token: glpat-3\n    api_host: gitlab.com\n  self.example:\n    token: \"glpat-4\"\nno_prompt: true\n",
                ),
                (
                    ".config/tea/config.yml",
                    "logins:\n- name: home\n  url: https://codeberg.org\n  token: tea5\n  user: me\n- name: work\n  url: https://git.work:3000\n  token: tea6\npreferences: {}\n",
                ),
            ],
        );
        let got: Vec<(String, String, String)> = git_logins(&c)
            .into_iter()
            .map(|l| (l.host, l.user, l.token))
            .collect();
        let want = [
            ("github.com", "x-access-token", "ghp_1"),
            ("git.example.com", "oauth2", "glpat-2"),
            ("gitlab.com", "oauth2", "glpat-3"),
            ("self.example", "oauth2", "glpat-4"),
            ("codeberg.org", "me", "tea5"),
            ("git.work:3000", "token", "tea6"),
        ]
        .map(|(a, b, c)| (a.to_owned(), b.to_owned(), c.to_owned()));
        assert_eq!(got, want);
    }

    #[test]
    fn secrets_and_masking() {
        let c = delivered(
            &[("API_TOKEN", "abc-secret-123"), ("REGION", "eu")],
            &[
                (".cache/huggingface/token", "hf_abcdefghijklmnop\n"),
                (
                    "a.json",
                    "{\"client_id\": \"public\", \"refresh_token\": \"1//0abcdefghijklmnopqrstu\"}",
                ),
            ],
        );
        let s = c.secrets();
        assert!(s.contains(&"abc-secret-123".to_owned()));
        assert!(
            !s.contains(&"eu".to_owned()),
            "short values would mask half the chat"
        );
        assert!(s.contains(&"hf_abcdefghijklmnop".to_owned()));
        assert!(s.contains(&"1//0abcdefghijklmnopqrstu".to_owned()));
        assert!(!s.iter().any(|v| v == "public"));
        let out = mask_known("token abc-secret-123 and hf_abcdefghijklmnop.", &s).unwrap();
        assert_eq!(out, "token ••• and •••.");
        assert_eq!(mask_known("nothing here", &s), None);
    }

    #[test]
    fn path_vars_cover_files() {
        let dir = PATH_VARS.iter().find(|p| p.var == "DOCKER_CONFIG").unwrap();
        assert!(dir.covers(".docker/config.json") && !dir.covers(".dockerx"));
        assert_eq!(dir.value("/h"), "/h/.docker");
        assert!(valid_file(".config/gh/hosts.yml") && !valid_file("../x") && !valid_file("/etc/x"));
        assert!(valid_var("GH_TOKEN") && !valid_var("1A") && !valid_var("A-B"));
    }
}

#[cfg(test)]
mod login_variable_tests {
    use super::*;

    #[test]
    fn logins_are_recognised() {
        assert_eq!(
            login_variable("ANTHROPIC_API_KEY").unwrap().id,
            "claude_code"
        );
        assert_eq!(login_variable("OPENAI_API_KEY").unwrap().id, "codex");
        assert_eq!(login_variable("GEMINI_API_KEY").unwrap().id, "antigravity");
        assert_eq!(login_variable("GH_TOKEN").unwrap().id, "gh");
        assert!(login_variable("GH_HOST").is_none());
        assert!(login_variable("CLAUDE_CODE_USE_BEDROCK").is_none());
        assert!(login_variable("MY_SETTING").is_none());
    }
}
