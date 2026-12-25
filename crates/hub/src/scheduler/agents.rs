//! Chats that agents start, and agents talking to each other (`turnout_protocol::agents`).
//!
//! A subagent is a chat that another chat started with Turnout's `spawn` tool: an ordinary chat
//! on any branch and node, with a row in `agent_chats` that says who started it. It can work in
//! the folder of the chat that started it (several chats on one branch is what Turnout is
//! for), on a new branch made for it, or on an existing one. A *detached* chat is the same but
//! is shown with the user's own chats, and nothing is reported back.
//!
//! * Messages between chats are `SessionPayload::AgentMessage`, recorded in both chats. In the
//!   chat they are for they are messages like the user's (`db::events` `MESSAGE`): they go to the
//!   agent with `StartBlock`, or into the running turn ([`Scheduler::try_steer`]), or start a turn
//!   in an idle chat. They are never the user's consent: they answer no question, approval or
//!   credential request.
//! * When the turn of a subagent ends, its last answer (or what it said with `report`) goes to
//!   the chat that started it. Reports wait in `held_reports` until that chat is idle, so they
//!   arrive together; a `wait` it made earlier is answered once, when all it waits for is done.
//! * A subagent is one-shot unless `spawn` says `persistent`: after its turn it is finished, an
//!   agent can't write to it any more, and a branch made for it is deleted once nothing on it
//!   would be lost ([`super::tidy`]). Detached chats are always persistent.
//! * Limits ([`AgentLimits`], in the settings) are the Hub's: depth, running subagents per chat,
//!   chats per family, and agent-started turns since the user last wrote, then the family pauses.
//! * A chat of a sandbox may only look at and write to its own family: sandboxes aren't trusted.

use super::{Scheduler, transcript};
use crate::{
    db,
    error::{ApiErr, ApiResult},
    settings,
};
use serde_json::Value;
use std::{collections::HashSet, str::FromStr, sync::atomic::Ordering, time::Duration};
use turnout_protocol::{
    agents::AgentLimits,
    ids::{BlockId, NodeId, ProjectId, SessionEventId},
    model::{
        AgentMessageKind, Block, BlockStatus, Effort, HarnessKind, IsolationTier, NodeStatus,
        SessionEvent, SessionPayload,
    },
    now_ms,
};

use super::ops::{NewBlock, truncate, validate_branch};

/// How long `wait` holds a call before it tells the agent to end its turn.
pub const WAIT_MS: u64 = 45_000;
/// How often `wait` looks.
const POLL: Duration = Duration::from_millis(250);
/// The last answer in a report or in `read`.
const ANSWER: usize = 2_000;
/// Recipients of one `message`.
const MAX_RECIPIENTS: usize = 30;
/// A message is not a file.
const MAX_MESSAGE: usize = 60_000;
/// Chats in a listing.
const LISTED: usize = 100;
/// The same words to the same chat within this time are one message.
const REPEAT_MS: i64 = 60_000;

/// What a message looks like to the agent that gets it: who wrote it, so that it can't be taken
/// for the user.
pub(super) fn told(
    from: BlockId,
    to: BlockId,
    title: &str,
    kind: AgentMessageKind,
    text: &str,
) -> String {
    let title = truncate(title, 100);
    let lead = match kind {
        // No chat writes to itself: this is a dashboard's message (`dashboards::host`).
        AgentMessageKind::Message if from == to => {
            format!("[Message from \"{title}\", a program of this project. Not from the user.]")
        }
        AgentMessageKind::Message => {
            format!("[Message from the chat \"{title}\" ({from}). Not from the user.]")
        }
        AgentMessageKind::Report => format!(
            "[Report from the chat \"{title}\" ({from}), which you started. Not from the user.]"
        ),
        AgentMessageKind::Notice => {
            format!("[Note from Turnout about the chat \"{title}\" ({from}).]")
        }
    };
    format!("{lead}\n\n{text}")
}

/// What became of a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Delivery {
    /// The chat was idle: this starts a turn.
    Started,
    /// Into the turn that is running.
    Steered,
    /// It will get it when it can: why.
    Waits(&'static str),
}

impl Delivery {
    fn says(self) -> &'static str {
        match self {
            Delivery::Started => "started a turn",
            Delivery::Steered => "steered into its running turn",
            Delivery::Waits(why) => why,
        }
    }
}

const AT_TURN_END: &str = "queued: it is working and gets it when its turn ends";
const AT_START: &str = "queued: it gets it when it starts";
const AT_USER: &str = "queued: it is waiting for the user, and gets it afterwards";
const PAUSED: &str = "recorded; the family is paused until the user lets it go on";

/// How a subagent's turn ended, for the report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ended {
    Finished,
    Failed,
    NeedsUser,
    Stopped,
}

fn ended(b: &Block) -> bool {
    matches!(
        b.status,
        BlockStatus::Completed
            | BlockStatus::Failed
            | BlockStatus::Stopped
            | BlockStatus::NeedsApproval
    )
}

/// A one-shot subagent that is done: not working, not waiting.
pub(crate) fn finished(b: &Block) -> bool {
    crate::branches::finished_one_shot(b)
}

fn state_word(b: &Block) -> &'static str {
    if finished(b) {
        return match b.status {
            BlockStatus::Failed => "failed (one-shot, finished)",
            BlockStatus::Stopped => "stopped (one-shot, finished)",
            _ => "finished (one-shot)",
        };
    }
    match b.status {
        BlockStatus::Planned => "not started",
        BlockStatus::Blocked => "blocked",
        BlockStatus::QueuedForLease => "waiting to start",
        BlockStatus::Running => "working",
        BlockStatus::NeedsApproval if b.work.is_some() => "working, and waiting for the user",
        BlockStatus::NeedsApproval => "waiting for the user",
        BlockStatus::Completed => "idle (its last turn is done)",
        BlockStatus::Failed => "failed",
        BlockStatus::Stopped => "stopped",
    }
}

fn arg(args: &Value, k: &str) -> Option<String> {
    let v = args[k].as_str().map(str::trim).filter(|v| !v.is_empty());
    v.map(str::to_owned)
}

fn id_arg(v: &Value) -> ApiResult<BlockId> {
    let s = v.as_str().unwrap_or_default().trim();
    BlockId::from_str(s).map_err(|_| ApiErr::BadRequest(format!("{s:?} is not a chat id")))
}

fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.to_lowercase().chars() {
        match c {
            c if c.is_ascii_alphanumeric() => out.push(c),
            _ if !out.ends_with('-') && !out.is_empty() => out.push('-'),
            _ => {}
        }
    }
    let out: String = out.trim_end_matches('-').chars().take(40).collect();
    out.trim_end_matches('-').to_owned()
}

impl Scheduler {
    /// `DaemonRequest::AgentTool`.
    pub(crate) async fn agent_tool(
        &self,
        node: NodeId,
        id: BlockId,
        tool: &str,
        call: &str,
        args: Value,
    ) -> ApiResult<String> {
        let b = self.working_on(node, id).await?;
        match tool {
            "spawn" => self.spawn(node, b, call, &args).await,
            "wait" => self.wait(b, &args).await,
            "message" => self.tell(b, &args).await,
            "read" => self.read_chat(b, &args).await,
            "chats" => self.list_chats(b, &args).await,
            "stop" => self.stop_chat(b, &args).await,
            "report" => self.set_report(b, &args).await,
            "archive_branch" | "unarchive_branch" => {
                let archived = tool == "archive_branch";
                let branch = arg(&args, "branch")
                    .ok_or_else(|| ApiErr::BadRequest("branch is missing".into()))?;
                self.archive_for_agent(&b, &branch, archived).await
            }
            "code_explore" | "code_impact" | "code_callers" | "code_search" | "code_repos" => {
                self.codegraph_tool(&b, tool, &args).await
            }
            t => Err(ApiErr::BadRequest(format!("there is no tool {t:?}"))),
        }
    }

    async fn codegraph_tool(&self, b: &Block, tool: &str, args: &Value) -> ApiResult<String> {
        use turnout_protocol::codegraph::{CodeGraphQueryKind, CodeGraphQueryRequest};
        let owner = db::projects::owner_of(&self.state.db, b.project_id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("project {}", b.project_id)))?;
        let sandboxed = db::blocks::sandbox_only(&self.state.db, b.id).await?;
        if tool == "code_repos" {
            let repos = self
                .state
                .codegraph
                .list_repos(&self.state, owner, sandboxed.then_some(b.project_id))
                .await?;
            if repos.is_empty() {
                return Ok("No Turnout projects currently have Code Graph enabled.".into());
            }
            let mut out = String::from("Enabled Code Graph projects:\n");
            for r in repos {
                let scip = if r.has_scip { ", SCIP" } else { "" };
                let cross = if r.cross_project {
                    ""
                } else {
                    " (single-project only)"
                };
                out.push_str(&format!(
                    "- {} (default: {}, {} files, {} symbols, {} edges{}{})\n",
                    r.project_name,
                    r.default_branch,
                    r.file_count,
                    r.symbol_count,
                    r.edge_count,
                    scip,
                    cross
                ));
            }
            return Ok(out);
        }

        let query = arg(args, "query")
            .or_else(|| arg(args, "symbol"))
            .or_else(|| arg(args, "target"))
            .or_else(|| arg(args, "from"))
            .ok_or_else(|| ApiErr::BadRequest("query/symbol argument is required".into()))?;
        let target = arg(args, "to").or_else(|| arg(args, "target"));
        let kind = match tool {
            "code_explore" => CodeGraphQueryKind::Explore,
            "code_impact" => CodeGraphQueryKind::Impact,
            "code_callers" => match args["direction"].as_str() {
                Some("callees") => CodeGraphQueryKind::Callees,
                Some("path") => CodeGraphQueryKind::Path,
                _ if target.is_some() && args["to"].is_string() => CodeGraphQueryKind::Path,
                _ => CodeGraphQueryKind::Callers,
            },
            "code_search" => {
                if args["detail"].as_bool().unwrap_or(false) {
                    CodeGraphQueryKind::Symbol
                } else {
                    CodeGraphQueryKind::Search
                }
            }
            _ => CodeGraphQueryKind::Explore,
        };
        let project = arg(args, "project");
        let branch = arg(args, "branch").or_else(|| {
            if project.is_none() {
                Some(b.branch.clone())
            } else {
                None
            }
        });
        let req = CodeGraphQueryRequest {
            kind,
            query,
            target: if kind == CodeGraphQueryKind::Path {
                arg(args, "to")
            } else {
                None
            },
            branch,
            project: project.clone(),
            symbol_kind: arg(args, "kind"),
            max_depth: args["max_depth"].as_u64().map(|v| v as u32),
            limit: args["limit"].as_u64().map(|v| v as u32),
            budget_chars: args["budget_chars"].as_u64().map(|v| v as u32),
            include_uncommitted: args["include_uncommitted"].as_bool().unwrap_or(true),
            cross_project: args["cross_project"].as_bool().unwrap_or(false),
        };
        let resp = if project.is_some() || req.cross_project {
            self.state
                .codegraph
                .query_cross_project(&self.state, owner, Some(b.project_id), !sandboxed, &req)
                .await?
        } else {
            self.state
                .codegraph
                .query_project(&self.state, b.project_id, &req)
                .await?
        };
        Ok(resp.rendered)
    }

    pub fn set_agent_wait(&self, d: Duration) {
        self.agent_wait_ms
            .store(d.as_millis() as u64, Ordering::Relaxed);
    }

    // ---- families, limits ---------------------------------------------------------------------

    /// The user's chat at the top, and how deep `id` is.
    pub(super) async fn family_of(&self, id: BlockId) -> ApiResult<(BlockId, u32)> {
        Ok(match db::agents::get(&self.state.db, id).await? {
            Some(a) => (a.root, a.depth),
            None => (id, 0),
        })
    }

    /// Whether `target` is `of` or came from it.
    async fn descends(&self, target: BlockId, of: BlockId) -> ApiResult<bool> {
        let mut at = target;
        for _ in 0..64 {
            if at == of {
                return Ok(true);
            }
            match db::agents::get(&self.state.db, at).await? {
                Some(a) => at = a.parent,
                None => return Ok(false),
            }
        }
        Ok(false)
    }

    /// A chat in a sandbox only deals with chats of its own family.
    async fn may_reach(&self, from: &Block, to: &Block) -> ApiResult<bool> {
        if to.project_id != from.project_id || to.reviewer {
            return Ok(false);
        }
        if !db::blocks::sandbox_only(&self.state.db, from.id).await? {
            return Ok(true);
        }
        let (a, _) = self.family_of(from.id).await?;
        let (b, _) = self.family_of(to.id).await?;
        Ok(a == b)
    }

    /// Counts a turn that an agent started. `false`: that was one too many, and the family is
    /// paused now.
    async fn count_turn(&self, family: BlockId) -> ApiResult<bool> {
        let db = &self.state.db;
        let limits = settings::agent_limits(&self.state).await;
        if db::agents::family_state(db, family).await?.1 {
            return Ok(false);
        }
        let n = db::agents::add_turn(db, family).await?;
        if n > limits.max_agent_turns {
            self.pause_family(family, true).await?;
            return Ok(false);
        }
        Ok(true)
    }

    async fn pause_family(&self, root: BlockId, paused: bool) -> ApiResult<()> {
        let db = &self.state.db;
        if db::agents::set_paused(db, root, paused).await? {
            self.emit_block(root).await;
            for c in db::agents::family(db, root).await? {
                self.emit_block(c).await;
            }
            if paused && let Some(b) = db::blocks::get(db, root).await? {
                self.notice_project(
                    b.project_id,
                    turnout_protocol::events::NoticeLevel::Warn,
                    format!(
                        "The chats that agents started from \"{}\" are paused: they have started \
                         as many turns as the limit allows since you last wrote. Let them go on \
                         when you want.",
                        b.title
                    ),
                )
                .await;
            }
        }
        Ok(())
    }

    fn paused_error() -> ApiErr {
        ApiErr::Conflict(
            "This family of chats has started as many turns on its own as the limit allows \
             since the user last wrote, so it is paused until the user lets it go on. Don't try \
             again: finish what you can, say where you are, and end your turn."
                .into(),
        )
    }

    /// The user wrote in a chat: whatever agents started from it is theirs to go on with.
    pub(super) async fn user_wrote(&self, id: BlockId) -> ApiResult<()> {
        let (root, _) = self.family_of(id).await?;
        db::agents::reset_turns(&self.state.db, root).await?;
        self.pause_family(root, false).await
    }

    /// `POST /blocks/{id}/family/continue`.
    pub async fn continue_family(&self, id: BlockId) -> ApiResult<Block> {
        let db = &self.state.db;
        let (root, _) = self.family_of(id).await?;
        db::agents::reset_turns(db, root).await?;
        self.pause_family(root, false).await?;
        let mut all = vec![root];
        all.extend(db::agents::family(db, root).await?);
        for c in all {
            self.flush_reports(c).await?;
            let Some(b) = db::blocks::get(db, c).await? else {
                continue;
            };
            let idle = matches!(
                b.status,
                BlockStatus::Completed | BlockStatus::Failed | BlockStatus::Stopped
            ) && b.work.is_none();
            if idle && !self.undelivered(c).await?.is_empty() {
                self.submit(c).await?;
            }
        }
        self.block(id).await
    }

    // ---- spawn ------------------------------------------------------------------------------

    async fn spawn(&self, node: NodeId, b: Block, call: &str, args: &Value) -> ApiResult<String> {
        let db = &self.state.db;
        let _one = self.agent_lock.lock().await;
        if let Some(done) = db::agents::by_call(db, b.id, call).await? {
            let c = self.block(done).await?;
            return Ok(format!("Started already: {}", self.described(&c).await?));
        }
        let task = arg(args, "task").ok_or_else(|| ApiErr::BadRequest("task is missing".into()))?;
        if task.len() > MAX_MESSAGE {
            return Err(ApiErr::BadRequest(
                "the task is too long: put the details in a file in the artifacts and name it"
                    .into(),
            ));
        }
        let detached = args["detached"] == true;
        let persistent = detached || args["persistent"] == true;
        let limits = settings::agent_limits(&self.state).await;
        let (root, depth) = self.family_of(b.id).await?;
        let depth = depth + 1;
        self.check_limits(&b, root, depth, &limits).await?;
        if !self.count_turn(root).await? {
            return Err(Self::paused_error());
        }

        let project = db::projects::get(db, b.project_id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("project {}", b.project_id)))?;
        let title = arg(args, "title").unwrap_or_else(|| {
            task.lines()
                .next()
                .map_or_else(|| "Subagent".into(), |l| truncate(l, 60))
        });
        let effort = match arg(args, "effort") {
            Some(e) => Some(
                Effort::from_str(&e)
                    .map_err(|_| ApiErr::BadRequest(format!("{e:?} is not an effort")))?,
            ),
            None => None,
        };

        // Branch and node. A branch is on one node at a time.
        let mine = arg(args, "branch").unwrap_or_else(|| "this".into());
        let (branch, create) = match mine.as_str() {
            "this" => (b.branch.clone(), false),
            "new" => (
                self.free_branch(&project.id, &b.branch, &title).await?,
                true,
            ),
            name => {
                validate_branch(name)?;
                let known = self.state.repos.tip(project.id, name).await?.is_some()
                    || db::branches::get(db, project.id, name).await?.is_some();
                (name.to_owned(), !known)
            }
        };
        let holders: Vec<NodeId> = db::leases::users_of_branch(db, project.id, &branch)
            .await?
            .iter()
            .map(|h| h.node_id)
            .collect();
        let owner = self
            .state
            .project_owner(project.id)
            .await
            .ok_or_else(|| ApiErr::NotFound(format!("project {}", project.id)))?;
        let mut target = match arg(args, "node") {
            Some(name) => {
                let n = db::nodes::list_for_user(db, owner)
                    .await?
                    .into_iter()
                    .find(|n| n.name.eq_ignore_ascii_case(&name))
                    .ok_or_else(|| ApiErr::NotFound(format!("node {name:?}")))?;
                n.id
            }
            None => holders.first().copied().unwrap_or(node),
        };
        if let Some(other) = holders.iter().find(|h| **h != target) {
            if arg(args, "node").is_some() {
                let at = db::nodes::get(db, *other)
                    .await?
                    .map_or_else(|| "another node".into(), |n| n.name);
                return Err(ApiErr::Conflict(format!(
                    "{branch} is being worked on on {at}, and a branch is on one node at a time: \
                     leave out `node`, or use another branch"
                )));
            }
            target = *other;
        }
        let target_node = db::nodes::get(db, target)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("node {target}")))?;
        if target_node.status != NodeStatus::Online || target_node.capabilities.runner.is_none() {
            return Err(ApiErr::Conflict(format!(
                "{} can't run chats right now ({})",
                target_node.name, target_node.status
            )));
        }
        if db::blocks::sandbox_only(db, b.id).await?
            && target_node.isolation_tier != IsolationTier::Sandboxed
        {
            return Err(ApiErr::Conflict(format!(
                "you run in a sandbox, and {} is not one; only the user can start chats outside it",
                target_node.name
            )));
        }
        let harness = match arg(args, "agent").as_deref() {
            None => b.harness,
            Some("other") => self.reviewer_for(b.harness, Some(target)).await?,
            Some(a) => HarnessKind::from_str(a)
                .map_err(|_| ApiErr::BadRequest(format!("{a:?} is not an agent")))?,
        };
        if let Some(r) = &target_node.capabilities.runner
            && !r.harnesses.is_empty()
            && !r.harnesses.contains(&harness)
        {
            return Err(ApiErr::Conflict(format!(
                "{} is not installed on {}",
                transcript::label(harness),
                target_node.name
            )));
        }

        if create {
            let copy = args["uncommitted"] == true && mine == "new";
            // The Hub makes the branch from what it has: let the node say what it has.
            if self.state.repos.tip(project.id, &b.branch).await?.is_none() || mine == "new" {
                self.sync_branch(project.id, &b.branch).await?;
            }
            self.branch_for_agent(&project, &branch, &b.branch, copy)
                .await?;
        }

        let child = self
            .create_block(NewBlock {
                project_id: project.id,
                title,
                branch: branch.clone(),
                parent_branch: create.then(|| b.branch.clone()),
                harness,
                permission_mode: Some(b.permission_mode),
                model: (harness == b.harness).then(|| b.model.clone()).flatten(),
                effort,
                use_browser: Some(b.use_browser),
                use_desktop: Some(b.use_desktop),
                target_node_id: Some(target),
                sandbox_backend_id: None,
                prompt: None,
                attachments: Vec::new(),
                step: None,
                step_input: None,
                task: None,
                reviews: None,
                depends_on: Vec::new(),
                title_source: turnout_protocol::model::TitleSource::Turnout,
                submit: false,
            })
            .await?;
        db::agents::link(
            db,
            db::agents::Link {
                block: child.id,
                parent: b.id,
                root,
                depth,
                detached,
                persistent,
                made_branch: (create && !persistent).then_some(branch.as_str()),
                call,
                now: now_ms(),
            },
        )
        .await?;

        // The first message is the task, from the chat that started it.
        let fork = match arg(args, "context").as_deref() {
            Some("fork") => {
                let events = db::events::conversation(db, b.id).await?;
                let pins = db::pins::list(db, b.id).await?.into_iter().collect();
                Some(transcript::digest(&events, &pins))
            }
            Some("brief") | None => None,
            Some(c) => {
                return Err(ApiErr::BadRequest(format!(
                    "context is \"brief\" or \"fork\", not {c:?}"
                )));
            }
        };
        let child = self.block(child.id).await?;
        let ev = self
            .record(&b, &child, &task, AgentMessageKind::Message)
            .await?;
        if let Some(digest) = fork {
            let context = format!(
                "The conversation of the chat that started you, up to now. It is background, \
                 not addressed to you:\n\n<conversation>\n{digest}\n</conversation>"
            );
            db::agents::set_fork(db, child.id, ev.id, &context).await?;
        }
        self.reach(&child, &ev, true).await?;
        self.emit_block(b.id).await;
        self.emit_block(child.id).await;
        let child = self.block(child.id).await?;
        let mut out = format!("Started {}.", self.described(&child).await?);
        if branch == b.branch {
            out.push_str(
                " It works in your folder, on your branch, at the same time as you: split the \
                 files between you so you don't change the same ones.",
            );
        }
        out.push_str(if detached {
            " It is a chat of its own now; nothing comes back to you by itself."
        } else if persistent {
            " When its turn ends, its last answer comes back to you; it stays, and `message` goes \
             on with it. Use `wait` only when you can't go on without it."
        } else {
            " It is one-shot: when its turn ends, its last answer comes back to you and it is \
             finished. Use `wait` only when you can't go on without it."
        });
        Ok(out)
    }

    async fn check_limits(
        &self,
        b: &Block,
        root: BlockId,
        depth: u32,
        limits: &AgentLimits,
    ) -> ApiResult<()> {
        let db = &self.state.db;
        let no = |m: String| {
            Err(ApiErr::Conflict(format!(
                "{m} This is a limit in Turnout's settings: don't try again, do it yourself or \
                 wait for the chats you started."
            )))
        };
        if db::agents::family_state(db, root).await?.1 {
            return Err(Self::paused_error());
        }
        if depth > limits.max_depth {
            return no(format!(
                "Chats started by chats go {} deep at most, and you are at {}.",
                limits.max_depth,
                depth - 1
            ));
        }
        let mut running = 0u32;
        for (c, detached) in db::agents::children(db, b.id).await? {
            if !detached
                && let Some(c) = db::blocks::get(db, c).await?
                && !ended(&c)
            {
                running += 1;
            }
        }
        if running >= limits.max_running_per_chat {
            return no(format!(
                "You have {running} chats working that you started; {} is the most at once.",
                limits.max_running_per_chat
            ));
        }
        let mut alive = 0u32;
        for c in db::agents::family(db, root).await? {
            if db::blocks::get(db, c)
                .await?
                .is_some_and(|c| c.status != BlockStatus::Stopped)
            {
                alive += 1;
            }
        }
        if alive >= limits.max_per_family {
            return no(format!(
                "{alive} chats were started in this family; {} is the most.",
                limits.max_per_family
            ));
        }
        Ok(())
    }

    /// A branch name that is free, for a chat that gets a branch of its own.
    async fn free_branch(&self, p: &ProjectId, from: &str, title: &str) -> ApiResult<String> {
        let db = &self.state.db;
        let base = match slug(title) {
            s if s.is_empty() => format!("{from}-agent"),
            s => format!("{from}-{s}"),
        };
        for n in 1..200 {
            let name = if n == 1 {
                base.clone()
            } else {
                format!("{base}-{n}")
            };
            if validate_branch(&name).is_err() {
                break;
            }
            let free = self.state.repos.tip(*p, &name).await?.is_none()
                && db::branches::get(db, *p, &name).await?.is_none()
                && db::deleted::get(db, *p, &name).await?.is_none();
            if free {
                return Ok(name);
            }
        }
        Err(ApiErr::Conflict(
            "no free branch name found: give a `branch`".into(),
        ))
    }

    async fn described(&self, c: &Block) -> ApiResult<String> {
        let at = match c.target_node_id {
            Some(n) => db::nodes::get(&self.state.db, n)
                .await?
                .map_or_else(String::new, |n| format!(" on {}", n.name)),
            None => String::new(),
        };
        Ok(format!(
            "chat {} \"{}\" ({}, branch {}{at})",
            c.id,
            truncate(&c.title, 80),
            transcript::label(c.harness),
            c.branch
        ))
    }

    // ---- messages -----------------------------------------------------------------------------

    /// Writes `text` into the conversations of both chats (`from`: the one that wrote it).
    pub(super) async fn record(
        &self,
        from: &Block,
        to: &Block,
        text: &str,
        kind: AgentMessageKind,
    ) -> ApiResult<SessionEvent> {
        let payload = SessionPayload::AgentMessage {
            from: from.id,
            to: to.id,
            from_title: truncate(&from.title, 200),
            to_title: truncate(&to.title, 200),
            text: text.to_owned(),
            kind,
            steered: false,
        };
        let ev = self.append_event(to.id, payload.clone()).await?;
        self.append_event(from.id, payload).await?;
        Ok(ev)
    }

    /// What happens to a message that was recorded: it starts the chat, goes into its turn, or
    /// waits. `wake`: start an idle chat (not while its family is paused).
    pub(crate) async fn reach(
        &self,
        to: &Block,
        ev: &SessionEvent,
        wake: bool,
    ) -> ApiResult<Delivery> {
        let db = &self.state.db;
        let (b, hold) = {
            let _g = self.lock.lock().await;
            (
                self.block(to.id).await?,
                db::leases::get_hold(db, to.id).await?,
            )
        };
        let (root, _) = self.family_of(to.id).await?;
        let paused = db::agents::family_state(db, root).await?.1;
        match (b.status, hold.is_some()) {
            (
                BlockStatus::Planned
                | BlockStatus::Completed
                | BlockStatus::Failed
                | BlockStatus::Stopped,
                false,
            ) => {
                if paused || !wake {
                    return Ok(Delivery::Waits(PAUSED));
                }
                self.submit(to.id).await?;
                Ok(Delivery::Started)
            }
            (BlockStatus::NeedsApproval, false) => Ok(Delivery::Waits(AT_USER)),
            (BlockStatus::Running | BlockStatus::NeedsApproval, true) => {
                if self.try_steer(to.id, ev.id).await.unwrap_or(false) {
                    self.mark_steered(to.id, ev).await?;
                    Ok(Delivery::Steered)
                } else {
                    Ok(Delivery::Waits(AT_TURN_END))
                }
            }
            _ => Ok(Delivery::Waits(AT_START)),
        }
    }

    async fn mark_steered(&self, to: BlockId, ev: &SessionEvent) -> ApiResult<()> {
        let mut payload = ev.payload.clone();
        if let SessionPayload::AgentMessage { steered, .. } = &mut payload {
            *steered = true;
        }
        let db = &self.state.db;
        db::events::set_payload(db, to, ev.id, &payload).await?;
        if let Some(mut e) = db::events::get(db, to, ev.id).await? {
            e.payload = payload;
            self.state
                .emit_for_block(
                    to,
                    turnout_protocol::events::ServerEvent::SessionEventAppended { event: e },
                )
                .await;
        }
        Ok(())
    }

    /// The tool `message`.
    async fn tell(&self, b: Block, args: &Value) -> ApiResult<String> {
        let db = &self.state.db;
        let text = arg(args, "text").ok_or_else(|| ApiErr::BadRequest("text is missing".into()))?;
        if text.len() > MAX_MESSAGE {
            return Err(ApiErr::BadRequest(
                "the message is too long: put the details in a file in the artifacts and name it"
                    .into(),
            ));
        }
        let to = arg(args, "to").ok_or_else(|| ApiErr::BadRequest("`to` is missing".into()))?;
        let (root, _) = self.family_of(b.id).await?;
        let one = !matches!(to.as_str(), "parent" | "subagents" | "family");
        let mut targets: Vec<BlockId> = Vec::new();
        match to.as_str() {
            "parent" => match db::agents::get(db, b.id).await? {
                Some(a) => targets.push(a.parent),
                None => {
                    return Err(ApiErr::Conflict(
                        "no chat started you, so there is no parent. The user is not reached \
                         with this tool: say it in your answer"
                            .into(),
                    ));
                }
            },
            "subagents" => {
                for (c, detached) in db::agents::children(db, b.id).await? {
                    if !detached {
                        targets.push(c);
                    }
                }
            }
            "family" => {
                targets.push(root);
                targets.extend(db::agents::family(db, root).await?);
            }
            _ => targets.push(id_arg(&args["to"])?),
        }
        targets.retain(|t| *t != b.id);
        let mut seen = HashSet::new();
        targets.retain(|t| seen.insert(*t));
        if targets.is_empty() {
            return Ok("There is nobody to send it to.".into());
        }
        if targets.len() > MAX_RECIPIENTS {
            return Err(ApiErr::Conflict(format!(
                "that is {} chats; {MAX_RECIPIENTS} at most in one message",
                targets.len()
            )));
        }
        let mut out = Vec::new();
        for t in targets {
            let Some(c) = db::blocks::get(db, t).await? else {
                out.push(format!("{t}: there is no such chat"));
                continue;
            };
            if !self.may_reach(&b, &c).await? {
                out.push(format!("{t}: there is no such chat in this project"));
                continue;
            }
            if finished(&c) {
                let why = format!(
                    "\"{}\" ({t}) was a one-shot subagent and is finished, so it can't be written \
                     to. `spawn` a new chat for more work (with `persistent: true` if you want to \
                     talk to it afterwards)",
                    c.title
                );
                if one {
                    return Err(ApiErr::Conflict(why));
                }
                if to != "family" {
                    out.push(why);
                }
                continue;
            }
            if self.said_recently(&b, &c, &text).await? {
                out.push(format!(
                    "\"{}\": the same message was sent a moment ago",
                    c.title
                ));
                continue;
            }
            if !self.count_turn(root).await? {
                return Err(Self::paused_error());
            }
            let ev = self
                .record(&b, &c, &text, AgentMessageKind::Message)
                .await?;
            let how = self.reach(&c, &ev, true).await?;
            out.push(format!("\"{}\" ({t}): {}", c.title, how.says()));
        }
        Ok(out.join("\n"))
    }

    async fn said_recently(&self, from: &Block, to: &Block, text: &str) -> ApiResult<bool> {
        let now = now_ms();
        let sent = db::events::list_of_type(
            &self.state.db,
            to.id,
            turnout_protocol::model::SessionEventType::AgentMessage,
        )
        .await?;
        Ok(sent.iter().rev().take(20).any(|e| {
            now - e.created_at < REPEAT_MS
                && matches!(&e.payload, SessionPayload::AgentMessage { from: f, text: t, .. }
                    if *f == from.id && t == text)
        }))
    }

    // ---- reports and wait ---------------------------------------------------------------------

    /// What a chat that was started by another says it did: what it said with `report`, or its
    /// last answer.
    async fn answer_of(&self, c: &Block, report: Option<String>) -> ApiResult<String> {
        if let Some(r) = report.filter(|r| !r.trim().is_empty()) {
            return Ok(truncate(r.trim(), ANSWER * 2));
        }
        let db = &self.state.db;
        let events = db::events::conversation(db, c.id).await?;
        // What it said since the last message it was given.
        let at = events
            .iter()
            .rposition(super::transcript::is_message)
            .unwrap_or(0);
        let said: Vec<&str> = events[at..]
            .iter()
            .filter_map(|e| match &e.payload {
                SessionPayload::AgentMsg { text, .. } if !text.trim().is_empty() => {
                    Some(text.trim())
                }
                _ => None,
            })
            .collect();
        let text = said.join("\n\n");
        Ok(match text.is_empty() {
            true => "(it said nothing)".into(),
            false => tail_of(&text, ANSWER),
        })
    }

    async fn report_text(
        &self,
        c: &Block,
        how: Ended,
        report: Option<String>,
    ) -> ApiResult<String> {
        let at = match c.target_node_id {
            Some(n) => db::nodes::get(&self.state.db, n)
                .await?
                .map_or_else(String::new, |n| format!(" on {}", n.name)),
            None => String::new(),
        };
        let what = match how {
            Ended::Finished => "finished its turn",
            Ended::Failed => "failed",
            Ended::NeedsUser => "is waiting for the user",
            Ended::Stopped => "was stopped",
        };
        let mut s = format!(
            "\"{}\" ({}) {what}. Branch {}{at}; {} files changed, +{} -{}.",
            truncate(&c.title, 100),
            c.id,
            c.branch,
            c.files_changed,
            c.lines_added,
            c.lines_deleted
        );
        if how != Ended::Stopped {
            s.push_str("\n\n");
            s.push_str(&self.answer_of(c, report).await?);
        }
        let one_shot = db::agents::get(&self.state.db, c.id)
            .await?
            .is_some_and(|a| a.one_shot());
        s.push_str(&match one_shot && how != Ended::NeedsUser {
            true => format!(
                "\n\n(`read` with chat {} shows more. It was one-shot and is finished: `spawn` a \
                 new chat for more.)",
                c.id
            ),
            false => format!(
                "\n\n(`read` with chat {} shows more; `message` goes on with it.)",
                c.id
            ),
        });
        Ok(s)
    }

    /// The tool `report`.
    async fn set_report(&self, b: Block, args: &Value) -> ApiResult<String> {
        let text = arg(args, "text").ok_or_else(|| ApiErr::BadRequest("text is missing".into()))?;
        if db::agents::get(&self.state.db, b.id).await?.is_none() {
            return Err(ApiErr::Conflict(
                "no chat started you, so nobody gets a report: say it in your answer".into(),
            ));
        }
        db::agents::set_report(&self.state.db, b.id, Some(&text)).await?;
        Ok("Noted. It is sent when you end your turn.".into())
    }

    /// The turn of a chat is over (or it was stopped): tell the chat that started it.
    pub(super) async fn child_ended(&self, id: BlockId, how: Ended) -> ApiResult<()> {
        let db = &self.state.db;
        let Some(a) = db::agents::get(db, id).await?.filter(|a| !a.detached) else {
            return Ok(());
        };
        let Some(c) = db::blocks::get(db, id).await? else {
            return Ok(());
        };
        let mut text = self.report_text(&c, how, a.report.clone()).await?;
        if how != Ended::NeedsUser {
            text.push_str(&self.branch_note(&a, &c).await?);
        }
        db::agents::set_report(db, id, None).await?;
        let kind = match how {
            Ended::Stopped => AgentMessageKind::Notice,
            _ => AgentMessageKind::Report,
        };
        db::agents::hold_report(db, a.parent, id, kind, &text, now_ms()).await?;
        self.flush_reports(a.parent).await?;
        if a.made_branch.is_some() && how != Ended::NeedsUser {
            self.tidy_soon(id);
        }
        Ok(())
    }

    /// After a turn of `id` ended: its report goes to whoever started it, and what it was
    /// waiting for may have come.
    pub(super) async fn turn_ended(&self, id: BlockId) -> ApiResult<()> {
        let Some(b) = db::blocks::get(&self.state.db, id).await? else {
            return Ok(());
        };
        let how = match b.status {
            BlockStatus::Completed => Ended::Finished,
            BlockStatus::Failed => Ended::Failed,
            BlockStatus::NeedsApproval if b.work.is_none() => Ended::NeedsUser,
            _ => return Ok(()),
        };
        self.child_ended(id, how).await?;
        self.flush_reports(id).await
    }

    /// Reports that are held for `parent` become messages when it is idle and waits for nobody
    /// who is still at work: all together, and the chat is started once.
    pub(super) async fn flush_reports(&self, parent: BlockId) -> ApiResult<()> {
        let db = &self.state.db;
        let held = db::agents::held(db, parent).await?;
        if held.is_empty() {
            return Ok(());
        }
        let Some(p) = db::blocks::get(db, parent).await? else {
            return Ok(());
        };
        if p.work.is_some()
            || !matches!(
                p.status,
                BlockStatus::Completed
                    | BlockStatus::Failed
                    | BlockStatus::Stopped
                    | BlockStatus::NeedsApproval
            )
        {
            return Ok(()); // at its next turn end, or `wait` takes them
        }
        let mut waiting: HashSet<BlockId> = HashSet::new();
        for w in db::agents::open_waits(db, parent).await? {
            let mut done = Vec::new();
            for c in &w.children {
                done.push(db::blocks::get(db, *c).await?.is_none_or(|c| ended(&c)));
            }
            let satisfied = match w.any_of {
                true => done.iter().any(|d| *d),
                false => done.iter().all(|d| *d),
            };
            if satisfied {
                db::agents::fire_wait(db, &w.id, now_ms()).await?;
            } else {
                waiting.extend(w.children);
            }
        }
        let mut last = None;
        for h in held {
            let (child, text, kind) = (h.child, h.text, h.kind);
            if waiting.contains(&child) {
                continue;
            }
            let Some(c) = db::blocks::get(db, child).await? else {
                db::agents::drop_held(db, parent, child).await?;
                continue;
            };
            // Counted, but a report is never refused: the family stops starting turns instead.
            let (root, _) = self.family_of(child).await?;
            self.count_turn(root).await?;
            last = Some(self.record(&c, &p, &text, kind).await?);
            db::agents::drop_held(db, parent, child).await?;
        }
        if let Some(ev) = last {
            // Not for a chat that is waiting for the user: it gets them afterwards.
            let wake = p.status == BlockStatus::Completed;
            self.reach(&p, &ev, wake).await?;
            self.emit_block(parent).await;
        }
        Ok(())
    }

    /// The tool `wait`.
    async fn wait(&self, b: Block, args: &Value) -> ApiResult<String> {
        let db = &self.state.db;
        let any = args["any"] == true;
        let mut kids: Vec<BlockId> = Vec::new();
        match args["chats"].as_array() {
            Some(ids) if !ids.is_empty() => {
                for v in ids {
                    let c = id_arg(v)?;
                    if db::agents::get(db, c)
                        .await?
                        .is_none_or(|a| a.parent != b.id)
                    {
                        return Err(ApiErr::Conflict(format!(
                            "{c} is not a chat you started: `wait` only waits for those"
                        )));
                    }
                    kids.push(c);
                }
            }
            _ => {
                let held: HashSet<BlockId> = db::agents::held(db, b.id)
                    .await?
                    .into_iter()
                    .map(|h| h.child)
                    .collect();
                for (c, detached) in db::agents::children(db, b.id).await? {
                    if detached {
                        continue;
                    }
                    let working = db::blocks::get(db, c).await?.is_some_and(|c| !ended(&c));
                    if working || held.contains(&c) {
                        kids.push(c);
                    }
                }
            }
        }
        if kids.is_empty() {
            return Ok("You have no subagents that are working.".into());
        }
        let wait_id = SessionEventId::new().to_string();
        db::agents::replace_wait(db, &wait_id, b.id, &kids, any, now_ms()).await?;
        let limit = Duration::from_millis(self.agent_wait_ms.load(Ordering::Relaxed));
        let started = tokio::time::Instant::now();
        loop {
            let mut done = Vec::new();
            for c in &kids {
                done.push(db::blocks::get(db, *c).await?.is_none_or(|c| ended(&c)));
            }
            let satisfied = match any {
                true => done.iter().any(|d| *d),
                false => done.iter().all(|d| *d),
            };
            if satisfied || started.elapsed() >= limit {
                return self.waited(&b, &wait_id, &kids, any).await;
            }
            tokio::time::sleep(POLL).await;
        }
    }

    /// The answer of `wait`: what those that are done say. What is left is waited for later.
    async fn waited(
        &self,
        b: &Block,
        wait_id: &str,
        kids: &[BlockId],
        any: bool,
    ) -> ApiResult<String> {
        let db = &self.state.db;
        let held = db::agents::held(db, b.id).await?;
        let (mut done, mut working) = (Vec::new(), Vec::new());
        for c in kids {
            match db::blocks::get(db, *c).await? {
                Some(c) if !ended(&c) => working.push(c),
                Some(c) => done.push(c),
                None => {}
            }
        }
        let mut out = String::new();
        for c in &done {
            // What was held for the end of the turn is told now, so not again.
            let text = match held.iter().find(|h| h.child == c.id) {
                Some(h) => h.text.clone(),
                None => {
                    let how = match c.status {
                        BlockStatus::Failed => Ended::Failed,
                        BlockStatus::Stopped => Ended::Stopped,
                        BlockStatus::NeedsApproval => Ended::NeedsUser,
                        _ => Ended::Finished,
                    };
                    let report = db::agents::get(db, c.id).await?.and_then(|a| a.report);
                    self.report_text(c, how, report).await?
                }
            };
            db::agents::drop_held(db, b.id, c.id).await?;
            out.push_str(&text);
            out.push_str("\n\n---\n\n");
        }
        if working.is_empty() || (any && !done.is_empty()) {
            db::agents::fire_wait(db, wait_id, now_ms()).await?;
            if !working.is_empty() {
                out.push_str(&format!(
                    "Still working: {}.",
                    working
                        .iter()
                        .map(|c| format!("\"{}\" ({})", c.title, c.id))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        } else {
            // The rest is waited for without this call.
            let rest: Vec<BlockId> = working.iter().map(|c| c.id).collect();
            db::agents::replace_wait(db, wait_id, b.id, &rest, any, now_ms()).await?;
            out.push_str(&format!(
                "Still working: {}.\n\nEnd your turn now. You will be woken once, with everything \
                 they say, when they are done; there is nothing to poll.",
                working
                    .iter()
                    .map(|c| format!("\"{}\" ({})", c.title, c.id))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        Ok(out.trim_end_matches("\n\n---\n\n").to_owned())
    }

    // ---- looking ------------------------------------------------------------------------------

    async fn started_by_text(&self, c: &Block) -> ApiResult<String> {
        Ok(match db::agents::get(&self.state.db, c.id).await? {
            None => "the user".into(),
            Some(a) => {
                let p = db::blocks::get(&self.state.db, a.parent).await?;
                let name = p.map_or_else(
                    || a.parent.to_string(),
                    |p| format!("\"{}\" ({})", p.title, p.id),
                );
                format!(
                    "the chat {name}{}",
                    if a.detached { " (detached)" } else { "" }
                )
            }
        })
    }

    async fn find(&self, from: &Block, id: BlockId) -> ApiResult<Block> {
        let c = db::blocks::get(&self.state.db, id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("chat {id}")))?;
        if !self.may_reach(from, &c).await? {
            return Err(ApiErr::NotFound(format!("chat {id}")));
        }
        Ok(c)
    }

    /// The tool `read`.
    async fn read_chat(&self, b: Block, args: &Value) -> ApiResult<String> {
        let db = &self.state.db;
        let c = self.find(&b, id_arg(&args["chat"])?).await?;
        let node = match db::leases::get_hold(db, c.id)
            .await?
            .map(|h| h.node_id)
            .or(c.target_node_id)
        {
            Some(n) => db::nodes::get(db, n)
                .await?
                .map_or_else(String::new, |n| format!(" on {}", n.name)),
            None => String::new(),
        };
        let mut s = format!(
            "Chat \"{}\" ({})\nState: {}\nStarted by: {}\nBranch: {}{node}\nAgent: {}; access {}\nChanges: {} files, +{} -{}\n",
            c.title,
            c.id,
            state_word(&c),
            self.started_by_text(&c).await?,
            c.branch,
            transcript::label(c.harness),
            c.permission_mode,
            c.files_changed,
            c.lines_added,
            c.lines_deleted
        );
        let subs = db::agents::children(db, c.id).await?;
        if !subs.is_empty() {
            s.push_str("Started: ");
            let mut parts = Vec::new();
            for (k, _) in subs {
                if let Some(k) = db::blocks::get(db, k).await? {
                    parts.push(format!("\"{}\" ({}, {})", k.title, k.id, state_word(&k)));
                }
            }
            s.push_str(&parts.join("; "));
            s.push('\n');
        }
        let report = db::agents::get(db, c.id).await?.and_then(|a| a.report);
        s.push_str("\nLast answer:\n");
        s.push_str(&self.answer_of(&c, report).await?);
        if args["full"] == true {
            let events = db::events::conversation(db, c.id).await?;
            let pins = db::pins::list(db, c.id).await?.into_iter().collect();
            s.push_str("\n\nConversation:\n\n");
            s.push_str(&transcript::digest(&events, &pins));
        }
        Ok(s)
    }

    /// The tool `chats`.
    async fn list_chats(&self, b: Block, args: &Value) -> ApiResult<String> {
        let db = &self.state.db;
        let filter = arg(args, "filter").map(|f| f.to_lowercase());
        let mut lines = Vec::new();
        let mut more = 0;
        for c in db::blocks::list_for_project(db, b.project_id).await? {
            if c.id == b.id || !self.may_reach(&b, &c).await? {
                continue;
            }
            let by = db::agents::get(db, c.id).await?;
            let keep = match filter.as_deref() {
                None => true,
                Some("mine") => by.as_ref().is_some_and(|a| a.parent == b.id),
                Some("running") => !ended(&c),
                Some(f) => {
                    c.title.to_lowercase().contains(f) || c.branch.to_lowercase().contains(f)
                }
            };
            if !keep {
                continue;
            }
            if lines.len() >= LISTED {
                more += 1;
                continue;
            }
            let node = match db::leases::get_hold(db, c.id)
                .await?
                .map(|h| h.node_id)
                .or(c.target_node_id)
            {
                Some(n) => db::nodes::get(db, n)
                    .await?
                    .map_or_else(String::new, |n| format!(" on {}", n.name)),
                None => String::new(),
            };
            let who = match &by {
                None => "the user".to_owned(),
                Some(a) => format!(
                    "chat {}{}",
                    a.parent,
                    if a.detached { " (detached)" } else { "" }
                ),
            };
            lines.push(format!(
                "- {} \"{}\": {}; branch {}{node}; {}; started by {who}",
                c.id,
                truncate(&c.title, 80),
                state_word(&c),
                c.branch,
                transcript::label(c.harness)
            ));
        }
        if lines.is_empty() {
            return Ok("There are no such chats.".into());
        }
        if more > 0 {
            lines.push(format!("- and {more} more: narrow it down with `filter`"));
        }
        Ok(lines.join("\n"))
    }

    /// The tool `stop`.
    async fn stop_chat(&self, b: Block, args: &Value) -> ApiResult<String> {
        let id = id_arg(&args["chat"])?;
        if id == b.id || !self.descends(id, b.id).await? {
            return Err(ApiErr::Conflict(
                "you can only stop chats that you started, or that they started".into(),
            ));
        }
        let c = self.block(id).await?;
        if c.status.is_terminal() {
            return Ok(format!("\"{}\" is {} already.", c.title, state_word(&c)));
        }
        self.cancel_with(id, false).await?;
        Ok(format!(
            "Stopped \"{}\" and what it started. Its work stays on branch {}.",
            c.title, c.branch
        ))
    }

    // ---- stopping -----------------------------------------------------------------------------

    /// The chat was stopped: so are the subagents it started, and what it waited for is moot.
    pub(super) async fn stop_below(&self, id: BlockId) -> ApiResult<()> {
        let db = &self.state.db;
        db::agents::clear_waits(db, id).await?;
        for (c, detached) in db::agents::children(db, id).await? {
            if detached {
                continue;
            }
            if let Some(k) = db::blocks::get(db, c).await?
                && !k.status.is_terminal()
            {
                // The chats that were stopped have nobody left to tell.
                let _ = Box::pin(self.cancel_with(c, false)).await;
            }
        }
        Ok(())
    }

    // ---- what `status` says -----------------------------------------------------------------

    /// For `status`: who started this chat, what it started, and what is left of the limits.
    pub(super) async fn family_text(&self, b: &Block) -> ApiResult<String> {
        let db = &self.state.db;
        let limits = settings::agent_limits(&self.state).await;
        let (root, depth) = self.family_of(b.id).await?;
        let mut s = String::from("\nChats started by chats:\n");
        match db::agents::get(db, b.id).await? {
            Some(a) => {
                let p = self.block(a.parent).await?;
                s.push_str(&format!(
                    "- You were started by the chat \"{}\" ({}){}. Your last answer comes back to it \
                     as your report; `message` with to \"parent\" talks to it.{}\n",
                    p.title,
                    p.id,
                    if a.detached { ", as a chat of its own: nothing comes back to it by itself" } else { "" },
                    if a.one_shot() { " You are one-shot: once this turn ends you are finished." } else { "" }
                ));
            }
            None => s.push_str("- The user started you.\n"),
        }
        for (c, detached) in db::agents::children(db, b.id).await? {
            if let Some(c) = db::blocks::get(db, c).await? {
                s.push_str(&format!(
                    "- You started {} \"{}\": {}{}\n",
                    c.id,
                    truncate(&c.title, 60),
                    state_word(&c),
                    if detached { " (detached)" } else { "" }
                ));
            }
        }
        let (turns, paused) = db::agents::family_state(db, root).await?;
        let mut alive = 0;
        for c in db::agents::family(db, root).await? {
            if db::blocks::get(db, c)
                .await?
                .is_some_and(|c| c.status != BlockStatus::Stopped)
            {
                alive += 1;
            }
        }
        s.push_str(&format!(
            "- Left: {} levels deeper, {} more working at once, {} more chats in the family, {} \
             more turns started by agents before the user has to say go on{}.\n",
            limits.max_depth.saturating_sub(depth),
            limits
                .max_running_per_chat
                .saturating_sub(self.running_kids(b.id).await?),
            limits.max_per_family.saturating_sub(alive),
            limits.max_agent_turns.saturating_sub(turns),
            if paused {
                " (the family is paused)"
            } else {
                ""
            }
        ));
        Ok(s)
    }

    async fn running_kids(&self, id: BlockId) -> ApiResult<u32> {
        let mut n = 0;
        for (c, detached) in db::agents::children(&self.state.db, id).await? {
            if !detached
                && db::blocks::get(&self.state.db, c)
                    .await?
                    .is_some_and(|c| !ended(&c))
            {
                n += 1;
            }
        }
        Ok(n)
    }
}

/// The end of a long answer is what counts.
fn tail_of(s: &str, max: usize) -> String {
    let n = s.chars().count();
    match n <= max {
        true => s.to_owned(),
        false => format!("[…] {}", s.chars().skip(n - max).collect::<String>()),
    }
}
