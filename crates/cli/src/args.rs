//! clap argument model for `turnout`.

use clap::{Args, Parser, Subcommand};
use std::collections::BTreeMap;
use turnout_protocol::ids::{BlockId, NodeId, ProjectId, RunId};
use turnout_protocol::model::{HarnessKind, PermissionMode, StepKind};
use turnout_protocol::questions::{AnswerValue, FieldInput, QuestionField};

#[derive(Debug, Parser)]
#[command(
    name = "turnout",
    version,
    about = "Turnout Code CLI & interactive TUI (thin Hub API client)"
)]
pub struct Cli {
    /// Hub base URL (falls back to saved CLI login, node.toml, or http://127.0.0.1:7878).
    #[arg(long, global = true, env = "TURNOUT_HUB_URL")]
    pub hub_url: Option<String>,
    /// Bearer token (the Hub's `api_token` or a login session token).
    #[arg(long, global = true, env = "TURNOUT_API_TOKEN", hide_env_values = true)]
    pub api_token: Option<String>,
    /// Print raw JSON responses instead of tables.
    #[arg(long, global = true)]
    pub json: bool,
    /// Subcommand to run. Omit in an interactive terminal to launch the Turnout TUI.
    #[command(subcommand)]
    pub cmd: Option<Cmd>,
}

#[derive(Debug, Args, Default, Clone, PartialEq, Eq)]
pub struct TuiArgs {
    /// Select a project by name or ID on startup.
    #[arg(long, short = 'p')]
    pub project: Option<String>,
    /// Select a branch on startup.
    #[arg(long, short = 'b')]
    pub branch: Option<String>,
    /// Open a specific chat (block) ID on startup.
    #[arg(long, short = 'c')]
    pub chat: Option<BlockId>,
}

#[derive(Debug, Subcommand)]
pub enum Cmd {
    /// Launch the interactive Turnout TUI (default when run in an interactive terminal).
    Tui(TuiArgs),
    /// Check Hub health.
    Status,
    /// Show the authenticated user.
    Whoami,
    /// Manage projects.
    #[command(subcommand, visible_alias = "project")]
    Projects(ProjectsCmd),
    /// Disk space of branches, and deleting them.
    #[command(subcommand, visible_alias = "branch")]
    Branches(BranchesCmd),
    /// The project's artifacts: files that aren't code, shared by all its chats.
    #[command(subcommand, visible_alias = "artifact")]
    Artifacts(ArtifactsCmd),
    /// Manage nodes.
    #[command(subcommand, visible_alias = "node")]
    Nodes(NodesCmd),
    /// Manage blocks (units of work).
    #[command(subcommand, visible_alias = "blocks")]
    Block(BlockCmd),
    /// Listen on this computer and pipe each connection to a port of a chat (through the Hub).
    Forward {
        chat: BlockId,
        /// The chat's port (it must be open, or in the chat's block).
        port: u16,
        /// Local port to listen on (default: the same, else a free one).
        #[arg(long)]
        local: Option<u16>,
    },
    /// List the ports of a chat: its block and what listens.
    Ports { chat: BlockId },
    /// The commands of `.turnout.toml` running on branches: list, start, stop, read their output.
    #[command(subcommand, visible_alias = "app")]
    Apps(AppsCmd),
    /// Native Code Graph: status, enable/disable, index, clear, explore, impact, SCIP import.
    #[command(subcommand, visible_alias = "cg")]
    Codegraph(CodegraphCmd),
    /// Mint node join tokens.
    #[command(subcommand)]
    JoinToken(JoinTokenCmd),
}

#[derive(Debug, Subcommand)]
pub enum CodegraphCmd {
    /// Show Code Graph status, counts, languages, disk usage, SCIP status, and warnings.
    Status { project: ProjectId },
    /// Enable Code Graph indexing for a project.
    Enable {
        project: ProjectId,
        /// Also enable automatic compiler-accurate SCIP indexing on connected nodes.
        #[arg(long)]
        scip: bool,
    },
    /// Disable Code Graph indexing for a project.
    Disable { project: ProjectId },
    /// Trigger Code Graph indexing now.
    Index {
        project: ProjectId,
        /// Warm only this branch in addition to the default branch.
        #[arg(long)]
        branch: Option<String>,
        /// Ignore cached file extractions and re-parse all files.
        #[arg(long)]
        force: bool,
    },
    /// Delete a project's Code Graph SQLite index completely.
    Clear {
        project: ProjectId,
        /// Skip the confirmation prompt.
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Explore a codebase with a question, symbol, or two-symbol flow.
    Explore {
        project: ProjectId,
        query: String,
        #[arg(long)]
        branch: Option<String>,
        #[arg(long)]
        budget: Option<u32>,
    },
    /// Compute blast radius and relevant tests for a symbol or file.
    Impact {
        project: ProjectId,
        target: String,
        #[arg(long)]
        branch: Option<String>,
        #[arg(long)]
        depth: Option<u32>,
    },
}

#[derive(Debug, Subcommand)]
pub enum AppsCmd {
    /// Branches with their commands, runs and ports.
    #[command(visible_alias = "ls")]
    List {
        project: ProjectId,
        /// Show these branches too (comma separated).
        #[arg(long)]
        branches: Option<String>,
    },
    /// Start a command on a branch, on the node that has it.
    Run {
        project: ProjectId,
        branch: String,
        command: String,
        /// Run on this node (needed when the branch has none).
        #[arg(long)]
        node: Option<NodeId>,
        /// Move the branch to `--node` when it is on another one.
        #[arg(long = "move")]
        move_branch: bool,
    },
    /// Stop a run.
    Stop { run: RunId },
    /// Stop a run and start it again where it is.
    Restart { run: RunId },
    /// Stop a run and remove it from the list.
    #[command(visible_alias = "rm")]
    Forget { run: RunId },
    /// The end of what a run wrote.
    Logs { run: RunId },
}

#[derive(Debug, Subcommand)]
pub enum ProjectsCmd {
    /// List projects.
    #[command(visible_alias = "ls")]
    List,
    /// Create a project (optionally mirroring a Git origin).
    Create {
        name: String,
        /// Git origin URL to mirror (GitHub, GitLab, Gitea or any Git host), or a local folder.
        #[arg(long)]
        origin: Option<String>,
        #[arg(long)]
        default_branch: Option<String>,
    },
    /// Show one project.
    #[command(visible_alias = "show")]
    Get { project: ProjectId },
    /// Delete a project.
    #[command(visible_alias = "rm")]
    Delete {
        project: ProjectId,
        /// Skip the confirmation guard.
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Fetch origin into the Hub mirror now.
    Sync { project: ProjectId },
}

#[derive(Debug, Subcommand)]
pub enum ArtifactsCmd {
    /// List the files.
    #[command(visible_alias = "list")]
    Ls { project: ProjectId },
    /// Print a file.
    Cat { project: ProjectId, path: String },
    /// Write a file, from a local one or from stdin (`-`).
    Put {
        project: ProjectId,
        path: String,
        #[arg(default_value = "-")]
        from: String,
        /// Only if it is still this version (its hash); else nothing is written.
        #[arg(long)]
        base: Option<String>,
    },
    /// Delete a file, or a folder with everything in it.
    Rm {
        project: ProjectId,
        path: String,
        #[arg(long, short = 'y')]
        yes: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum BranchesCmd {
    /// Folders of every branch with their size, and what only this branch has.
    Usage { project: ProjectId },
    /// Delete branches, or only their folders.
    #[command(visible_alias = "rm")]
    Delete(DeleteBranchesArgs),
    /// Put branches away (not deleted: they keep their history and come back with new work).
    Archive {
        project: ProjectId,
        #[arg(required = true)]
        branches: Vec<String>,
    },
    /// Bring archived branches back.
    Unarchive {
        project: ProjectId,
        #[arg(required = true)]
        branches: Vec<String>,
    },
}

#[derive(Debug, Args)]
pub struct DeleteBranchesArgs {
    pub project: ProjectId,
    #[arg(required = true)]
    pub branches: Vec<String>,
    /// Only the folders on the nodes: the branch and its uncommitted work stay in the Hub, and
    /// the next chat gets a new folder.
    #[arg(long, conflicts_with_all = ["origin", "chats"])]
    pub folders: bool,
    /// Also on origin.
    #[arg(long)]
    pub origin: bool,
    /// Also their chats.
    #[arg(long)]
    pub chats: bool,
    /// Although commits, uncommitted work or ignored files would be lost.
    #[arg(long)]
    pub force: bool,
    /// Skip the confirmation guard.
    #[arg(long, short = 'y')]
    pub yes: bool,
}

#[derive(Debug, Subcommand)]
pub enum NodesCmd {
    /// List nodes.
    #[command(visible_alias = "ls")]
    List,
    /// Show one node.
    #[command(visible_alias = "show")]
    Get { node: NodeId },
    /// Stop scheduling new blocks onto a node.
    Drain { node: NodeId },
    /// Destroy a node (provider-spawned children are torn down).
    #[command(visible_alias = "rm")]
    Delete {
        node: NodeId,
        #[arg(long, short = 'y')]
        yes: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum BlockCmd {
    /// List blocks of a project.
    #[command(visible_alias = "ls")]
    List {
        project: ProjectId,
        #[arg(long)]
        limit: Option<u32>,
        #[arg(long)]
        cursor: Option<String>,
        /// Follow `next_cursor` until the end.
        #[arg(long)]
        all: bool,
    },
    /// Create a block.
    #[command(visible_alias = "new")]
    Create(CreateBlockArgs),
    /// Show block detail.
    #[command(visible_alias = "show")]
    Get { block: BlockId },
    /// Approve a pending gate / permission request.
    Approve {
        block: BlockId,
        #[arg(long)]
        request_id: Option<String>,
        #[arg(long)]
        choice: Option<String>,
    },
    /// Answer the agent's open question (see `logs`): `field=value` each, or just the value when
    /// it has one field. Several picks: `a,b`.
    Answer {
        block: BlockId,
        /// Which question, if several are open. Default: the last one.
        #[arg(long)]
        request_id: Option<String>,
        /// Don't answer it.
        #[arg(long)]
        decline: bool,
        values: Vec<String>,
    },
    /// Cancel a block.
    Cancel { block: BlockId },
    /// Create an Agent-Managed Merge block for this block's branch.
    Merge {
        block: BlockId,
        /// Harness for the merge block (default: same as the source block).
        #[arg(long)]
        harness: Option<HarnessKind>,
    },
    /// Print the session event log.
    Logs {
        block: BlockId,
        /// Only events with seq > N.
        #[arg(long, default_value_t = 0)]
        after_seq: i64,
        /// Keep polling for new events.
        #[arg(long, short = 'f')]
        follow: bool,
    },
}

#[derive(Debug, Args)]
pub struct CreateBlockArgs {
    pub project: ProjectId,
    #[arg(long)]
    pub title: String,
    #[arg(long)]
    pub branch: String,
    #[arg(long, default_value = "claude_code")]
    pub harness: HarnessKind,
    #[arg(long)]
    pub parent_branch: Option<String>,
    #[arg(long)]
    pub permission_mode: Option<PermissionMode>,
    /// Target node (default: scheduler picks).
    #[arg(long)]
    pub node: Option<NodeId>,
    /// The step the initial prompt starts: plan, build, review or orchestrator. The Hub tells the
    /// agent what the step is; the prompt is only your own words and may be left out.
    #[arg(long)]
    pub step: Option<StepKind>,
    /// With `--step build`, `review` or `orchestrator`: the plan to work from, a path in the artifacts.
    #[arg(long)]
    pub plan: Option<String>,
    /// Initial prompt.
    #[arg(long, short = 'p')]
    pub prompt: Option<String>,
    /// DAG parent: `<block-id>` or `<block-id>:approve` (requires approval). Repeatable.
    #[arg(long = "depends-on", value_parser = parse_dep)]
    pub depends_on: Vec<(BlockId, bool)>,
}

pub fn parse_dep(s: &str) -> Result<(BlockId, bool), String> {
    let (id, approve) = match s.split_once(':') {
        Some((id, "approve")) => (id, true),
        Some((_, other)) => return Err(format!("unknown dependency flag {other:?}")),
        None => (s, false),
    };
    id.parse::<BlockId>()
        .map(|b| (b, approve))
        .map_err(|e| e.to_string())
}

#[derive(Debug, Subcommand)]
pub enum JoinTokenCmd {
    /// Mint a one-time join token for a new node.
    Create {
        name: String,
        /// Parent node (token for a provider-spawned sandboxed child).
        #[arg(long)]
        parent: Option<NodeId>,
    },
}

/// `turnout block answer` values for a question's fields: `field=value`, or one bare value for a
/// question with one field. Picks of a multiple choice are separated by commas; a value that is
/// not one of a choice's options is the user's own words.
pub fn answer_values(
    fields: &[QuestionField],
    values: &[String],
) -> Result<BTreeMap<String, AnswerValue>, String> {
    let mut out = BTreeMap::new();
    for v in values {
        let (f, raw) = match v.split_once('=') {
            Some((k, raw)) if fields.iter().any(|f| f.id == k.trim()) => (
                fields.iter().find(|f| f.id == k.trim()).unwrap(),
                raw.trim(),
            ),
            _ if fields.len() == 1 => (&fields[0], v.trim()),
            _ => {
                return Err(format!(
                    "{v:?}: say which field, e.g. {}=…",
                    fields.first().map_or("x", |f| f.id.as_str())
                ));
            }
        };
        let value = match &f.input {
            FieldInput::Choice {
                options,
                multiple,
                other,
                ..
            } => {
                let picks: Vec<String> = match multiple {
                    true => raw.split(',').map(|p| p.trim().to_owned()).collect(),
                    false => vec![raw.to_owned()],
                };
                let (known, own): (Vec<String>, Vec<String>) = picks
                    .into_iter()
                    .filter(|p| !p.is_empty())
                    .partition(|p| options.iter().any(|o| o.value == *p || o.label == *p));
                let known: Vec<String> = known
                    .into_iter()
                    .map(|p| {
                        let o = options.iter().find(|o| o.value == p || o.label == p);
                        o.map_or(p, |o| o.value.clone())
                    })
                    .collect();
                if !own.is_empty() {
                    let o = other.as_ref().ok_or_else(|| {
                        format!(
                            "{}: one of {}",
                            f.id,
                            options
                                .iter()
                                .map(|o| o.value.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    })?;
                    out.insert(o.clone(), AnswerValue::Text(own.join(", ")));
                }
                match (multiple, known.is_empty()) {
                    (_, true) => continue,
                    (true, false) => AnswerValue::Many(known),
                    (false, false) => AnswerValue::Text(known[0].clone()),
                }
            }
            FieldInput::Text { .. } => AnswerValue::Text(raw.to_owned()),
            FieldInput::Number { .. } => AnswerValue::Number(
                raw.parse()
                    .map_err(|_| format!("{}: {raw:?} is not a number", f.id))?,
            ),
            FieldInput::Boolean { .. } => {
                AnswerValue::Bool(match raw.to_ascii_lowercase().as_str() {
                    "yes" | "y" | "true" | "1" => true,
                    "no" | "n" | "false" | "0" => false,
                    _ => return Err(format!("{}: yes or no", f.id)),
                })
            }
        };
        out.insert(f.id.clone(), value);
    }
    Ok(out)
}
