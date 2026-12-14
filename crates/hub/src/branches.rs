//! The branches of a project: the graph, keeping up with `origin`, branches published by
//! nodes, and telling clients about all of it.
//!
//! * [`graph`] has a lane for every branch the Hub or origin has. It costs one git process
//!   plus one per branch whose ahead/behind or uncommitted files aren't known yet.
//! * [`refresh`] fetches. It runs when a project is opened ([`refresh_soon`], in the
//!   background and throttled), on `POST …/sync` and on every poll tick.
//! * [`changed`] emits `BranchesChanged`, at most once per [`QUIET`].
//! * A node publishes a branch that appeared in its worktrees by pushing it to
//!   `refs/turnout/incoming/<node>/<branch>`. [`received`] decides what becomes of it: a new
//!   branch or a fast-forward. Nothing is overwritten, and neither the default branch nor
//!   one that another node holds is touched.

use crate::{
    code, db,
    db::branches::BranchRow,
    error::ApiResult,
    git::refs::{Fetched, name_clash},
    github::SyncProject,
    state::AppState,
};
use futures::StreamExt;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use turnout_protocol::{
    api::{BranchGraph, BranchLane, UncommittedInfo},
    events::{NoticeLevel, ServerEvent},
    ids::{NodeId, ProjectId},
    model::{Block, GithubPr, IsolationTier, NodeStatus, PrState, Project},
    now_ms,
};

/// `BranchesChanged` at most this often per project.
const QUIET: Duration = Duration::from_secs(1);
/// Opening a project fetches unless that happened less than this ago.
const FRESH: Duration = Duration::from_secs(30);
pub const INCOMING: &str = "refs/turnout/incoming/";

/// `(snapshot, branch tip, uncommitted files)`.
type Dirty = (i64, Option<String>, u32);

#[derive(Default)]
struct Fetches {
    /// One fetch per project at a time.
    running: Arc<tokio::sync::Mutex<()>>,
    /// Last attempt.
    last: Option<Instant>,
}

#[derive(Clone, Default)]
pub struct Branches(Arc<Inner>);

#[derive(Default)]
struct Inner {
    announcing: Mutex<HashSet<ProjectId>>,
    fetches: Mutex<HashMap<ProjectId, Fetches>>,
    dirty: Mutex<HashMap<(ProjectId, String), Dirty>>,
    /// One [`received`] at a time; a node may push from several checkouts at once.
    receiving: tokio::sync::Mutex<()>,
}

impl Branches {
    /// Time since the last fetch was started.
    pub fn fetched_ago(&self, p: ProjectId) -> Duration {
        let f = self.0.fetches.lock().unwrap();
        f.get(&p)
            .and_then(|f| f.last)
            .map_or(Duration::MAX, |t| t.elapsed())
    }
}

/// Tell clients to reload the graph, soon.
pub fn changed(state: &AppState, project_id: ProjectId) {
    if !state
        .branches
        .0
        .announcing
        .lock()
        .unwrap()
        .insert(project_id)
    {
        return; // the one already waiting covers this too
    }
    let state = state.clone();
    tokio::spawn(async move {
        tokio::time::sleep(QUIET).await;
        state
            .branches
            .0
            .announcing
            .lock()
            .unwrap()
            .remove(&project_id);
        state.emit(ServerEvent::BranchesChanged { project_id });
    });
}

// ---------------------------------------------------------------------------
// origin
// ---------------------------------------------------------------------------

/// Fetch `origin` and bring the Hub's branches up to date: unleased ones that are strictly
/// behind are fast-forwarded, and untouched copies of branches deleted there disappear.
/// Returns what moved on origin.
pub async fn refresh(
    state: &AppState,
    project: &SyncProject,
) -> anyhow::Result<Vec<(String, String)>> {
    let running = {
        let mut f = state.branches.0.fetches.lock().unwrap();
        let f = f.entry(project.id).or_default();
        f.last = Some(Instant::now());
        f.running.clone()
    };
    let _one = running.lock().await;
    let repos = &state.repos;
    if !repos.exists(project.id).await {
        repos
            .init_bare(project.id, project.origin_url.as_deref())
            .await?;
        repos
            .ensure_initial_commit(project.id, &project.default_branch)
            .await?;
        changed(state, project.id);
    }
    let fetched = repos.fetch_origin(project.id).await?;
    apply(state, project, &fetched).await?;
    let mut updated = fetched.updated;
    // A folder on this computer: what it has is shown before asking its remote.
    match repos.fetch_folder_remote(project.id).await {
        Ok(Some(f)) => {
            apply(state, project, &f).await?;
            updated.extend(f.updated);
        }
        Ok(None) => {}
        // Offline, or the user's credentials need a prompt.
        Err(e) => tracing::info!(project = %project.id, error = %e, "folder's remote not fetched"),
    }
    sqlx::query(
        "INSERT INTO github_sync_state (project_id, last_fetch_at) VALUES (?, ?)
         ON CONFLICT(project_id) DO UPDATE SET last_fetch_at = excluded.last_fetch_at",
    )
    .bind(project.id.to_string())
    .bind(now_ms())
    .execute(&state.db)
    .await?;
    Ok(updated)
}

async fn apply(state: &AppState, project: &SyncProject, f: &Fetched) -> anyhow::Result<()> {
    if f.is_empty() {
        return Ok(());
    }
    let p = project.id;
    for (branch, head) in &f.updated {
        state.emit(ServerEvent::OriginUpdated {
            project_id: p,
            branch: branch.clone(),
            head: head.clone(),
        });
    }
    let leases = db::leases::list_for_project(&state.db, p).await?;
    let held = leases
        .iter()
        .filter(|l| l.holder_node_id.is_some())
        .map(|l| l.branch.clone())
        .collect();
    state.repos.sync_heads_from_origin(p, &held).await?;

    if !f.removed.is_empty() {
        let heads = state.repos.list_branches(p).await?;
        let blocks = db::blocks::list_for_project(&state.db, p).await?;
        for (branch, last) in &f.removed {
            let untouched = heads.get(branch) == Some(last)
                && *branch != project.default_branch
                && !leases.iter().any(|l| l.branch == *branch)
                && !blocks.iter().any(|b| b.branch == *branch)
                && db::branches::get(&state.db, p, branch).await?.is_none();
            if untouched {
                state.repos.delete_branch(p, branch, last).await?;
            }
        }
    }
    changed(state, p);
    Ok(())
}

/// Fetch in the background, unless that happened a moment ago.
pub fn refresh_soon(state: &AppState, project: &Project) {
    if project.origin_url.is_none() || state.branches.fetched_ago(project.id) < FRESH {
        return;
    }
    refresh_now(state, project.id);
}

pub fn refresh_now(state: &AppState, id: ProjectId) {
    let state = state.clone();
    tokio::spawn(async move {
        let res = async {
            let p = crate::github::load_project(&state.db, id).await?;
            refresh(&state, &p).await
        };
        if let Err(e) = res.await {
            tracing::info!(project = %id, error = %e, "background fetch failed");
        }
    });
}

// ---------------------------------------------------------------------------
// Branches from nodes
// ---------------------------------------------------------------------------

/// A node finished a `git push` into the mirror. `before`: the Hub's branches until then.
pub async fn received(
    state: &AppState,
    p: ProjectId,
    node: NodeId,
    before: &BTreeMap<String, String>,
) -> anyhow::Result<()> {
    let repos = &state.repos;
    let _one = state.branches.0.receiving.lock().await;
    let mine = format!("{INCOMING}{node}/");
    let incoming = repos.list_refs(p, &mine).await?;
    if !incoming.is_empty() {
        let project = db::projects::get(&state.db, p)
            .await?
            .ok_or_else(|| anyhow::anyhow!("project {p} is gone"))?;
        let name = db::nodes::get(&state.db, node)
            .await?
            .map_or_else(|| "a node".into(), |n| n.name);
        for (branch, sha) in &incoming {
            if let Some(why) = adopt(state, &project, node, branch, sha).await? {
                tracing::info!(%node, %branch, why, "branch from node not taken over");
                state.emit(ServerEvent::Notice {
                    level: NoticeLevel::Warn,
                    message: format!("The commits on {branch} stay on {name}: {why}."),
                });
            }
            // The node keeps the branch; it offers it again when it moves.
            repos.delete_ref(p, &format!("{mine}{branch}")).await?;
        }
    }
    let after = repos.list_branches(p).await?;
    if after == *before {
        return Ok(());
    }
    for branch in after.keys().filter(|b| !before.contains_key(*b)) {
        // Known ones (a chat on a new branch) already have their parent.
        if db::branches::get(&state.db, p, branch).await?.is_some()
            || repos
                .rev_parse(p, &format!("refs/remotes/origin/{branch}"))
                .await?
                .is_some()
        {
            continue;
        }
        let default = db::projects::get(&state.db, p)
            .await?
            .map(|p| p.default_branch)
            .unwrap_or_default();
        let row = BranchRow {
            branch: branch.clone(),
            parent_branch: repos.closest_branch(p, branch, &default).await?,
            created_at: now_ms(),
        };
        db::branches::insert(&state.db, p, &row).await?;
    }
    changed(state, p);
    Ok(())
}

/// Take over `branch` at `sha` from `node`; `Some(reason)` if it can't be.
async fn adopt(
    state: &AppState,
    project: &Project,
    node: NodeId,
    branch: &str,
    sha: &str,
) -> anyhow::Result<Option<&'static str>> {
    let (p, repos) = (project.id, &state.repos);
    if crate::git::check_branch(branch).is_err() {
        return Ok(Some("the Hub can't use that name"));
    }
    let heads = repos.list_branches(p).await?;
    let Some(have) = heads.get(branch) else {
        let names: BTreeSet<String> = heads.into_keys().collect();
        if name_clash(&names, branch).is_some() {
            return Ok(Some("the name clashes with another branch"));
        }
        repos.create_branch(p, branch, sha, false).await?;
        return Ok(None);
    };
    if have == sha || repos.is_ancestor(p, sha, have).await? {
        return Ok(None);
    }
    if branch == project.default_branch
        && db::nodes::get(&state.db, node)
            .await?
            .is_none_or(|n| n.isolation_tier == IsolationTier::Sandboxed)
    {
        return Ok(Some(
            "a sandbox can't change the default branch from elsewhere",
        ));
    }
    if !repos.is_ancestor(p, have, sha).await? {
        return Ok(Some("the Hub's copy has other commits"));
    }
    if db::leases::get(&state.db, p, branch)
        .await?
        .and_then(|l| l.holder_node_id)
        .is_some_and(|h| h != node)
    {
        return Ok(Some("the branch is checked out on another node"));
    }
    repos.advance_branch(p, branch, have, sha).await?;
    Ok(None)
}

// ---------------------------------------------------------------------------
// Graph
// ---------------------------------------------------------------------------

fn best_pr(prs: &[GithubPr], branch: &str) -> Option<GithubPr> {
    let open = |pr: &GithubPr| matches!(pr.state, PrState::Open | PrState::Draft);
    prs.iter()
        .filter(|pr| pr.branch == branch)
        .min_by_key(|pr| (!open(pr), -pr.updated_at))
        .cloned()
}

/// Uncommitted work per branch, by the rules of [`crate::code`]. Counts are kept until the
/// branch or its snapshot changes.
async fn dirty(
    state: &AppState,
    p: ProjectId,
    tips: &crate::git::refs::Tips,
) -> ApiResult<HashMap<String, UncommittedInfo>> {
    let nodes: HashMap<NodeId, _> = db::nodes::list(&state.db)
        .await?
        .into_iter()
        .map(|n| (n.id, n))
        .collect();
    let snapshots = db::leases::latest_snapshots(&state.db, p).await?;
    let found: Vec<_> = futures::stream::iter(snapshots)
        .map(|s| async {
            let tip = tips.heads.get(&s.branch).map(|c| c.sha.clone());
            let key = (p, s.branch.clone());
            let known = {
                let cache = state.branches.0.dirty.lock().unwrap();
                cache
                    .get(&key)
                    .filter(|(seq, t, _)| *seq == s.seq && *t == tip)
                    .map(|d| d.2)
            };
            let files = match known {
                Some(n) => n,
                None => match code::uncommitted_files(state, p, &s.branch).await {
                    Ok(n) => {
                        let mut cache = state.branches.0.dirty.lock().unwrap();
                        cache.insert(key, (s.seq, tip, n));
                        n
                    }
                    Err(e) => {
                        tracing::warn!(branch = %s.branch, error = %e, "reading uncommitted work failed");
                        0
                    }
                },
            };
            (s, files)
        })
        .buffer_unordered(4)
        .collect()
        .await;
    Ok(found
        .into_iter()
        .filter(|(_, files)| *files > 0)
        .map(|(s, files)| {
            let node = s.created_by_node.and_then(|id| nodes.get(&id));
            let info = UncommittedInfo {
                files,
                node_name: node.map(|n| n.name.clone()),
                node_online: node
                    .is_some_and(|n| matches!(n.status, NodeStatus::Online | NodeStatus::Draining)),
                synced_at: s.created_at,
            };
            (s.branch, info)
        })
        .collect())
}

pub async fn graph(state: &AppState, p: &Project) -> ApiResult<BranchGraph> {
    let db = &state.db;
    let blocks = db::blocks::list_for_project(db, p.id).await?;
    let dependencies = db::blocks::deps_for_project(db, p.id).await?;
    let leases = db::leases::list_for_project(db, p.id).await?;
    let prs = db::prs::list_for_project(db, p.id).await?;
    let merges = db::merges::list_for_project(db, p.id).await?;
    let rows: HashMap<String, BranchRow> = db::branches::list_for_project(db, p.id)
        .await?
        .into_iter()
        .map(|r| (r.branch.clone(), r))
        .collect();
    let mut tips = state.repos.branch_tips(p.id).await.unwrap_or_default();
    let mut counts = state
        .repos
        .behind_ahead_all(p.id, &tips)
        .await
        .unwrap_or_else(|e| {
            tracing::warn!(project = %p.id, error = %e, "counting commits failed");
            HashMap::new()
        });
    let mut dirty = dirty(state, p.id, &tips).await?;

    // Lane order: default branch, then by first chat, then the rest by latest commit.
    let mut order: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut add = |b: &str| {
        if seen.insert(b.to_owned()) {
            order.push(b.to_owned());
        }
    };
    add(&p.default_branch);
    let mut by_branch: HashMap<String, Vec<Block>> = HashMap::new();
    for b in blocks {
        add(&b.branch);
        by_branch.entry(b.branch.clone()).or_default().push(b);
    }
    for l in &leases {
        add(&l.branch);
    }
    let mut rest: Vec<_> = tips.heads.iter().chain(&tips.origin).collect();
    rest.sort_by_key(|(_, c)| -c.committed_at);
    for (b, _) in rest {
        add(b);
    }

    let branches = tips.heads.keys().cloned().collect();
    let lanes = order.into_iter().map(|branch| {
        let blocks = by_branch.remove(&branch).unwrap_or_default();
        let row = rows.get(&branch);
        let head = tips.heads.remove(&branch);
        let origin = tips.origin.remove(&branch);
        let (on_hub, on_origin) = (head.is_some(), origin.is_some());
        let counted = counts.remove(&branch);
        // Merged only as long as nothing was added to the branch afterwards.
        let merged_into = merges
            .iter()
            .rev()
            .find(|m| m.merge.head == branch)
            .filter(|m| {
                branch != p.default_branch && head.as_ref().is_some_and(|c| c.sha == m.head_commit)
            })
            .map(|m| m.merge.clone());
        let tip = match head {
            Some(mut c) => {
                c.on_origin = matches!(counted, Some((_, 0)));
                Some(c)
            }
            None => origin.map(|mut c| {
                c.on_origin = true;
                c
            }),
        };
        let dirty = dirty.remove(&branch);
        let created_at = row.map(|r| r.created_at);
        let last_activity_at = blocks
            .iter()
            .map(|b| b.updated_at)
            .chain(tip.as_ref().map(|c| c.committed_at))
            .chain(dirty.as_ref().map(|d| d.synced_at))
            .chain(created_at)
            .max()
            .unwrap_or(0);
        let (behind_origin, ahead_origin) = counted.unwrap_or_default();
        BranchLane {
            parent_branch: row
                .and_then(|r| r.parent_branch.clone())
                .or_else(|| blocks.iter().find_map(|b| b.parent_branch.clone())),
            lease: leases.iter().find(|l| l.branch == branch).cloned(),
            pr: best_pr(&prs, &branch),
            branch,
            blocks,
            behind_origin,
            ahead_origin,
            merged_into,
            on_origin,
            on_hub,
            tip,
            dirty,
            created_at,
            last_activity_at,
        }
    });
    Ok(BranchGraph {
        project_id: p.id,
        lanes: lanes.collect(),
        dependencies,
        branches,
    })
}
