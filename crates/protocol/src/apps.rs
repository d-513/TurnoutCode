//! Applications: the named commands of `.turnout.toml` ([`crate::config::AppCommand`]) started in
//! the background in a branch's folder, from the Application page or by an agent.
//!
//! A [`AppRun`] lives on the node that holds the branch, in its memory only: the node reports it
//! (`DaemonEvent::App`, `AppOutput`) and resends all of them when it connects, the Hub keeps them
//! in memory too (`hub/src/apps.rs`) and forgets a node's when it disconnects. At most one run per
//! command and branch: a new start replaces a finished one. On its node a run is what a chat is
//! for ports and processes: its id ([`RunId::owner`]) owns a port block and process groups.

use crate::{
    config::{AppCommand, CommandKind},
    desktop::DesktopState,
    ids::{BlockId, NodeId, RunId},
    model::BlockStatus,
    ports::ChatPorts,
};
use serde::{Deserialize, Serialize};

/// Output a run keeps, in bytes: the end of it. Both the node and the Hub.
pub const OUTPUT_CAP: usize = 128 * 1024;

/// Finished runs a node keeps to show their output, newest first.
pub const FINISHED_KEPT: usize = 20;

/// Where a run is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    /// The folder, its Nix environment and `setup_cmd` are made ready; the command has not run yet.
    Starting,
    Running,
    /// The command ended by itself (`exit_code` says how).
    Exited,
    /// Stopped by the user or an agent, or because its branch left the node (`reason`).
    Stopped,
    /// It could not be started (`reason`).
    Failed,
}

impl RunState {
    /// It is over: nothing of it runs any more.
    pub fn over(self) -> bool {
        matches!(self, Self::Exited | Self::Stopped | Self::Failed)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct AppRun {
    pub id: RunId,
    pub project_id: crate::ids::ProjectId,
    pub branch: String,
    /// The node it runs on (the Hub says it, from the connection).
    pub node_id: NodeId,
    /// The command's name in `.turnout.toml`.
    pub command: String,
    pub kind: CommandKind,
    /// What was run (`sh -c`), as it was in the folder's `.turnout.toml` then.
    pub line: String,
    pub cwd: Option<String>,
    pub state: RunState,
    pub exit_code: Option<i32>,
    /// Why it failed, or why it was stopped when somebody didn't ask for it.
    pub reason: Option<String>,
    #[specta(type = specta_typescript::Number)]
    pub started_at: i64,
    #[specta(type = Option<specta_typescript::Number>)]
    pub ended_at: Option<i64>,
    /// The chat whose agent started it; `None`: the user, from the page or the CLI.
    pub started_by: Option<BlockId>,
    /// The run's port block and what listens for it (the node finds that, see
    /// [`crate::ports`]). Filled in by the Hub; a node leaves it out.
    pub ports: Option<ChatPorts>,
    /// UTF-16 units of output so far (`GET /apps/runs/{id}/output` has the end of it). The Hub's.
    #[specta(type = specta_typescript::Number)]
    pub output_len: u64,
    /// Launched inside an isolated headless Sway virtual screen (`gui = true` in `.turnout.toml`).
    #[serde(default)]
    pub gui: bool,
    /// Live virtual screen state while this GUI run's Sway session is active (filled in by the Hub
    /// from `DaemonEvent::Desktop` of [`RunId::owner`], just like `ports`).
    #[serde(default)]
    pub desktop: Option<DesktopState>,
}

/// A run's output: the end of what it wrote, stdout and stderr together without terminal escapes.
/// Positions count UTF-16 units, as live text does (`events::utf16_len`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct AppOutput {
    /// Where `text` starts in everything the run wrote.
    #[specta(type = specta_typescript::Number)]
    pub start: u64,
    pub text: String,
}

/// `POST /projects/{id}/apps/runs`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct StartAppRequest {
    pub branch: String,
    /// A command's name in the branch's `.turnout.toml`.
    pub command: String,
    /// The node to run on. `None`: where the branch is, else the choice remembered for it, else
    /// the command's `node`, else any computer that is up.
    pub node_id: Option<NodeId>,
    /// The branch is on another node and may move: what runs there is stopped, the branch is
    /// handed over. Without it that is a `branch_elsewhere` conflict.
    pub move_branch: bool,
}

/// A chat that has ports on a branch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct AppChat {
    pub block_id: BlockId,
    pub title: String,
    pub status: BlockStatus,
    pub ports: ChatPorts,
}

/// What the Application page shows of one branch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct BranchApps {
    pub branch: String,
    pub default: bool,
    /// The node that has the branch's folder, if one does.
    pub node_id: Option<NodeId>,
    /// The node chosen for this branch last time, kept for when it has none.
    pub preferred_node_id: Option<NodeId>,
    /// Why the branch can't go to another node right now (a chat works on it, somebody edits it).
    pub busy: Option<String>,
    /// The commands of the branch's `.turnout.toml`, with what is uncommitted in it.
    pub commands: Vec<AppCommand>,
    /// What is wrong with that file, if anything: then there are no commands.
    pub config_error: Option<String>,
    pub runs: Vec<AppRun>,
    /// Chats on the branch that have ports (the block Turnout gave them, and what listens).
    pub chats: Vec<AppChat>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct ProjectApps {
    /// The default branch first, then the others where something runs or listens.
    pub branches: Vec<BranchApps>,
}

/// `HubRequest::StartApp`: what a node needs to run a command on a branch. The node makes the
/// folder ready like for a chat (the branch from the Hub's Git, the snapshot's uncommitted work),
/// then reads the command from the folder's `.turnout.toml`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StartAppSpec {
    pub project: crate::model::Project,
    pub branch: String,
    pub lease_epoch: i64,
    /// Hydrate this before starting (the branch comes from another node, or has no folder here).
    pub restore_snapshot: Option<crate::cas::CasManifest>,
    pub command: String,
}

/// Keeps the end of a run's output ([`OUTPUT_CAP`] bytes) with its position, for the node and the
/// Hub alike. Positions are UTF-16 units of the whole output.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ring {
    start: u64,
    text: String,
    units: u64,
}

fn units(s: &str) -> u64 {
    s.encode_utf16().count() as u64
}

impl Ring {
    pub fn start(&self) -> u64 {
        self.start
    }

    pub fn end(&self) -> u64 {
        self.start + self.units
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn output(&self) -> AppOutput {
        AppOutput {
            start: self.start,
            text: self.text.clone(),
        }
    }

    /// Add what the run wrote next.
    pub fn push(&mut self, text: &str) {
        self.put(self.end(), text);
    }

    /// Add `text` that starts at `offset`: what is there already is skipped, a gap starts the
    /// ring over (a chunk was missed).
    pub fn put(&mut self, offset: u64, text: &str) {
        if text.is_empty() {
            return;
        }
        let end = self.end();
        if self.units == 0 || offset > end {
            self.text.clear();
            self.start = offset;
            self.units = 0;
        } else if offset < end {
            let skip = end - offset;
            if skip >= units(text) {
                return;
            }
            // The first `skip` UTF-16 units are known. A split surrogate pair can't happen:
            // chunks are cut at characters.
            let mut seen = 0;
            let cut = text
                .char_indices()
                .find(|(_, c)| {
                    if seen >= skip {
                        return true;
                    }
                    seen += c.len_utf16() as u64;
                    false
                })
                .map_or(text.len(), |(i, _)| i);
            return self.put(end, &text[cut..]);
        }
        self.text.push_str(text);
        self.units += units(text);
        self.trim();
    }

    /// Forget the oldest, at a line if there is one near.
    fn trim(&mut self) {
        if self.text.len() <= OUTPUT_CAP {
            return;
        }
        let mut cut = self.text.len() - OUTPUT_CAP;
        while !self.text.is_char_boundary(cut) {
            cut += 1;
        }
        if let Some(nl) = self.text[cut..].bytes().take(4096).position(|b| b == b'\n') {
            cut += nl + 1;
        }
        let dropped = units(&self.text[..cut]);
        self.text.drain(..cut);
        self.start += dropped;
        self.units -= dropped;
    }
}

/// Take terminal escapes out of command output: colours, cursor movement, window titles. What
/// is left is what a person reads. `carry` holds a sequence cut off at the end of a chunk until
/// the next one.
pub fn strip_escapes(carry: &mut String, chunk: &str) -> String {
    let all = format!("{carry}{chunk}");
    carry.clear();
    let mut out = String::with_capacity(all.len());
    let mut it = all.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\u{1b}' => {
                let mut seq = String::from('\u{1b}');
                match it.peek() {
                    // CSI: parameters, then a final byte 0x40-0x7e.
                    Some('[') => {
                        seq.push(it.next().unwrap());
                        let mut done = false;
                        for n in it.by_ref() {
                            seq.push(n);
                            if ('\u{40}'..='\u{7e}').contains(&n) {
                                done = true;
                                break;
                            }
                        }
                        if !done {
                            *carry = seq;
                        }
                    }
                    // OSC: up to BEL or ST (ESC \).
                    Some(']') => {
                        seq.push(it.next().unwrap());
                        let mut done = false;
                        for n in it.by_ref() {
                            seq.push(n);
                            if n == '\u{7}' || (n == '\\' && seq.ends_with("\u{1b}\\")) {
                                done = true;
                                break;
                            }
                        }
                        if !done {
                            *carry = seq;
                        }
                    }
                    // Charset and similar (`ESC ( B`): an intermediate, then a final character.
                    Some('(' | ')' | '*' | '+' | '-' | '.' | '/' | '#' | '%') => {
                        seq.push(it.next().unwrap());
                        if it.next().is_none() {
                            *carry = seq;
                        }
                    }
                    // Another escape of two characters (`ESC =`).
                    Some(_) => {
                        it.next();
                    }
                    None => *carry = seq,
                }
            }
            // A carriage return that redraws a line: keep the new text, as terminals show it.
            '\r' if it.peek() == Some(&'\n') => {}
            '\r' => out.push('\n'),
            c if c == '\n' || c == '\t' || !c.is_control() => out.push(c),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ring_follows_chunks_and_skips_what_it_has() {
        let mut r = Ring::default();
        r.push("hello ");
        r.push("world");
        assert_eq!((r.start(), r.end(), r.text()), (0, 11, "hello world"));
        // The Hub gets a chunk twice, or overlapping.
        r.put(6, "world");
        r.put(8, "rld and more");
        assert_eq!(r.text(), "hello world and more");
        // A chunk that was missed: start over from where the next one begins.
        r.put(100, "later");
        assert_eq!((r.start(), r.text()), (100, "later"));
        let mut e = Ring::default();
        e.push("é😀");
        e.put(1, "😀x");
        assert_eq!((e.text(), e.end()), ("é😀x", 4));
    }

    #[test]
    fn the_ring_keeps_the_end_at_a_line() {
        let mut r = Ring::default();
        let line = format!("{}\n", "x".repeat(99));
        for _ in 0..(OUTPUT_CAP / 100 + 500) {
            r.push(&line);
        }
        assert!(r.text().len() <= OUTPUT_CAP);
        assert!(r.text().starts_with('x') && r.text().ends_with('\n'));
        assert_eq!(r.text().len() % 100, 0, "cut at a line");
        assert_eq!(r.end(), (OUTPUT_CAP / 100 + 500) as u64 * 100);
        assert_eq!(r.end() - r.start(), r.text().len() as u64);
    }

    #[test]
    fn escapes_go_and_lines_stay() {
        let mut carry = String::new();
        let s = |c: &mut String, t: &str| strip_escapes(c, t);
        assert_eq!(
            s(&mut carry, "\u{1b}[32mready\u{1b}[0m in 3ms\r\n"),
            "ready in 3ms\n"
        );
        assert_eq!(s(&mut carry, "a\u{1b}]0;title\u{7}b\u{1b}(Bc"), "abc");
        assert_eq!(s(&mut carry, "50%\r60%\r"), "50%\n60%\n");
        // A sequence cut in two chunks.
        assert_eq!(s(&mut carry, "x\u{1b}[3"), "x");
        assert_eq!(s(&mut carry, "1mred"), "red");
        assert_eq!(carry, "");
        assert_eq!(s(&mut carry, "tab\there\u{7}"), "tab\there");
    }
}
