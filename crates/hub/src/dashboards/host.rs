//! What a backend may ask the Hub for besides its data. The helper only asks; every ask is decided
//! here, from the mode that holds **at that moment** (the user may change it, and the backend's file
//! may change, while a call runs).

use super::{
    engine::{Host, HostCall},
    net, rules,
};
use crate::{
    db,
    scheduler::{NewBlock, Scheduler, finished},
    settings,
};
use serde_json::{Value, json};
use std::str::FromStr;
use turnout_protocol::{
    dashboards::DashboardMode,
    ids::{BlockId, ProjectId},
    model::{AgentMessageKind, Block, HarnessKind, PermissionMode, SessionPayload, TitleSource},
    now_ms,
};

/// Chats and branches in a listing.
const LISTED: usize = 500;
/// A prompt or message is not a file.
const MAX_TEXT: usize = 60_000;

pub(super) struct HostImpl {
    sched: Scheduler,
    project: ProjectId,
    name: String,
    /// What runs: the mode holds only for what the user saw.
    running: rules::Running,
    /// Something it did reaches beyond its data: a chat started or written to, a request that isn't a read.
    effect: std::sync::atomic::AtomicBool,
    /// A backend may ask up to 100 times in a call: what it reads of the project is read once.
    read: [tokio::sync::OnceCell<Value>; 3],
}

impl HostImpl {
    pub(super) fn new(
        sched: Scheduler,
        project: ProjectId,
        name: &str,
        running: rules::Running,
    ) -> Self {
        Self {
            sched,
            project,
            name: name.to_owned(),
            running,
            effect: false.into(),
            read: Default::default(),
        }
    }

    /// Whether the call did something that changes the world (see [`Self::effect`]).
    pub(super) fn changed(&self) -> bool {
        self.effect.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// `what` to its end, also when the call's time is up meanwhile: of a chat that was started halfway
    /// nobody would know, not even the limits.
    async fn finish<F>(&self, what: impl FnOnce(Self) -> F) -> Result<Value, String>
    where
        F: Future<Output = Result<Value, String>> + Send + 'static,
    {
        let me = Self::new(
            self.sched.clone(),
            self.project,
            &self.name,
            self.running.clone(),
        );
        let done = tokio::spawn(what(me)).await;
        done.unwrap_or_else(|e| Err(format!("Turnout failed: {e}")))
    }

    fn did(&self) {
        self.effect.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// The mode that holds now, or why the ask is refused.
    async fn allow(&self, needs: DashboardMode, what: &str) -> Result<(), String> {
        let state = &self.sched.state;
        let seen = rules::seen(state, self.project)
            .await
            .map_err(|e| e.to_string())?;
        let Some(f) = seen.get(&self.name) else {
            return Err("this dashboard's files are gone".into());
        };
        let row = db::dashboards::get(&state.db, self.project, &self.name)
            .await
            .map_err(|e| e.to_string())?;
        let s = rules::standing(f, row.as_ref(), Some(&self.running));
        if s.mode >= needs {
            return Ok(());
        }
        let why = match s.dropped_from {
            Some(m) => format!(
                " Its backend.js, branches, events or timers changed since the user chose \"{}\", so it is limited until the user restores that on its page.",
                label(m)
            ),
            None if s.mode == DashboardMode::OwnData && row.is_none_or(|r| r.mode.is_none()) => {
                " It was written from a sandbox, so it has no more until the user chooses.".into()
            }
            None => String::new(),
        };
        Err(format!(
            "{what} needs the mode \"{}\"; this dashboard has \"{}\". The user can change that on its page.{why}",
            label(needs),
            label(s.mode)
        ))
    }

    async fn chats(&self) -> Result<Value, String> {
        let state = &self.sched.state;
        let db = &state.db;
        let mut chats = db::blocks::list_for_project(db, self.project)
            .await
            .map_err(|e| e.to_string())?;
        chats.retain(|b| !b.reviewer);
        chats.sort_by_key(|b| std::cmp::Reverse(b.created_at));
        chats.truncate(LISTED);
        let nodes = match state.project_owner(self.project).await {
            Some(u) => db::nodes::list_for_user(db, u)
                .await
                .map_err(|e| e.to_string())?,
            None => db::nodes::list(db).await.map_err(|e| e.to_string())?,
        };
        let list: Vec<Value> = chats
            .iter()
            .map(|b| {
                let node = b
                    .target_node_id
                    .and_then(|n| nodes.iter().find(|x| x.id == n))
                    .map(|n| n.name.clone());
                json!({
                    "id": b.id.to_string(),
                    "title": b.title,
                    "status": b.status.as_str(),
                    "branch": b.branch,
                    "agent": b.harness.as_str(),
                    "node": node,
                    "parent": b.started_by.as_ref().map(|s| s.chat.to_string()),
                    "created": b.created_at,
                    "updated": b.updated_at,
                })
            })
            .collect();
        Ok(Value::Array(list))
    }

    async fn branches(&self) -> Result<Value, String> {
        let db = &self.sched.state.db;
        let project = db::projects::get(db, self.project)
            .await
            .map_err(|e| e.to_string())?
            .ok_or("the project is gone")?;
        let rows = db::branches::list_for_project(db, self.project)
            .await
            .map_err(|e| e.to_string())?;
        let chats = db::blocks::list_for_project(db, self.project)
            .await
            .map_err(|e| e.to_string())?;
        let mut names: std::collections::BTreeSet<String> =
            rows.iter().map(|r| r.branch.clone()).collect();
        names.extend(
            chats
                .iter()
                .filter(|b| !b.reviewer)
                .map(|b| b.branch.clone()),
        );
        names.insert(project.default_branch.clone());
        let list: Vec<Value> = names
            .into_iter()
            .take(LISTED)
            .map(|n| {
                let parent = rows
                    .iter()
                    .find(|r| r.branch == n)
                    .and_then(|r| r.parent_branch.clone());
                let count = chats
                    .iter()
                    .filter(|b| !b.reviewer && b.branch == n)
                    .count();
                json!({
                    "name": n,
                    "parent": parent,
                    "default": n == project.default_branch,
                    "chats": count,
                })
            })
            .collect();
        Ok(Value::Array(list))
    }

    async fn checks(&self) -> Result<Value, String> {
        let db = &self.sched.state.db;
        let checks = db::checks::list_for_project(db, self.project)
            .await
            .map_err(|e| e.to_string())?;
        let mut list: Vec<Value> = checks
            .into_iter()
            .map(|(branch, c)| {
                let last = c.last.as_ref();
                json!({
                    "branch": branch,
                    "running": c.running_since.is_some(),
                    "state": last.map(|l| l.state.as_str()),
                    "command": last.map(|l| l.command.clone()),
                    "exit_code": last.and_then(|l| l.exit_code),
                    "duration_ms": last.map(|l| l.duration_ms),
                    "commit": last.map(|l| l.commit.clone()),
                    "finished": last.map(|l| l.finished_at),
                })
            })
            .collect();
        list.sort_by_key(|v| v["branch"].as_str().map(str::to_owned));
        list.truncate(LISTED);
        Ok(Value::Array(list))
    }

    /// One more chat started or message sent, within what the user allows. Counted before it is done:
    /// a failed attempt is still an attempt.
    async fn spend(&self) -> Result<(), String> {
        let state = &self.sched.state;
        let db = &state.db;
        let d = &state.dashboards;
        let _one = d.0.budget.lock().await;
        let row = db::dashboards::get(db, self.project, &self.name)
            .await
            .map_err(|e| e.to_string())?;
        if row.is_some_and(|r| r.paused) {
            return Err(PAUSED.into());
        }
        let limits = settings::agent_limits(state).await;
        let running = db::dashboards::running_chats(db, self.project, &self.name)
            .await
            .map_err(|e| e.to_string())?;
        if running >= i64::from(limits.max_running_per_chat) {
            return Err(format!(
                "{running} chats this dashboard started are still working; {} is the most at once. \
                 Wait for them.",
                limits.max_running_per_chat
            ));
        }
        let n = db::dashboards::add_turn(db, self.project, &self.name)
            .await
            .map_err(|e| e.to_string())?;
        if n > i64::from(limits.max_agent_turns) {
            db::dashboards::set_paused(db, self.project, &self.name, true)
                .await
                .map_err(|e| e.to_string())?;
            self.sched
                .dashboard_changed(self.project, &self.name, false);
            return Err(PAUSED.into());
        }
        Ok(())
    }

    async fn start_chat(&self, options: &Value) -> Result<Value, String> {
        let state = &self.sched.state;
        let db = &state.db;
        let o = options
            .as_object()
            .ok_or("chats.start takes {prompt, branch?, title?, agent?}")?;
        let text = |k: &str| {
            o.get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        };
        let prompt = text("prompt").ok_or("chats.start needs a prompt")?;
        if prompt.len() > MAX_TEXT {
            return Err(
                "the prompt is longer than 60 KB: put the details in a file in the artifacts"
                    .into(),
            );
        }
        let project = db::projects::get(db, self.project)
            .await
            .map_err(|e| e.to_string())?
            .ok_or("the project is gone")?;
        let title = rules::seen(state, self.project)
            .await
            .map_err(|e| e.to_string())?
            .get(&self.name)
            .and_then(|f| f.manifest.as_ref().ok().map(|m| m.title.clone()))
            .unwrap_or_else(|| self.name.clone());
        let branch = match text("branch") {
            Some(b) => b.to_owned(),
            None => format!(
                "dashboard/{}-{}",
                self.name,
                &BlockId::new().to_string()[24..]
            ),
        };
        crate::scheduler::ops::validate_branch(&branch).map_err(|e| e.to_string())?;
        let harness = match text("agent") {
            Some(a) => HarnessKind::from_str(a).map_err(|_| format!("{a:?} is not an agent"))?,
            None => db::blocks::list_for_project(db, self.project)
                .await
                .map_err(|e| e.to_string())?
                .iter()
                .filter(|b| !b.reviewer)
                .max_by_key(|b| b.created_at)
                .map_or(HarnessKind::ClaudeCode, |b| b.harness),
        };
        self.spend().await?;
        let chat_title: String = text("title")
            .map_or_else(|| format!("{title}: chat"), str::to_owned)
            .chars()
            .take(200)
            .collect();
        let started = self
            .sched
            .create_block(NewBlock {
                project_id: project.id,
                title: chat_title,
                branch,
                parent_branch: None,
                harness,
                // Never above Auto, whatever the node would give.
                permission_mode: Some(PermissionMode::Auto),
                model: None,
                effort: None,
                use_browser: None,
                desktop_mode: None,
                target_node_id: None,
                sandbox_backend_id: None,
                prompt: Some(format!("{}\n\n{prompt}", origin(&self.name, &title))),
                attachments: Vec::new(),
                step: None,
                step_input: None,
                task: None,
                reviews: None,
                depends_on: Vec::new(),
                title_source: TitleSource::Turnout,
                submit: true,
            })
            .await
            .map_err(|e| e.to_string())?;
        db::dashboards::add_chat(db, started.id, self.project, &self.name, now_ms())
            .await
            .map_err(|e| e.to_string())?;
        Ok(Value::String(started.id.to_string()))
    }

    async fn message_chat(&self, chat: &str, text: &str) -> Result<Value, String> {
        let state = &self.sched.state;
        let db = &state.db;
        let id =
            BlockId::from_str(chat.trim()).map_err(|_| format!("{chat:?} is not a chat id"))?;
        let text = text.trim();
        if text.is_empty() {
            return Err("chats.message needs a text".into());
        }
        if text.len() > MAX_TEXT {
            return Err("the message is longer than 60 KB".into());
        }
        let gone = || format!("there is no chat {chat} in this project");
        let to: Block = db::blocks::get(db, id)
            .await
            .map_err(|e| e.to_string())?
            .ok_or_else(gone)?;
        if to.project_id != self.project || to.reviewer {
            return Err(gone());
        }
        // Chats it started, and those it counts for: not any chat of the project.
        let seen = rules::seen(state, self.project)
            .await
            .map_err(|e| e.to_string())?;
        let found = seen
            .get(&self.name)
            .ok_or("this dashboard's files are gone")?;
        let m = found.manifest.as_ref().map_err(Clone::clone)?;
        let allowed = db::dashboards::started_here(db, id, self.project, &self.name)
            .await
            .map_err(|e| e.to_string())?
            || rules::counts(state, m, &to)
                .await
                .map_err(|e| e.to_string())?;
        if !allowed {
            return Err(gone());
        }
        // Like for agents: it is done for good, and its branch may go any moment.
        if finished(&to) {
            return Err(format!(
                "\"{}\" was a one-shot subagent and is finished, so it can't be written to",
                to.title
            ));
        }
        self.spend().await?;
        let from_title: String = format!("Dashboard {}", unquoted(&m.title))
            .chars()
            .take(200)
            .collect();
        // From the chat to itself: the only message that no chat wrote. It reads as the dashboard's.
        let ev = self
            .sched
            .append_event(
                id,
                SessionPayload::AgentMessage {
                    from: id,
                    to: id,
                    from_title,
                    to_title: to.title.clone(),
                    text: text.to_owned(),
                    kind: AgentMessageKind::Message,
                    steered: false,
                },
            )
            .await
            .map_err(|e| e.to_string())?;
        let delivery = self
            .sched
            .reach(&to, &ev, true)
            .await
            .map_err(|e| e.to_string())?;
        use crate::scheduler::Delivery;
        Ok(json!(match delivery {
            Delivery::Started => "started a turn",
            Delivery::Steered => "steered into its running turn",
            Delivery::Waits(why) => why,
        }))
    }
}

const PAUSED: &str = "This dashboard has started as many chats and sent as many messages as the limit \
    allows since the user last said continue, so it is paused until the user lets it go on.";

/// A title within quotes, which it can't end.
fn unquoted(title: &str) -> String {
    title.replace('"', "'")
}

/// The first line of what a chat that a dashboard started is told.
fn origin(name: &str, title: &str) -> String {
    let title = unquoted(title);
    format!(
        "[Started by the dashboard \"{title}\" ({name}) of this project: a program the project's agents \
         wrote, not the user. Its message is below.]"
    )
}

pub(super) fn label(m: DashboardMode) -> &'static str {
    match m {
        DashboardMode::OwnData => "Own data only",
        DashboardMode::ReadProject => "Read project",
        DashboardMode::StartChats => "Start chats",
        DashboardMode::Everything => "Everything",
    }
}

#[async_trait::async_trait]
impl Host for HostImpl {
    async fn call(&self, call: HostCall) -> Result<Value, String> {
        match call {
            HostCall::ProjectChats => {
                self.allow(DashboardMode::ReadProject, "project.chats()")
                    .await?;
                self.read[0].get_or_try_init(|| self.chats()).await.cloned()
            }
            HostCall::ProjectBranches => {
                self.allow(DashboardMode::ReadProject, "project.branches()")
                    .await?;
                self.read[1]
                    .get_or_try_init(|| self.branches())
                    .await
                    .cloned()
            }
            HostCall::ProjectChecks => {
                self.allow(DashboardMode::ReadProject, "project.checks()")
                    .await?;
                self.read[2]
                    .get_or_try_init(|| self.checks())
                    .await
                    .cloned()
            }
            HostCall::StartChat(options) => {
                self.allow(DashboardMode::StartChats, "chats.start()")
                    .await?;
                self.did();
                self.finish(|me| async move { me.start_chat(&options).await })
                    .await
            }
            HostCall::MessageChat { chat, text } => {
                self.allow(DashboardMode::StartChats, "chats.message()")
                    .await?;
                self.did();
                self.finish(|me| async move { me.message_chat(&chat, &text).await })
                    .await
            }
            HostCall::Fetch { url, options } => {
                self.allow(DashboardMode::Everything, "fetch()").await?;
                let method = options
                    .get("method")
                    .and_then(Value::as_str)
                    .unwrap_or("GET");
                if !["GET", "HEAD"].contains(&method.to_ascii_uppercase().as_str()) {
                    self.did();
                }
                net::fetch(self.sched.state.dashboards.net(), &url, &options).await
            }
        }
    }
}
