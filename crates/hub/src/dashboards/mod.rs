//! Dashboards (`docs/Dashboards.md`, types in [`turnout_protocol::dashboards`]): pages agents make
//! for a project, with a sandboxed backend ([`engine`]) and data of their own ([`store`]).
//!
//! This module is the rules; the backend only asks and the Hub answers:
//! * [`rules`]: dashboards are found in the project's artifacts (`dashboards/<name>/`), the user's
//!   mode and *Tell chats* hold only for the files the user saw, and which chats count.
//! * [`host`]: what a backend may ask for besides its data (`project.*`, `chats.*`, `fetch`), decided
//!   again for every ask from the mode that holds at that moment.
//! * [`net`]: `fetch`, public addresses only. [`triggers`]: timers and events. [`view`]: page addresses.
//!
//! Calls of a dashboard run one at a time ([`Dashboards::enter`]); at most [`Limits::helpers`] helpers
//! run at once, everywhere. Only the authenticated user API changes mode, *Tell chats* and *continue*
//! (`api/dashboards.rs`); nothing a node sends can.

pub mod engine;
mod host;
pub mod net;
pub mod rules;
pub mod store;
mod triggers;
pub mod view;

pub use triggers::{Fired, merged};

use crate::{
    artifacts, db,
    error::{ApiErr, ApiResult},
    scheduler::Scheduler,
};
use engine::{Engine, Host, Invocation, Outcome};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use store::Store;
use tokio::sync::{OwnedMutexGuard, Semaphore};
use turnout_protocol::{
    dashboards::{
        BACKEND, CallDashboardRequest, DIR, Dashboard, DashboardInfo, DashboardLogLine,
        DashboardNote, DashboardPost, DashboardResult, DashboardViewUrl, MAX_ARGS_BYTES, RESERVED,
        UpdateDashboardRequest, valid_name,
    },
    events::ServerEvent,
    ids::{BlockId, NodeId, ProjectId},
    model::Block,
    now_ms,
};

/// Lines of log kept per dashboard, and how much text: there may be many dashboards.
const LOG_LINES: usize = 200;
const LOG_BYTES: usize = 256 * 1024;
/// Queued posts of one node that may wait here; a node keeps no more than that itself.
const MAX_QUEUED: usize = 500;
/// A queued post that finds its dashboard busy tries again this often, this many times.
const QUEUED_AGAIN: Duration = Duration::from_millis(500);
const QUEUED_TRIES: usize = 240;

/// Runs one function of a backend. [`Engine`] is the real one; tests put a fake here.
#[async_trait::async_trait]
pub trait Runner: Send + Sync {
    async fn run(
        &self,
        store: &Store,
        call: Invocation,
        host: &dyn Host,
    ) -> anyhow::Result<Outcome>;
}

#[async_trait::async_trait]
impl Runner for Engine {
    async fn run(
        &self,
        store: &Store,
        call: Invocation,
        host: &dyn Host,
    ) -> anyhow::Result<Outcome> {
        Engine::run(self, store, call, host).await
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Calls of one dashboard that may wait for the one that runs.
    pub queue: usize,
    /// Helpers running at once, all dashboards together.
    pub helpers: usize,
    /// How long a call waits for a helper to be free.
    pub helper_wait: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            queue: 16,
            helpers: 4,
            helper_wait: Duration::from_secs(10),
        }
    }
}

type Key = (ProjectId, String);

#[derive(Default)]
struct Gate {
    run: Arc<tokio::sync::Mutex<()>>,
    /// Calls that run or wait.
    inside: AtomicUsize,
}

/// A place in a dashboard's line, also while it waits: whoever goes away gives it back.
struct Place(Arc<Gate>);

impl Drop for Place {
    fn drop(&mut self) {
        self.0.inside.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A call's turn. Calls of one dashboard run one at a time.
pub struct Turn {
    _run: OwnedMutexGuard<()>,
    _place: Place,
}

struct Inner {
    dir: PathBuf,
    runner: Arc<dyn Runner>,
    net: Arc<dyn net::Net>,
    limits: Limits,
    helpers: Arc<Semaphore>,
    gates: Mutex<HashMap<Key, Arc<Gate>>>,
    logs: Mutex<HashMap<Key, VecDeque<DashboardLogLine>>>,
    errors: Mutex<HashMap<Key, String>>,
    seen: Mutex<HashMap<ProjectId, Arc<rules::Seen>>>,
    /// Posts from nodes' outboxes, each dashboard's run one after the other; it is in here while
    /// something does that.
    queued: Mutex<HashMap<Key, VecDeque<(NodeId, DashboardPost)>>>,
    /// One chat started or message sent at a time, so that the budget holds.
    budget: tokio::sync::Mutex<()>,
    events: tokio::sync::mpsc::UnboundedSender<Fired>,
    events_rx: Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<Fired>>>,
    timers: Mutex<triggers::Timers>,
}

/// The Hub's dashboards: memory only (logs, last errors, who waits); what the user decided is in
/// `hub.db`, the files are artifacts and the data is in `<hub data>/dashboards/`.
#[derive(Clone)]
pub struct Dashboards(Arc<Inner>);

impl Dashboards {
    /// The Hub: backends run in helper processes (the Hub's own program).
    pub fn new(dir: PathBuf) -> Self {
        let engine = Engine::this_program().unwrap_or_else(|e| {
            tracing::error!(error = %e, "dashboards can't find the program to run backends with");
            Engine::Process(PathBuf::new())
        });
        Self::with(
            dir,
            Arc::new(engine),
            Arc::new(net::SystemNet),
            Limits::default(),
        )
    }

    pub fn with(
        dir: PathBuf,
        runner: Arc<dyn Runner>,
        net: Arc<dyn net::Net>,
        limits: Limits,
    ) -> Self {
        let (events, rx) = tokio::sync::mpsc::unbounded_channel();
        Self(Arc::new(Inner {
            dir,
            runner,
            net,
            limits,
            helpers: Arc::new(Semaphore::new(limits.helpers)),
            gates: Default::default(),
            logs: Default::default(),
            errors: Default::default(),
            seen: Default::default(),
            queued: Default::default(),
            budget: Default::default(),
            events,
            events_rx: Mutex::new(Some(rx)),
            timers: Default::default(),
        }))
    }

    pub fn store(&self, p: ProjectId, name: &str) -> Store {
        Store {
            path: self.0.dir.join(p.to_string()).join(format!("{name}.db")),
        }
    }

    pub(crate) fn net(&self) -> &dyn net::Net {
        &*self.0.net
    }

    pub(crate) fn cached(&self, p: ProjectId, version: i64) -> Option<Arc<rules::Seen>> {
        self.last_seen(p).filter(|s| s.version == version)
    }

    /// As of some version.
    pub(crate) fn last_seen(&self, p: ProjectId) -> Option<Arc<rules::Seen>> {
        self.0.seen.lock().unwrap().get(&p).cloned()
    }

    pub(crate) fn remember(&self, p: ProjectId, s: Arc<rules::Seen>) {
        self.0.seen.lock().unwrap().insert(p, s);
    }

    /// Calls of the dashboard that run or wait.
    pub fn waiting(&self, p: ProjectId, name: &str) -> usize {
        self.0
            .gates
            .lock()
            .unwrap()
            .get(&(p, name.to_owned()))
            .map_or(0, |g| g.inside.load(Ordering::SeqCst))
    }

    /// What its data takes up on disk.
    pub async fn data_bytes(&self, p: ProjectId, name: &str) -> i64 {
        self.store(p, name).bytes().await as i64
    }

    pub fn last_error(&self, p: ProjectId, name: &str) -> Option<String> {
        self.0
            .errors
            .lock()
            .unwrap()
            .get(&(p, name.to_owned()))
            .cloned()
    }

    fn set_error(&self, p: ProjectId, name: &str, e: Option<String>) {
        let mut errors = self.0.errors.lock().unwrap();
        match e {
            Some(e) => errors.insert((p, name.to_owned()), e),
            None => errors.remove(&(p, name.to_owned())),
        };
    }

    pub fn log(&self, p: ProjectId, name: &str) -> Vec<DashboardLogLine> {
        self.0
            .logs
            .lock()
            .unwrap()
            .get(&(p, name.to_owned()))
            .map(|l| l.iter().cloned().collect())
            .unwrap_or_default()
    }

    fn add_log(&self, p: ProjectId, name: &str, lines: impl IntoIterator<Item = DashboardLogLine>) {
        let mut logs = self.0.logs.lock().unwrap();
        let log = logs.entry((p, name.to_owned())).or_default();
        for l in lines {
            if log.len() == LOG_LINES {
                log.pop_front();
            }
            log.push_back(l);
        }
        let mut bytes: usize = log.iter().map(|l| l.text.len()).sum();
        while bytes > LOG_BYTES
            && let Some(l) = log.pop_front()
        {
            bytes -= l.text.len();
        }
    }

    /// Its folder is gone: nobody can ask for these any more.
    fn forget(&self, p: ProjectId, name: &str) {
        let key = (p, name.to_owned());
        self.0.logs.lock().unwrap().remove(&key);
        self.0.errors.lock().unwrap().remove(&key);
    }

    /// Keep a post for later. `true`: nothing runs this dashboard's yet.
    fn queue(&self, key: &Key, node: NodeId, post: DashboardPost) -> ApiResult<bool> {
        let mut queued = self.0.queued.lock().unwrap();
        let of_node = queued.values().flatten().filter(|(n, _)| *n == node);
        if of_node.count() >= MAX_QUEUED {
            return Err(ApiErr::Busy(format!(
                "{MAX_QUEUED} posts of this node are waiting already"
            )));
        }
        let first = !queued.contains_key(key);
        queued
            .entry(key.clone())
            .or_default()
            .push_back((node, post));
        Ok(first)
    }

    fn next_queued(&self, key: &Key) -> Option<(NodeId, DashboardPost)> {
        let mut queued = self.0.queued.lock().unwrap();
        let next = queued.get_mut(key)?.pop_front();
        if next.is_none() {
            queued.remove(key);
        }
        next
    }

    fn say(&self, p: ProjectId, name: &str, error: bool, text: impl Into<String>) {
        let line = DashboardLogLine {
            at: now_ms(),
            error,
            text: text.into(),
        };
        self.add_log(p, name, [line]);
    }

    /// Take a place in the dashboard's line.
    pub async fn enter(&self, p: ProjectId, name: &str) -> ApiResult<Turn> {
        let gate = self
            .0
            .gates
            .lock()
            .unwrap()
            .entry((p, name.to_owned()))
            .or_default()
            .clone();
        // The one that runs and those that wait.
        let before = gate.inside.fetch_add(1, Ordering::SeqCst);
        let place = Place(gate.clone());
        if before > self.0.limits.queue {
            return Err(ApiErr::Busy(format!(
                "{name} is busy: {} calls are waiting for it already. Try again in a moment.",
                self.0.limits.queue
            )));
        }
        let run = gate.run.clone().lock_owned().await;
        Ok(Turn {
            _run: run,
            _place: place,
        })
    }

    /// One of the helpers that may run at once.
    async fn helper(&self) -> ApiResult<tokio::sync::OwnedSemaphorePermit> {
        let wait = tokio::time::timeout(
            self.0.limits.helper_wait,
            self.0.helpers.clone().acquire_owned(),
        );
        match wait.await {
            Ok(Ok(p)) => Ok(p),
            _ => Err(ApiErr::Busy(
                "Turnout is running as many dashboards as it may at once. Try again in a moment."
                    .into(),
            )),
        }
    }

    /// Tell the dashboards about something that happened ([`triggers`]).
    pub fn fire(&self, f: Fired) {
        let _ = self.0.events.send(f);
    }

    pub(crate) fn take_events(&self) -> Option<tokio::sync::mpsc::UnboundedReceiver<Fired>> {
        self.0.events_rx.lock().unwrap().take()
    }

    /// The project is gone: so are its dashboards' data.
    pub async fn drop_project(&self, p: ProjectId) {
        self.0.seen.lock().unwrap().remove(&p);
        self.0.gates.lock().unwrap().retain(|k, _| k.0 != p);
        self.0.logs.lock().unwrap().retain(|k, _| k.0 != p);
        self.0.errors.lock().unwrap().retain(|k, _| k.0 != p);
        let dir = self.0.dir.join(p.to_string());
        if let Err(e) = tokio::fs::remove_dir_all(&dir).await
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(project = %p, error = %e, "removing the data of a project's dashboards failed");
        }
    }

    /// Remove the data files of one dashboard.
    async fn remove_data(&self, p: ProjectId, name: &str) {
        if let Err(e) = self.store(p, name).delete().await {
            tracing::warn!(dashboard = name, error = %e, "removing a dashboard's data failed");
        }
    }

    pub(crate) fn dir(&self) -> &std::path::Path {
        &self.0.dir
    }
}

fn is_function(name: &str) -> bool {
    let mut c = name.chars();
    name.len() <= 64
        && c.next()
            .is_some_and(|f| f.is_ascii_alphabetic() || f == '_' || f == '$')
        && c.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

fn check_post(post: &DashboardPost) -> ApiResult<()> {
    if !valid_name(&post.name) {
        return Err(ApiErr::BadRequest(format!(
            "{:?} is not a dashboard",
            post.name
        )));
    }
    if post.id.is_empty() || post.id.len() > 100 {
        return Err(ApiErr::BadRequest("a post needs an id".into()));
    }
    if serde_json::to_vec(&post.data.0).map_or(usize::MAX, |b| b.len()) > MAX_ARGS_BYTES {
        return Err(ApiErr::BadRequest(
            "the post is longer than 256 KiB: post less, or put the details in a file in the artifacts"
                .into(),
        ));
    }
    Ok(())
}

impl Scheduler {
    fn dashboards(&self) -> &Dashboards {
        &self.state.dashboards
    }

    fn dashboard_changed(&self, p: ProjectId, name: &str, data: bool) {
        self.state.emit(ServerEvent::DashboardChanged {
            project_id: p,
            name: name.to_owned(),
            data,
        });
    }

    // ---- what chats do ---------------------------------------------------------------------

    /// `DaemonEvent::DashboardPost`: a post that waited in a node's outbox. Nobody waits for the answer
    /// (the dashboard's log has it), so it runs after the dashboard's earlier ones, and
    /// waits while it is busy.
    pub(crate) async fn dashboard_post_later(
        &self,
        node: NodeId,
        post: DashboardPost,
    ) -> ApiResult<()> {
        let chat = self.chat_of(node, post.block_id).await?;
        check_post(&post)?;
        let key = (chat.project_id, post.name.clone());
        if !self.dashboards().queue(&key, node, post)? {
            return Ok(());
        }
        let me = self.clone();
        tokio::spawn(async move {
            while let Some((node, post)) = me.dashboards().next_queued(&key) {
                for tries in 1.. {
                    match me.dashboard_post(node, post.clone()).await {
                        Err(ApiErr::Busy(_)) if tries < QUEUED_TRIES => {
                            tokio::time::sleep(QUEUED_AGAIN).await;
                        }
                        Err(e) => {
                            tracing::info!(%node, dashboard = post.name, error = %e, "a queued post failed");
                            break;
                        }
                        Ok(_) => break,
                    }
                }
            }
        });
        Ok(())
    }

    /// `DaemonRequest::DashboardPost`, and [`Self::dashboard_post_later`]: run the backend's `post`
    /// once per post id. `Err(ApiErr::Rejected)`: what the backend threw.
    ///
    /// A node is not trusted (it may be a sandbox): the chat must belong to it, the dashboard must be one
    /// of the chat's own project, and the chat must count for it. A queued post may come after its turn
    /// ended, so owning the chat is enough.
    pub async fn dashboard_post(
        &self,
        node: NodeId,
        post: DashboardPost,
    ) -> ApiResult<serde_json::Value> {
        let state = &self.state;
        let chat = self.chat_of(node, post.block_id).await?;
        check_post(&post)?;
        let data = post.data.0;
        let (found, _) = rules::for_chat(state, &chat, &post.name).await?;
        found.runnable().map_err(ApiErr::Conflict)?;
        let parent = db::agents::get(&state.db, chat.id)
            .await?
            .map(|a| a.parent.to_string());
        let from = json!({
            "chat": chat.id.to_string(),
            "title": chat.title,
            "branch": chat.branch,
            "agent": chat.harness.as_str(),
            "parent": parent,
            "at": now_ms(),
        });
        self.dashboard_run(
            chat.project_id,
            &post.name,
            "post",
            vec![data, from],
            Some(post.id),
        )
        .await
    }

    /// `DaemonRequest::DashboardInfo`.
    pub async fn dashboard_info(
        &self,
        node: NodeId,
        chat: BlockId,
        name: &str,
    ) -> ApiResult<DashboardInfo> {
        let chat = self.chat_of(node, chat).await?;
        let (found, _) = rules::for_chat(&self.state, &chat, name).await?;
        let m = found
            .manifest
            .as_ref()
            .map_err(|e| ApiErr::Conflict(e.clone()))?;
        Ok(DashboardInfo {
            name: found.name.clone(),
            title: m.title.clone(),
            description: m.description.clone(),
            prompt: m.prompt.clone(),
        })
    }

    /// The chat, if it belongs to the node that asks.
    async fn chat_of(&self, node: NodeId, id: BlockId) -> ApiResult<Block> {
        let none = || ApiErr::NotFound(format!("chat {id}"));
        let chat = db::blocks::get(&self.state.db, id)
            .await?
            .ok_or_else(none)?;
        if !self.owns_block(node, id).await? {
            tracing::warn!(%node, chat = %id, "refused a dashboard request: the chat is not on that node");
            return Err(none());
        }
        Ok(chat)
    }

    /// What this chat is told (`StartBlockSpec.dashboards`), sorted by name. Runs at every start of a
    /// chat: cheap, and never the reason a chat doesn't start.
    pub(crate) async fn dashboard_notes(&self, chat: &Block) -> ApiResult<Vec<DashboardNote>> {
        match self.notes_for(chat).await {
            Ok(n) => Ok(n),
            Err(e) => {
                tracing::warn!(chat = %chat.id, error = %e, "dashboards were left out of a chat's start");
                Ok(Vec::new())
            }
        }
    }

    async fn notes_for(&self, chat: &Block) -> ApiResult<Vec<DashboardNote>> {
        if chat.reviewer {
            return Ok(Vec::new());
        }
        let state = &self.state;
        let seen = rules::seen(state, chat.project_id).await?;
        if seen.items.is_empty() {
            return Ok(Vec::new());
        }
        let rows = db::dashboards::list(&state.db, chat.project_id).await?;
        let mut notes = Vec::new();
        for f in seen.items.values() {
            let Ok(m) = &f.manifest else { continue };
            let row = rows.iter().find(|r| r.name == f.name);
            if rules::standing(f, row, None).tell && rules::counts(state, m, chat).await? {
                notes.push(DashboardNote {
                    name: f.name.clone(),
                    description: m.description.clone(),
                });
            }
        }
        Ok(notes)
    }

    // ---- running a backend -----------------------------------------------------------------

    /// Run `function` of the dashboard's backend. `Err(Rejected)`: what the backend threw.
    pub(crate) async fn dashboard_run(
        &self,
        p: ProjectId,
        name: &str,
        function: &str,
        args: Vec<Value>,
        once: Option<String>,
    ) -> ApiResult<Value> {
        Ok(self.dashboard_ran(p, name, function, args, once).await?.0)
    }

    /// [`Self::dashboard_run`], and whether the call changed anything: its data, or beyond (chats it
    /// started or wrote to, requests that are not reads).
    pub(crate) async fn dashboard_ran(
        &self,
        p: ProjectId,
        name: &str,
        function: &str,
        args: Vec<Value>,
        once: Option<String>,
    ) -> ApiResult<(Value, bool)> {
        let d = self.dashboards();
        let runnable = async || {
            let found = self.dashboard_found(p, name).await?;
            found.runnable().map(|_| ()).map_err(ApiErr::Conflict)
        };
        runnable().await?;
        let _turn = d.enter(p, name).await?;
        let _helper = d.helper().await?;
        // The files as they are now, not as they were when the wait began; and only those that run are
        // in memory.
        runnable().await?;
        let (backend, bytes) =
            artifacts::read(&self.state, p, &format!("{DIR}/{name}/{BACKEND}")).await?;
        let source = String::from_utf8(bytes)
            .map_err(|_| ApiErr::Conflict(format!("{BACKEND} is not text")))?;
        let store = d.store(p, name);
        if let Some(dir) = store.path.parent() {
            tokio::fs::create_dir_all(dir)
                .await
                .map_err(|e| ApiErr::Internal(e.into()))?;
        }
        let host = host::HostImpl::new(self.clone(), p, name, backend.hash.to_string());
        let call = Invocation {
            source,
            function: function.to_owned(),
            args,
            once,
        };
        let out = match d.0.runner.run(&store, call, &host).await {
            Ok(o) => o,
            Err(e) => {
                let text = format!("{e:#}");
                d.say(p, name, true, format!("{function}: {text}"));
                d.set_error(p, name, Some(text));
                return Err(ApiErr::Internal(e));
            }
        };
        d.add_log(p, name, out.log);
        if out.wrote {
            self.dashboard_changed(p, name, true);
        }
        let changed = out.wrote || host.changed();
        match out.result {
            Ok(v) => {
                d.set_error(p, name, None);
                Ok((v, changed))
            }
            Err(msg) => {
                d.say(p, name, true, format!("{function}: {msg}"));
                d.set_error(p, name, Some(msg.clone()));
                Err(ApiErr::Rejected(msg))
            }
        }
    }

    // ---- what the app does -----------------------------------------------------------------

    /// `GET /projects/{id}/dashboards`.
    pub async fn dashboards_of(&self, p: ProjectId) -> ApiResult<Vec<Dashboard>> {
        let seen = rules::seen(&self.state, p).await?;
        let rows = db::dashboards::list(&self.state.db, p).await?;
        let mut out = Vec::new();
        for f in seen.items.values() {
            let row = rows.iter().find(|r| r.name == f.name);
            out.push(rules::describe(&self.state, p, f, row).await);
        }
        Ok(out)
    }

    async fn dashboard_found(&self, p: ProjectId, name: &str) -> ApiResult<Arc<rules::Found>> {
        rules::seen(&self.state, p)
            .await?
            .get(name)
            .cloned()
            .ok_or_else(|| ApiErr::NotFound(format!("dashboard {name}")))
    }

    async fn dashboard_now(&self, p: ProjectId, name: &str) -> ApiResult<Dashboard> {
        let f = self.dashboard_found(p, name).await?;
        let row = db::dashboards::get(&self.state.db, p, name).await?;
        Ok(rules::describe(&self.state, p, &f, row.as_ref()).await)
    }

    /// `PATCH …/dashboards/{name}`: the user's choices. The mode (also a dropped one, restored) and
    /// *Tell chats* are kept for the files as they are now.
    pub async fn dashboard_update(
        &self,
        p: ProjectId,
        name: &str,
        req: UpdateDashboardRequest,
    ) -> ApiResult<Dashboard> {
        let f = self.dashboard_found(p, name).await?;
        let db = &self.state.db;
        let mut tx = db::begin_write(db).await?;
        if let Some(mode) = req.mode {
            db::dashboards::set_mode(&mut *tx, p, name, mode, f.backend_hash().as_deref()).await?;
        }
        if let Some(tell) = req.tell {
            db::dashboards::set_tell(&mut *tx, p, name, tell, f.told_hash().as_deref()).await?;
        }
        if req.resume {
            db::dashboards::resume(&mut *tx, p, name).await?;
        }
        tx.commit().await?;
        self.dashboard_changed(p, name, false);
        self.dashboard_now(p, name).await
    }

    /// `POST …/dashboards/{name}/call`: a function of the backend, for the page.
    pub async fn dashboard_call(
        &self,
        p: ProjectId,
        name: &str,
        req: CallDashboardRequest,
    ) -> ApiResult<DashboardResult> {
        if !is_function(&req.function) || RESERVED.contains(&req.function.as_str()) {
            return Err(ApiErr::BadRequest(format!(
                "{:?} is not a function a page may call",
                req.function
            )));
        }
        if serde_json::to_vec(&req.args).map_or(usize::MAX, |b| b.len()) > MAX_ARGS_BYTES {
            return Err(ApiErr::BadRequest(
                "the arguments are longer than 256 KiB".into(),
            ));
        }
        let (value, changed) = self
            .dashboard_ran(p, name, &req.function, req.args, None)
            .await?;
        Ok(DashboardResult { value, changed })
    }

    /// `POST …/dashboards/{name}/view`.
    pub async fn dashboard_view(&self, p: ProjectId, name: &str) -> ApiResult<DashboardViewUrl> {
        let f = self.dashboard_found(p, name).await?;
        if !f.has_page {
            return Err(ApiErr::Conflict(format!(
                "{name} has no page (web/index.html)"
            )));
        }
        Ok(view::url(&self.state.config.secret_key, p, name, now_ms()))
    }

    /// `GET …/dashboards/{name}/log`.
    pub async fn dashboard_log(
        &self,
        p: ProjectId,
        name: &str,
    ) -> ApiResult<Vec<DashboardLogLine>> {
        self.dashboard_found(p, name).await?;
        Ok(self.dashboards().log(p, name))
    }

    /// `DELETE …/dashboards/{name}/data`: its data, not its files.
    pub async fn dashboard_delete_data(&self, p: ProjectId, name: &str) -> ApiResult<()> {
        self.dashboard_found(p, name).await?;
        let _turn = self.dashboards().enter(p, name).await?;
        self.dashboards().remove_data(p, name).await;
        self.dashboard_changed(p, name, true);
        Ok(())
    }

    // ---- files -----------------------------------------------------------------------------

    /// Files under `dashboards/` changed (any source: the app, a node, an agent): tell the app, and note
    /// when a dashboard's folder vanished or is back. Never fails the change that caused it.
    pub(crate) async fn dashboards_files_changed(&self, p: ProjectId, paths: &[String]) {
        let prefix = format!("{DIR}/");
        let mut names: Vec<String> = paths
            .iter()
            .filter_map(|f| f.strip_prefix(&prefix)?.split('/').next())
            .filter(|n| valid_name(n))
            .map(str::to_owned)
            .collect();
        names.sort();
        names.dedup();
        if names.is_empty() {
            return;
        }
        if let Err(e) = self.note_folders(p, &names).await {
            tracing::warn!(project = %p, error = %e, "noting changed dashboards failed");
        }
        for n in &names {
            self.dashboard_changed(p, n, false);
        }
    }

    async fn note_folders(&self, p: ProjectId, names: &[String]) -> ApiResult<()> {
        let seen = rules::seen(&self.state, p).await?;
        let db = &self.state.db;
        for name in names {
            if seen.get(name).is_some() {
                db::dashboards::set_gone(db, p, name, None).await?;
                continue;
            }
            self.dashboards().forget(p, name);
            if db::dashboards::get(db, p, name).await?.is_some()
                || tokio::fs::try_exists(self.dashboards().store(p, name).path)
                    .await
                    .unwrap_or(false)
            {
                db::dashboards::mark_gone(db, p, name, now_ms()).await?;
            }
        }
        Ok(())
    }
}
