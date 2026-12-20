//! When a backend runs by itself: timers and events (`events` and `[timers]` of `dashboard.toml`).
//!
//! * **Timers**: one loop looks every few seconds. A timer first counts from when the Hub saw it, and
//!   after a pause (the Hub was down, the call took long) it runs once, not once for every time it
//!   missed. One that is still running is not started again.
//! * **Events** happen where the Hub already knows about them ([`Fired`], from `scheduler/daemon.rs`,
//!   `merge.rs`, `observe.rs`) and reach a dashboard only if the chat or branch counts for it. An event
//!   from a chat that this very dashboard started stops while the dashboard is paused, so that what it
//!   starts can't end up starting more for ever: the budget (`spend` in `host.rs`) ends that, this
//!   keeps the paused dashboard quiet.
//!
//! A failure goes to the dashboard's log and `last_error`; nothing else hears of it.

use super::{Dashboards, rules};
use crate::{db, error::ApiErr, scheduler::Scheduler};
use serde_json::{Map, Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};
use turnout_protocol::{
    dashboards::{DashboardEvent, parse_every},
    ids::{BlockId, ProjectId},
    model::BlockStatus,
    now_ms,
};

/// How often timers are looked at; the shortest timer is a minute.
const LOOK: Duration = Duration::from_secs(5);
/// How long a dashboard's data is kept after its folder vanished.
const KEEP_MS: i64 = 30 * 24 * 3600 * 1000;
const HOUSEKEEPING_MS: i64 = 10 * 60 * 1000;

fn event_name(e: DashboardEvent) -> &'static str {
    match e {
        DashboardEvent::ChatFinished => "chat_finished",
        DashboardEvent::ChatNeedsYou => "chat_needs_you",
        DashboardEvent::CheckFinished => "check_finished",
        DashboardEvent::BranchMerged => "branch_merged",
    }
}

/// Something happened in a project.
#[derive(Clone, Debug)]
pub struct Fired {
    pub project: ProjectId,
    pub event: DashboardEvent,
    /// The chat it is about, if any: it counts if it or a chat above it does.
    pub chat: Option<BlockId>,
    /// The branches it is about: they count if one matches.
    pub branches: Vec<String>,
    /// What the backend's `event(e)` gets.
    pub payload: Value,
}

impl Fired {
    /// `extra`: more fields of the event's object.
    pub fn new(
        project: ProjectId,
        event: DashboardEvent,
        chat: Option<BlockId>,
        branches: Vec<String>,
        extra: Value,
    ) -> Self {
        let mut o = Map::new();
        o.insert("type".into(), event_name(event).into());
        o.insert("at".into(), now_ms().into());
        if let Some(c) = chat {
            o.insert("chat".into(), c.to_string().into());
        }
        if let Some(b) = branches.first() {
            o.insert("branch".into(), b.clone().into());
        }
        if let Value::Object(extra) = extra {
            o.extend(extra);
        }
        Self {
            project,
            event,
            chat,
            branches,
            payload: Value::Object(o),
        }
    }
}

/// A merge was made or seen.
pub fn merged(p: ProjectId, m: &turnout_protocol::api::BranchMerge) -> Fired {
    Fired::new(
        p,
        DashboardEvent::BranchMerged,
        m.block_id,
        vec![m.head.clone(), m.base.clone()],
        json!({"head": m.head, "base": m.base, "commit": m.commit}),
    )
}

type TimerKey = (ProjectId, String, String);

#[derive(Default)]
pub(super) struct Timers {
    /// Every, and when it runs next (ms).
    due: HashMap<TimerKey, (u64, i64)>,
    running: HashSet<TimerKey>,
}

impl Timers {
    /// Whether the timer is to start now.
    fn start(&mut self, key: &TimerKey, every: u64, now: i64) -> bool {
        let next = now + every as i64 * 1000;
        let entry = self.due.entry(key.clone()).or_insert((every, next));
        // Another interval, or the clock was set back.
        if entry.0 != every || entry.1 > next {
            *entry = (every, next);
            return false;
        }
        if now < entry.1 {
            return false;
        }
        entry.1 = next;
        self.running.insert(key.clone())
    }
}

impl Dashboards {
    fn timer_done(&self, key: &TimerKey) {
        self.0.timers.lock().unwrap().running.remove(key);
    }
}

impl Scheduler {
    /// A chat's turn ended or it needs the user (`s`).
    pub(crate) fn dashboard_chat_event(&self, b: &turnout_protocol::model::Block, s: BlockStatus) {
        let event = match s {
            BlockStatus::Completed | BlockStatus::Failed => DashboardEvent::ChatFinished,
            BlockStatus::NeedsApproval => DashboardEvent::ChatNeedsYou,
            _ => return,
        };
        if b.reviewer {
            return;
        }
        self.state.dashboards.fire(Fired::new(
            b.project_id,
            event,
            Some(b.id),
            vec![b.branch.clone()],
            json!({"status": s.as_str(), "title": b.title}),
        ));
    }

    /// The loop that makes timers and events happen. Once per Hub.
    pub async fn run_dashboards(self: Arc<Self>) {
        let Some(mut events) = self.state.dashboards.take_events() else {
            return;
        };
        let mut look = tokio::time::interval(LOOK);
        look.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut housekeeping = now_ms();
        loop {
            tokio::select! {
                f = events.recv() => match f {
                    Some(f) => {
                        if let Err(e) = self.dashboard_event(f).await {
                            tracing::warn!(error = %e, "telling dashboards about an event failed");
                        }
                    }
                    None => return,
                },
                _ = look.tick() => {
                    let now = now_ms();
                    if let Err(e) = self.dashboard_timers(now).await {
                        tracing::warn!(error = %e, "looking at dashboards' timers failed");
                    }
                    if (now - housekeeping).abs() >= HOUSEKEEPING_MS {
                        housekeeping = now;
                        self.dashboards_housekeeping(now).await;
                    }
                }
            }
        }
    }

    /// Start the timers that are due at `now`.
    pub async fn dashboard_timers(&self, now: i64) -> anyhow::Result<()> {
        let d = self.state.dashboards.clone();
        let mut live: HashSet<TimerKey> = HashSet::new();
        for project in db::projects::list(&self.state.db).await? {
            let seen = match rules::seen(&self.state, project.id).await {
                Ok(s) => s,
                Err(e) => {
                    tracing::warn!(project = %project.id, error = %e, "reading a project's dashboards failed");
                    continue;
                }
            };
            for f in seen.items.values() {
                let Ok(m) = f.runnable() else { continue };
                for (timer, every) in &m.timers {
                    let Some(secs) = parse_every(every) else {
                        continue;
                    };
                    let key = (project.id, f.name.clone(), timer.clone());
                    live.insert(key.clone());
                    if !d.0.timers.lock().unwrap().start(&key, secs, now) {
                        continue;
                    }
                    let me = self.clone();
                    tokio::spawn(async move {
                        let (p, name, timer) = &key;
                        let r = me
                            .dashboard_run(*p, name, "timer", vec![json!(timer)], None)
                            .await;
                        me.ran(*p, name, &format!("timer {timer}"), r);
                        me.state.dashboards.timer_done(&key);
                    });
                }
            }
        }
        let mut timers = d.0.timers.lock().unwrap();
        timers.due.retain(|k, _| live.contains(k));
        Ok(())
    }

    /// What happened to a run nobody waits for.
    fn ran(&self, p: ProjectId, name: &str, what: &str, r: Result<Value, ApiErr>) {
        match r {
            // Logged and kept as `last_error` already.
            Ok(_) | Err(ApiErr::Rejected(_)) => {}
            Err(e) => {
                let d = &self.state.dashboards;
                d.say(p, name, true, format!("{what}: {e}"));
                d.set_error(p, name, Some(e.to_string()));
            }
        }
    }

    /// Something happened: run `event(e)` of every dashboard that cares and that it counts for.
    pub async fn dashboard_event(&self, f: Fired) -> anyhow::Result<()> {
        let state = &self.state;
        let seen = rules::seen(state, f.project).await?;
        let chat = match f.chat {
            Some(c) => db::blocks::get(&state.db, c).await?,
            None => None,
        };
        let by = match f.chat {
            Some(c) => db::dashboards::started_by(&state.db, c).await?,
            None => None,
        };
        for found in seen.items.values() {
            let Ok(m) = found.runnable() else { continue };
            if !m.events.contains(&f.event) {
                continue;
            }
            let counts = match &chat {
                Some(c) if rules::counts(state, m, c).await? => true,
                _ => m.branches.is_empty() || f.branches.iter().any(|b| m.covers(b)),
            };
            if !counts {
                continue;
            }
            if by
                .as_ref()
                .is_some_and(|(p, n)| *p == f.project && *n == found.name)
            {
                let row = db::dashboards::get(&state.db, f.project, &found.name).await?;
                if row.is_some_and(|r| r.paused) {
                    continue;
                }
            }
            let (me, name, payload, p) = (
                self.clone(),
                found.name.clone(),
                f.payload.clone(),
                f.project,
            );
            let what = format!("event {}", event_name(f.event));
            tokio::spawn(async move {
                let r = me
                    .dashboard_run(p, &name, "event", vec![payload], None)
                    .await;
                me.ran(p, &name, &what, r);
            });
        }
        Ok(())
    }

    /// Data of dashboards whose folder has been gone for 30 days, and of projects that are gone.
    pub async fn dashboards_housekeeping(&self, now: i64) {
        let d = &self.state.dashboards;
        let db = &self.state.db;
        match db::dashboards::gone_before(db, now - KEEP_MS).await {
            Ok(gone) => {
                for (p, name) in gone {
                    // Never while a call of it runs; next time then.
                    let Ok(_turn) = d.enter(p, &name).await else {
                        continue;
                    };
                    // It may have come back while this waited.
                    match db::dashboards::get(db, p, &name).await {
                        Ok(Some(s)) if s.gone_at.is_some_and(|at| at < now - KEEP_MS) => {}
                        _ => continue,
                    }
                    d.remove_data(p, &name).await;
                    if let Err(e) = db::dashboards::delete(db, p, &name).await {
                        tracing::warn!(error = %e, "forgetting a dashboard failed");
                    }
                }
            }
            Err(e) => tracing::warn!(error = %e, "looking for old dashboards failed"),
        }
        let Ok(mut dir) = tokio::fs::read_dir(d.dir()).await else {
            return;
        };
        while let Ok(Some(entry)) = dir.next_entry().await {
            let Ok(p) = entry.file_name().to_string_lossy().parse::<ProjectId>() else {
                continue;
            };
            if matches!(db::projects::get(db, p).await, Ok(None)) {
                d.drop_project(p).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timer_goes_on_when_the_clock_is_set_back() {
        let key = (ProjectId::new(), "d".to_owned(), "t".to_owned());
        let (mut t, day) = (Timers::default(), 24 * 3600 * 1000);
        assert!(!t.start(&key, 60, 2 * day));
        assert!(!t.start(&key, 60, day));
        assert!(t.start(&key, 60, day + 60_000));
    }
}
