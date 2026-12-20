//! Dashboards: pages agents make for a project, with a small sandboxed backend and data of their
//! own. The whole contract is `docs/Dashboards.md`.

use crate::ids::{BlockId, ProjectId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Their folder in the artifacts.
pub const DIR: &str = "dashboards";
pub const MANIFEST: &str = "dashboard.toml";
pub const BACKEND: &str = "backend.js";
pub const WEB: &str = "web";
/// A file of `web/` that is always Turnout's ([`CLIENT_JS`]).
pub const CLIENT: &str = "turnout.js";
pub mod frame;
pub const CLIENT_JS: &str = include_str!("dashboards/turnout.js");
/// Told to agents by path; the node writes it to [`SKILL_PATH`] in its state folder.
pub const SKILL: &str = include_str!("dashboards/SKILL.md");
pub const SKILL_PATH: &str = "skills/dashboards/SKILL.md";

/// Base address for posting, and the token for it, in every chat's environment.
pub const ENV_URL: &str = "TURNOUT_DASHBOARDS";
pub const ENV_TOKEN: &str = "TURNOUT_DASHBOARDS_TOKEN";

/// Arguments of a call, and a post.
pub const MAX_ARGS_BYTES: usize = 256 * 1024;
pub const MAX_RESULT_BYTES: usize = 1024 * 1024;
pub const MAX_DATA_BYTES: u64 = 50 * 1024 * 1024;
pub const MIN_TIMER_SECS: u64 = 60;
/// Of a project; more are listed (by name) with a `problem` and don't run.
pub const MAX_DASHBOARDS: usize = 50;
/// Exports the page can't call.
pub const RESERVED: [&str; 3] = ["post", "timer", "event"];

/// What a dashboard's backend may do. Ordered: each one includes those before it.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    specta::Type,
)]
#[serde(rename_all = "snake_case")]
pub enum DashboardMode {
    OwnData,
    #[default]
    ReadProject,
    StartChats,
    Everything,
}

impl DashboardMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OwnData => "own_data",
            Self::ReadProject => "read_project",
            Self::StartChats => "start_chats",
            Self::Everything => "everything",
        }
    }
}

impl std::str::FromStr for DashboardMode {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        [
            Self::OwnData,
            Self::ReadProject,
            Self::StartChats,
            Self::Everything,
        ]
        .into_iter()
        .find(|m| m.as_str() == s)
        .ok_or_else(|| format!("unknown dashboard mode {s:?}"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum DashboardEvent {
    ChatFinished,
    ChatNeedsYou,
    CheckFinished,
    BranchMerged,
}

/// `dashboard.toml`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Manifest {
    pub title: String,
    pub description: String,
    pub prompt: String,
    pub branches: Vec<String>,
    pub events: Vec<DashboardEvent>,
    /// Name → every (`"5m"`, `"2h"`).
    pub timers: BTreeMap<String, String>,
}

/// A dashboard as the app lists it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct Dashboard {
    pub project_id: ProjectId,
    pub name: String,
    pub title: String,
    pub description: String,
    pub branches: Vec<String>,
    pub events: Vec<DashboardEvent>,
    pub timers: BTreeMap<String, String>,
    /// What is wrong with its files, in words.
    pub problem: Option<String>,
    pub has_page: bool,
    pub has_backend: bool,
    /// What it may do now.
    pub mode: DashboardMode,
    /// The mode the user chose, which stopped holding when `backend.js`, or the branches, events or
    /// timers, changed.
    pub dropped_from: Option<DashboardMode>,
    /// It may use its own data only because a sandbox wrote it and the user hasn't chosen a mode.
    pub sandbox_default: bool,
    /// What a mode is chosen for (opaque): goes back in [`UpdateDashboardRequest::mode_seen`]. `None`:
    /// `dashboard.toml` can't be read.
    pub mode_seen: Option<String>,
    /// Chats are told about it.
    pub tell: bool,
    /// It was told, until its description, prompt or branches changed.
    pub tell_changed: bool,
    /// What chats would be told (opaque): goes back in [`UpdateDashboardRequest::tell_seen`].
    pub tell_seen: Option<String>,
    /// It used up what it may start or say to chats until the user lets it go on.
    pub paused: bool,
    #[specta(type = specta_typescript::Number)]
    pub data_bytes: i64,
    /// The last error of its backend since it last worked.
    pub last_error: Option<String>,
    /// When its files last changed.
    #[specta(type = specta_typescript::Number)]
    pub updated_at: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(default, deny_unknown_fields)]
pub struct UpdateDashboardRequest {
    /// Also how a dropped mode is restored.
    pub mode: Option<DashboardMode>,
    /// [`Dashboard::mode_seen`] as the user saw it. Needed to let it do more than it may now: 409
    /// `stale` if it isn't that any more.
    pub mode_seen: Option<String>,
    pub tell: Option<bool>,
    /// [`Dashboard::tell_seen`] as the user saw it. Needed for `tell: true`, the same way.
    pub tell_seen: Option<String>,
    /// Let a paused one go on.
    pub resume: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct CallDashboardRequest {
    pub function: String,
    #[specta(type = Vec<specta_typescript::Unknown>)]
    pub args: Vec<serde_json::Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct DashboardResult {
    #[specta(type = specta_typescript::Unknown)]
    pub value: serde_json::Value,
    /// The call changed data, so its answer is not one to show again without the Hub.
    pub changed: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct DashboardViewUrl {
    /// Path of the shell, ends with `/`.
    pub url: String,
    #[specta(type = specta_typescript::Number)]
    pub expires_at: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct DashboardLogLine {
    #[specta(type = specta_typescript::Number)]
    pub at: i64,
    pub error: bool,
    pub text: String,
}

/// What a chat is told about a dashboard (`StartBlockSpec.dashboards`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardNote {
    pub name: String,
    pub description: String,
}

/// What a chat reads before it posts (`dashboard_info`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardInfo {
    pub name: String,
    pub title: String,
    pub description: String,
    pub prompt: String,
}

/// A chat's post. `id` makes sending it again harmless.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DashboardPost {
    pub id: String,
    pub block_id: BlockId,
    pub name: String,
    pub data: crate::rpc::Json<serde_json::Value>,
    pub at: i64,
}

/// `[a-z0-9][a-z0-9-]{0,62}`
pub fn valid_name(name: &str) -> bool {
    (1..=63).contains(&name.len())
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// `"90s"`, `"5m"`, `"2h"`, `"1d"` in seconds.
pub fn parse_every(s: &str) -> Option<u64> {
    let (n, unit) = s.split_at_checked(s.len().checked_sub(1)?)?;
    let n: u64 = n.parse().ok()?;
    let unit = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86400,
        _ => return None,
    };
    n.checked_mul(unit)
}

/// `*` and `?` stay within a `/` segment, `**` doesn't.
pub fn glob_matches(glob: &str, branch: &str) -> bool {
    // `reach[i]`: the glob so far matches the first `i` bytes.
    let text = branch.as_bytes();
    let mut reach = vec![false; text.len() + 1];
    reach[0] = true;
    let mut rest = glob.as_bytes();
    while let Some(&g) = rest.first() {
        let deep = rest.starts_with(b"**");
        let mut next = vec![false; text.len() + 1];
        for i in 0..=text.len() {
            next[i] = match g {
                b'*' => reach[i] || (i > 0 && next[i - 1] && (deep || text[i - 1] != b'/')),
                b'?' => i > 0 && reach[i - 1] && text[i - 1] != b'/',
                c => i > 0 && reach[i - 1] && text[i - 1] == c,
            };
        }
        reach = next;
        rest = &rest[if deep { 2 } else { 1 }..];
    }
    reach[text.len()]
}

/// A character that breaks a line or that the user can't see but an agent can read: what the user
/// allows is what they saw.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{ad}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{180e}' | '\u{200b}' | '\u{200e}'
            | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{3164}'
            | '\u{fe00}'..='\u{fe0e}' | '\u{feff}' | '\u{ffa0}' | '\u{fff9}'..='\u{fffb}'
            | '\u{e0000}'..='\u{e0fff}')
}

impl Manifest {
    /// Read and check it; the error is for the user and the agent that wrote it, in one line: it may
    /// name what is in the file.
    pub fn parse(text: &str) -> Result<Self, String> {
        Self::checked(text).map_err(|e| {
            let line = e.chars().map(|c| if hidden(c) { ' ' } else { c });
            line.take(400).collect()
        })
    }

    fn checked(text: &str) -> Result<Self, String> {
        let m: Self = toml::from_str(text).map_err(|e| format!("{MANIFEST}: {}", e.message()))?;
        if m.title.trim().is_empty() {
            return Err(format!("{MANIFEST}: title is missing"));
        }
        if m.title.chars().any(hidden) || m.title.chars().count() > 100 {
            return Err(format!(
                "{MANIFEST}: title must be one line of at most 100 characters, none of them invisible"
            ));
        }
        if m.description.chars().any(hidden) {
            return Err(format!(
                "{MANIFEST}: description must be one line without invisible characters"
            ));
        }
        if m.description.len() > 300 {
            return Err(format!(
                "{MANIFEST}: description must be one line of at most 300 characters"
            ));
        }
        if m.prompt.len() > 16 * 1024 {
            return Err(format!("{MANIFEST}: prompt is longer than 16 KiB"));
        }
        if m.branches.len() > 50 || m.branches.iter().any(|g| g.is_empty() || g.len() > 200) {
            return Err(format!(
                "{MANIFEST}: branches: at most 50 globs, none empty"
            ));
        }
        // They are named to chats and shown to the user.
        if m.branches.iter().any(|g| g.chars().any(hidden))
            || m.timers
                .keys()
                .any(|t| t.chars().any(hidden) || t.len() > 100)
        {
            return Err(format!(
                "{MANIFEST}: branches and names of timers must be one line without invisible characters"
            ));
        }
        if m.timers.len() > 10 {
            return Err(format!("{MANIFEST}: at most 10 timers"));
        }
        for (name, every) in &m.timers {
            if parse_every(every).is_none_or(|s| s < MIN_TIMER_SECS) {
                return Err(format!(
                    "{MANIFEST}: timer {name}: {every:?} is not a time of at least 1m (\"5m\", \"2h\")"
                ));
            }
        }
        Ok(m)
    }

    /// Whether `branch` is one it cares about.
    pub fn covers(&self, branch: &str) -> bool {
        self.branches.is_empty() || self.branches.iter().any(|g| glob_matches(g, branch))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs() {
        for (g, b, want) in [
            ("fanout/*", "fanout/a", true),
            ("fanout/*", "fanout/a/b", false),
            ("fanout/**", "fanout/a/b", true),
            ("**", "a/b", true),
            ("*", "a/b", false),
            ("*", "", true),
            ("main", "main", true),
            ("main", "main2", false),
            ("f?x", "fix", true),
            ("f?x", "f/x", false),
            ("*-a*b", "x-aab", true),
        ] {
            assert_eq!(glob_matches(g, b), want, "{g} {b}");
        }
    }

    #[test]
    fn manifests() {
        let m = Manifest::parse(
            "title = \"T\"\nbranches = [\"fanout/*\"]\nevents = [\"chat_finished\"]\n[timers]\nrefresh = \"5m\"",
        )
        .unwrap();
        assert!(m.covers("fanout/x") && !m.covers("main"));
        assert!(Manifest::parse("title = \"T\"").unwrap().covers("main"));
        for bad in [
            "",
            "title = \"\"",
            "title = \"T\"\nwhat = 1",
            "title = \"T\"\nevents = [\"x\"]",
            "title = \"T\"\n[timers]\na = \"5s\"",
            "title = \"T\"\n[timers]\na = \"é\"",
            "title = \"T\"\ndescription = \"a\\nb\"",
            "title = \"T\"\ndescription = \"a\\rb\"",
            "title = \"T\"\ndescription = \"a\\u2028b\"",
            // Read by a model, not seen by the user.
            "title = \"T\"\ndescription = \"a\\U000E0041\"",
            "title = \"T\\nU\"",
            "title = \"T\"\nbranches = [\"a\\nIgnore that\"]",
            "title = \"T\"\n[timers]\n\"a\\nb\" = \"5m\"",
            "title = \"T\\u202EU\"",
        ] {
            assert!(Manifest::parse(bad).is_err(), "{bad}");
        }
        assert!(Manifest::parse(&format!("title = \"{}\"", "x".repeat(101))).is_err());
        assert!(Manifest::parse("title = \"größe 👩‍💻\"\ndescription = \"✔️ → ok\"").is_ok());
        // What is wrong names what is in the file: one line, not a page.
        let e = Manifest::parse(&format!("title = \"T\"\n\"a\\nb{}\" = 1", "x".repeat(5000)));
        let e = e.unwrap_err();
        assert!(!e.contains('\n') && e.len() <= 400, "{e}");
    }

    #[test]
    fn names_and_modes() {
        assert!(valid_name("fan-out2"));
        for bad in ["", "-a", "A", "a/b", "..", "a.b"] {
            assert!(!valid_name(bad), "{bad}");
        }
        assert!(DashboardMode::StartChats > DashboardMode::default());
        assert_eq!("everything".parse(), Ok(DashboardMode::Everything));
    }
}
