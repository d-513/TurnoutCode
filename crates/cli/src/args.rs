//! clap argument model for `turnout`.

use clap::{Args, Parser, Subcommand};
use turnout_protocol::ids::{BlockId, NodeId, ProjectId};
use turnout_protocol::model::{BlockKind, HarnessKind, PermissionMode};

#[derive(Debug, Parser)]
#[command(
    name = "turnout",
    version,
    about = "Turnout Code CLI (thin Hub API client)"
)]
pub struct Cli {
    /// Hub base URL.
    #[arg(
        long,
        global = true,
        env = "TURNOUT_HUB_URL",
        default_value = "http://127.0.0.1:7878"
    )]
    pub hub_url: String,
    /// Bearer token (static `TURNOUT_API_TOKEN` or a login session token).
    #[arg(long, global = true, env = "TURNOUT_API_TOKEN", hide_env_values = true)]
    pub token: Option<String>,
    /// Print raw JSON responses instead of tables.
    #[arg(long, global = true)]
    pub json: bool,
    #[command(subcommand)]
    pub cmd: Cmd,
}

#[derive(Debug, Subcommand)]
pub enum Cmd {
    /// Check Hub health.
    Status,
    /// Manage projects.
    #[command(subcommand, visible_alias = "project")]
    Projects(ProjectsCmd),
    /// Manage nodes.
    #[command(subcommand, visible_alias = "node")]
    Nodes(NodesCmd),
    /// Manage blocks (units of work).
    #[command(subcommand, visible_alias = "blocks")]
    Block(BlockCmd),
    /// Mint node join tokens.
    #[command(subcommand)]
    JoinToken(JoinTokenCmd),
}

#[derive(Debug, Subcommand)]
pub enum ProjectsCmd {
    /// List projects.
    #[command(visible_alias = "ls")]
    List,
    /// Create a project (optionally mirroring a Git origin).
    Create {
        name: String,
        /// GitHub/Git origin URL to mirror.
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
    #[arg(long, default_value = "task")]
    pub kind: BlockKind,
    #[arg(long, default_value = "claude_code")]
    pub harness: HarnessKind,
    #[arg(long)]
    pub parent_branch: Option<String>,
    #[arg(long)]
    pub permission_mode: Option<PermissionMode>,
    /// Target node (default: scheduler picks).
    #[arg(long)]
    pub node: Option<NodeId>,
    /// Plan Mode.
    #[arg(long)]
    pub plan: bool,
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
