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
//! * A merge that stopped half-way ([`turnout_cas::unfinished`]) comes as a commit under
//!   [`UNFINISHED_REFS`]. [`keep_unfinished`] holds on to it as long as the newest snapshot of a
//!   branch needs it.

use crate::{
    code, db,
    db::branches::BranchRow,
    error::{ApiErr, ApiResult},
    git::refs::{Fetched, name_clash},
    history,
    state::AppState,
};
use futures::StreamExt;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use turnout_protocol::{
    api::{
        BranchGraph, BranchLane, FollowBase, GRAPH_COMMITS_LIMIT, GRAPH_COMMITS_MAX, LaneCommits,
        LaneReconcile, UncommittedInfo, UnfinishedKind, UnfinishedOp,
    },
    cas::{CasManifest, UNFINISHED_REFS},
    events::{NoticeLevel, ServerEvent},
    ids::{NodeId, ProjectId},
    model::{Block, BlockStatus, NodeStatus, PrState, Project, PullRequest, UndoReason},
    now_ms,
};

/// `BranchesChanged` at most this often per project.
const QUIET: Duration = Duration::from_secs(1);
/// Opening a project fetches unless that happened less than this ago.
const FRESH: Duration = Duration::from_secs(30);
pub const INCOMING: &str = "refs/turnout/incoming/";

/// What there is to say about a branch's uncommitted work, for `(snapshot, branch tip)`.
type Dirty = (i64, Option<String>, (u32, Option<UnfinishedOp>));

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

/// A branch was deleted; one of that name starts from scratch.
pub fn forget(state: &AppState, p: ProjectId, branch: &str) {
    let mut dirty = state.branches.0.dirty.lock().unwrap();
    dirty.remove(&(p, branch.to_owned()));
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
        // Whatever moved them, merges are read from Git before clients look.
        if let Err(e) = crate::observe::observe(&state, project_id, None).await {
            tracing::warn!(project = %project_id, error = %e, "looking for merges failed");
        }
        state
            .branches
            .0
            .announcing
            .lock()
            .unwrap()
            .remove(&project_id);
        state
            .emit_for_project(project_id, ServerEvent::BranchesChanged { project_id })
            .await;
        state
            .codegraph
            .schedule_debounced(state.clone(), project_id);
    });
}

// ---------------------------------------------------------------------------
// origin
// ---------------------------------------------------------------------------

/// Give the project another origin, or none: refused, with nothing changed, if the Hub can't
/// reach it. The Hub's branches stay; ones that are only its empty first commit take origin's.
/// Nodes' folders get the new origin when a chat next starts there.
pub async fn set_origin(state: &AppState, project: &Project, url: Option<&str>) -> ApiResult<()> {
    let p = project.id;
    if let Some(u) = url {
        state
            .repos
            .check_remote(p, u)
            .await
            .map_err(|e| ApiErr::BadRequest(format!("can't reach {u}: {e}")))?;
    }
    {
        let running = {
            let mut f = state.branches.0.fetches.lock().unwrap();
            f.entry(p).or_default().running.clone()
        };
        let _one = running.lock().await;
        state.repos.set_origin(p, url).await?;
        db::projects::set_origin(&state.db, p, url).await?;
    }
    let mut project = project.clone();
    project.origin_url = url.map(str::to_owned);
    if url.is_some()
        && let Err(e) = refresh(state, &project).await
    {
        tracing::warn!(project = %p, error = %e, "first fetch from the new origin failed");
    }
    changed(state, p);
    Ok(())
}

/// Fetch `origin` and bring the Hub's branches up to date: unleased ones that are strictly
/// behind are fast-forwarded, and untouched copies of branches deleted there disappear.
/// Returns what moved on origin.
///
/// Runs to the end even when the caller stops waiting (a timeout, a closed request): killing
/// `git fetch` can leave its ref locks behind, and stopping between the fetch and what follows
/// it would leave the Hub's branches and undo points behind origin for good, since the next fetch
/// finds nothing new.
pub async fn refresh(state: &AppState, project: &Project) -> anyhow::Result<Vec<(String, String)>> {
    let (state, project) = (state.clone(), project.clone());
    tokio::spawn(async move { refresh_to_the_end(&state, &project).await }).await?
}

async fn refresh_to_the_end(
    state: &AppState,
    project: &Project,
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
    history::after_fetch(state, project.id, &fetched).await?;
    let mut updated = fetched.updated;
    // A folder on this computer: what it has is shown before asking its remote.
    match repos.fetch_folder_remote(project.id).await {
        Ok(Some(f)) => {
            apply(state, project, &f).await?;
            history::after_fetch(state, project.id, &f).await?;
            updated.extend(f.updated);
        }
        Ok(None) => {}
        // Offline, or the user's credentials need a prompt.
        Err(e) => tracing::info!(project = %project.id, error = %e, "folder's remote not fetched"),
    }
    sqlx::query(
        "INSERT INTO origin_sync_state (project_id, last_fetch_at) VALUES (?, ?)
         ON CONFLICT(project_id) DO UPDATE SET last_fetch_at = excluded.last_fetch_at",
    )
    .bind(project.id.to_string())
    .bind(now_ms())
    .execute(&state.db)
    .await?;
    Ok(updated)
}

async fn apply(state: &AppState, project: &Project, f: &Fetched) -> anyhow::Result<()> {
    if f.is_empty() {
        return Ok(());
    }
    let p = project.id;
    for (branch, head) in &f.updated {
        state
            .emit_for_project(
                p,
                ServerEvent::OriginUpdated {
                    project_id: p,
                    branch: branch.clone(),
                    head: head.clone(),
                },
            )
            .await;
    }
    let leases = db::leases::list_for_project(&state.db, p).await?;
    let parked = db::leases::parked_branches(&state.db, p).await?;
    let held = leases
        .iter()
        .filter(|l| l.holder_node_id.is_some() || l.active_count > 0)
        .map(|l| l.branch.clone())
        .chain(parked)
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
                let at = history::BranchState {
                    commit: last.clone(),
                    manifest: None,
                };
                let by = Some("origin".to_owned());
                history::keep(state, p, branch, &at, UndoReason::Deleted, by).await?;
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
            let p = db::projects::get(&state.db, id)
                .await?
                .ok_or_else(|| anyhow::anyhow!("project {id} is gone"))?;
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
                state
                    .emit_for_project(
                        p,
                        ServerEvent::Notice {
                            level: NoticeLevel::Warn,
                            message: format!("The commits on {branch} stay on {name}: {why}."),
                        },
                    )
                    .await;
            }
            // The node keeps the branch; it offers it again when it moves.
            repos.delete_ref(p, &format!("{mine}{branch}")).await?;
        }
    }
    let after = repos.list_branches(p).await?;
    if after == *before {
        return Ok(());
    }
    let node_name = db::nodes::get(&state.db, node)
        .await?
        .map_or_else(|| "a node".into(), |n| n.name);
    history::replaced_by_node(state, p, &node_name, before, &after).await?;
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
    if let Err(e) = crate::observe::observe(state, p, Some((before, node))).await {
        tracing::warn!(project = %p, error = %e, "looking for merges failed");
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
    let gone = db::deleted::get(&state.db, p, branch).await?;
    let going = db::deleted::removal(&state.db, node, p, branch)
        .await?
        .is_some_and(|r| r.branch_too);
    if going || gone.is_some() {
        // What is left of the deleted branch there, or work on it that nobody has seen?
        let seen = match gone.as_ref().and_then(|d| d.head_commit.as_deref()) {
            Some(head) => head == sha || repos.is_ancestor(p, sha, head).await?,
            None => false,
        };
        if seen || repos.unsaved_commits(p, sha).await? == 0 {
            return Ok(None);
        }
        if going {
            let name = db::nodes::get(&state.db, node)
                .await?
                .map_or_else(|| "node".into(), |n| n.name);
            let kept = repos
                .create_quarantine_branch(p, branch, &name, sha)
                .await?;
            state
                .emit_for_project(
                    p,
                    ServerEvent::Notice {
                        level: NoticeLevel::Warn,
                        message: format!(
                            "{name} still had commits on the deleted branch {branch}. They are on {kept} now."
                        ),
                    },
                )
                .await;
            return Ok(None);
        }
    }
    let Some(have) = heads.get(branch) else {
        let names: BTreeSet<String> = heads.into_keys().collect();
        if name_clash(&names, branch).is_some() {
            return Ok(Some("the name clashes with another branch"));
        }
        repos.create_branch(p, branch, sha, false).await?;
        let mut tx = db::begin_write(&state.db).await?;
        db::deleted::revive(&mut tx, p, branch, now_ms()).await?;
        tx.commit().await?;
        return Ok(None);
    };
    if have == sha || repos.is_ancestor(p, sha, have).await? {
        return Ok(None);
    }
    if !repos.is_ancestor(p, have, sha).await? {
        return Ok(Some("the Hub's copy has other commits"));
    }
    let holder = db::leases::get(&state.db, p, branch)
        .await?
        .and_then(|l| l.holder_node_id);
    if holder.is_some_and(|h| h != node) {
        return Ok(Some("the branch is checked out on another node"));
    }
    if holder != Some(node) && db::edits::on(&state.db, p, branch).await?.is_some() {
        return Ok(Some("you are editing that branch by hand"));
    }
    repos.advance_branch(p, branch, have, sha).await?;
    Ok(None)
}

/// Keep the objects that the unfinished operation in `m` refers to, before `m` is stored. Fails
/// if the node didn't push them.
pub async fn keep_unfinished(
    state: &AppState,
    p: ProjectId,
    m: &CasManifest,
) -> anyhow::Result<()> {
    let Some(k) = m.unfinished.as_ref().and_then(|u| u.kept.as_ref()) else {
        return Ok(());
    };
    let known = state.repos.rev_parse(p, &k.commit).await?;
    anyhow::ensure!(
        known.as_deref() == Some(k.commit.as_str()),
        "the state of the unfinished operation on {} is not on the Hub",
        m.branch
    );
    let name = format!("{UNFINISHED_REFS}{}", k.commit);
    state.repos.set_ref(p, &name, &k.commit).await
}

/// Let go of what no branch's newest snapshot needs any more. One that a node has just pushed may
/// go too: its objects stay until Git cleans up, and [`keep_unfinished`] takes them back.
pub async fn drop_finished(state: &AppState, p: ProjectId) -> anyhow::Result<()> {
    if !state.repos.exists(p).await {
        return Ok(());
    }
    let kept = state.repos.list_refs(p, UNFINISHED_REFS).await?;
    if kept.is_empty() {
        return Ok(());
    }
    let mut needed = HashSet::new();
    for s in db::leases::latest_snapshots(&state.db, p).await? {
        let m = db::leases::latest_snapshot(&state.db, p, &s.branch).await?;
        let u = m.and_then(|(_, m)| m.unfinished);
        needed.extend(u.and_then(|u| u.kept).map(|k| k.commit));
    }
    // Going back puts them back.
    for json in db::undo::manifests(&state.db).await? {
        let m: CasManifest = serde_json::from_str(&json)?;
        needed.extend(m.unfinished.and_then(|u| u.kept).map(|k| k.commit));
    }
    for commit in kept.into_keys().filter(|c| !needed.contains(c)) {
        let name = format!("{UNFINISHED_REFS}{commit}");
        state.repos.delete_ref(p, &name).await?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Graph
// ---------------------------------------------------------------------------

fn best_pr(prs: &[PullRequest], branch: &str) -> Option<PullRequest> {
    let open = |pr: &PullRequest| matches!(pr.state, PrState::Open | PrState::Draft);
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
    let owner = state.project_owner(p).await;
    let nodes: HashMap<NodeId, _> = match owner {
        Some(u) => db::nodes::list_for_user(&state.db, u).await?,
        None => db::nodes::list(&state.db).await?,
    }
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
                    .map(|d| d.2.clone())
            };
            let read = async || {
                let files = code::uncommitted_files(state, p, &s.branch).await?;
                ApiResult::Ok((files, code::unfinished(state, p, &s.branch).await?))
            };
            let found = match known {
                Some(d) => d,
                None => match read().await {
                    // Depends on who has the branch.
                    Ok(d) if matches!(&d.1, Some(u) if u.kind == UnfinishedKind::Rebase) => d,
                    Ok(d) => {
                        let mut cache = state.branches.0.dirty.lock().unwrap();
                        cache.insert(key, (s.seq, tip, d.clone()));
                        d
                    }
                    Err(e) => {
                        tracing::warn!(branch = %s.branch, error = %e, "reading uncommitted work failed");
                        (0, None)
                    }
                },
            };
            (s, found)
        })
        .buffer_unordered(4)
        .collect()
        .await;
    Ok(found
        .into_iter()
        .filter(|(_, (files, unfinished))| *files > 0 || unfinished.is_some())
        .map(|(s, (files, unfinished))| {
            let node = s.created_by_node.and_then(|id| nodes.get(&id));
            let info = UncommittedInfo {
                files,
                node_name: node.map(|n| n.name.clone()),
                node_online: node
                    .is_some_and(|n| matches!(n.status, NodeStatus::Online | NodeStatus::Draining)),
                synced_at: s.created_at,
                unfinished,
            };
            (s.branch, info)
        })
        .collect())
}

pub async fn graph(state: &AppState, p: &Project) -> ApiResult<BranchGraph> {
    let db = &state.db;
    if let Err(e) = crate::observe::observe(state, p.id, None).await {
        tracing::warn!(project = %p.id, error = %e, "looking for merges failed");
    }
    let moves = crate::observe::moves(state, p.id).await?;
    // Turnout's reviewers are not the user's chats.
    let mut blocks = db::blocks::list_for_project(db, p.id).await?;
    blocks.retain(|b| !b.reviewer);
    let dependencies = db::blocks::deps_for_project(db, p.id).await?;
    let leases = db::leases::list_for_project(db, p.id).await?;
    let prs = db::prs::list_for_project(db, p.id).await?;
    let merges = db::merges::list_for_project(db, p.id).await?;
    let archived = db::archive::list_for_project(db, p.id).await?;
    let mut stale_archive: Vec<String> = Vec::new();
    let mut checks = db::checks::list_for_project(db, p.id).await?;
    let mut reconciles: HashMap<String, _> = db::merges::reconciles_in(db, p.id)
        .await?
        .into_iter()
        .map(|r| (r.branch.clone(), r))
        .collect();
    let mut follows: HashMap<String, _> = db::merges::follows_in(db, p.id)
        .await?
        .into_iter()
        .map(|f| (f.branch.clone(), f))
        .collect();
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
    let mut rewritten = history::rewrites(state, p.id, &tips)
        .await
        .unwrap_or_else(|e| {
            tracing::warn!(project = %p.id, error = %e, "looking for rewritten history failed");
            HashMap::new()
        });
    let mut pending: HashMap<String, _> = db::commits::list_for_project(db, p.id)
        .await?
        .into_iter()
        .map(|r| (r.branch, r.commit))
        .collect();
    let origin_tips = tips
        .origin
        .iter()
        .map(|(b, c)| (b.clone(), c.sha.clone()))
        .collect();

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
        // A branch brought up to date with its parent (or main) is an update, not a merge of its own.
        let parent_of = |base: &str| {
            rows.get(base)
                .and_then(|r| r.parent_branch.as_deref())
                .unwrap_or(&p.default_branch)
        };
        let own_merges: Vec<_> = merges
            .iter()
            .filter(|m| {
                m.merge.head == branch
                    && branch != p.default_branch
                    && parent_of(&m.merge.base) != branch
            })
            .collect();
        // Merged only as long as nothing was added to the branch afterwards.
        let merged_into = own_merges
            .last()
            .filter(|m| {
                let tip = head.as_ref().or(origin.as_ref());
                tip.is_some_and(|c| c.sha == m.head_commit)
            })
            .map(|m| m.merge.clone());
        let merges_of: Vec<_> = own_merges.iter().map(|m| m.merge.clone()).collect();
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
        // Archived until work comes: a chat at work, uncommitted files or another tip end it. The
        // default branch is never away (it became the default after it was archived, say).
        let archived_at = archived.get(&branch).and_then(|a| {
            let busy = blocks.iter().any(|b| is_busy(b.status)) || dirty.is_some();
            let moved = a.tip.is_some() && a.tip.as_deref() != tip.as_ref().map(|c| c.sha.as_str());
            if busy || moved || branch == p.default_branch {
                stale_archive.push(branch.clone());
                None
            } else {
                Some(a.archived_at)
            }
        });
        let pending_commit = pending.remove(&branch);
        let created_at = row.map(|r| r.created_at);
        let last_activity_at = blocks
            .iter()
            .map(|b| b.updated_at)
            .chain(tip.as_ref().map(|c| c.committed_at))
            .chain(dirty.as_ref().map(|d| d.synced_at))
            .chain(created_at)
            .max()
            .unwrap_or(0);
        let origin_rewritten = rewritten.remove(&branch);
        let (behind_origin, ahead_origin) = match origin_rewritten {
            Some(_) => (0, 0),
            None => counted.unwrap_or_default(),
        };
        let reconcile = reconciles.remove(&branch).map(|r| LaneReconcile {
            block_id: r.block_id,
            source: r.source_name(),
            from: (r.kind == db::merges::Kind::Merge).then(|| r.source.clone()),
            paths: r.paths,
            approve: r.approve,
            then: r.queue,
            since: r.created_at,
        });
        let follow = follows.remove(&branch).map(|f| FollowBase {
            base: f.base,
            conflicts: f.conflicts,
        });
        BranchLane {
            reconcile,
            follow,
            check: checks.remove(&branch),
            parent_branch: row
                .and_then(|r| r.parent_branch.clone())
                .or_else(|| blocks.iter().find_map(|b| b.parent_branch.clone())),
            lease: leases.iter().find(|l| l.branch == branch).cloned(),
            pr: best_pr(&prs, &branch),
            branch,
            blocks,
            incoming: None,
            restack: None,
            behind_origin,
            ahead_origin,
            merged_into,
            merges: merges_of,
            archived_at,
            on_origin,
            origin_rewritten,
            on_hub,
            tip,
            pending_commit,
            dirty,
            created_at,
            last_activity_at,
        }
    });
    // A branch that Turnout deleted after the one-shot subagents on it were done is no lane.
    let (lanes, gone): (Vec<BranchLane>, Vec<BranchLane>) = lanes.partition(|l| {
        l.on_hub
            || l.on_origin
            || l.lease.is_some()
            || l.blocks.is_empty()
            || !l.blocks.iter().all(finished_one_shot)
    });
    let cleaned_up = gone.into_iter().flat_map(|l| l.blocks).collect();
    let mut lanes = lanes;
    // New work ended these archives.
    for branch in stale_archive {
        db::archive::clear(db, p.id, &branch).await?;
    }
    crate::collab::annotate(state, p, &mut lanes, &origin_tips).await;
    let tags = crate::collab::tags(state, p.id, &lanes).await;
    Ok(BranchGraph {
        project_id: p.id,
        lanes,
        dependencies,
        branches,
        tags,
        moves,
        cleaned_up,
    })
}

/// A chat that is at work or about to be: it has the branch in use.
pub fn is_busy(s: BlockStatus) -> bool {
    matches!(
        s,
        BlockStatus::Running | BlockStatus::NeedsApproval | BlockStatus::QueuedForLease
    )
}

/// A subagent that did its task and is done ([`turnout_protocol::model::StartedBy`]).
pub fn finished_one_shot(b: &Block) -> bool {
    b.started_by
        .as_ref()
        .is_some_and(|s| !s.persistent && !s.detached)
        && b.work.is_none()
        && matches!(
            b.status,
            BlockStatus::Completed | BlockStatus::Failed | BlockStatus::Stopped
        )
}

/// Commits along the first parents the line of a parent is followed back for.
const MAINLINE: u32 = 5000;

/// The commits of some lanes for the timeline ([`turnout_protocol::api::LaneCommits`]). Per
/// branch: its first-parent line back to the first commit on its parent's first-parent line
/// (parent: recorded, else its chats', else the default branch). The default branch has no
/// parent: its latest commits. Branches neither the Hub nor origin has are left out.
pub async fn lane_commits(
    state: &AppState,
    p: &Project,
    branches: &[String],
    limit: Option<u32>,
) -> ApiResult<Vec<LaneCommits>> {
    let limit = limit
        .unwrap_or(GRAPH_COMMITS_LIMIT)
        .clamp(1, GRAPH_COMMITS_MAX);
    let tips = state.repos.branch_tips(p.id).await?;
    let tip = |b: &str| {
        tips.heads
            .get(b)
            .or_else(|| tips.origin.get(b))
            .map(|c| c.sha.clone())
    };
    let rows: HashMap<String, BranchRow> = db::branches::list_for_project(&state.db, p.id)
        .await?
        .into_iter()
        .map(|r| (r.branch.clone(), r))
        .collect();
    let blocks = db::blocks::list_for_project(&state.db, p.id).await?;
    let mut mainlines: HashMap<String, HashSet<String>> = HashMap::new();
    let mut out = Vec::new();
    for branch in branches.iter().collect::<BTreeSet<_>>() {
        let Some(sha) = tip(branch) else { continue };
        let parent = rows
            .get(branch)
            .and_then(|r| r.parent_branch.clone())
            .or_else(|| {
                blocks
                    .iter()
                    .filter(|b| b.branch == *branch)
                    .find_map(|b| b.parent_branch.clone())
            })
            .filter(|b| b != branch)
            .unwrap_or_else(|| p.default_branch.clone());
        let stop = match (*branch != p.default_branch)
            .then(|| tip(&parent))
            .flatten()
        {
            Some(from) => match mainlines.get(&from) {
                Some(s) => s.clone(),
                None => {
                    let s = state.repos.first_parents(p.id, &from, MAINLINE).await?;
                    mainlines.insert(from, s.clone());
                    s
                }
            },
            None => HashSet::new(),
        };
        let (commits, more) = state.repos.lane_commits(p.id, &sha, &stop, limit).await?;
        out.push(LaneCommits {
            branch: branch.clone(),
            commits,
            more,
        });
    }
    // Hydrate cached commit-level CI from SQLite immediately (never block on forge HTTP),
    // and trigger a rate-limited background refresh for visible commits.
    let mut visible: Vec<(String, i64)> = Vec::new();
    let mut shas: Vec<String> = Vec::new();
    for lane in &out {
        for c in &lane.commits {
            shas.push(c.sha.clone());
            visible.push((c.sha.clone(), c.at));
        }
    }
    if !shas.is_empty() {
        match db::commit_ci::get_for_shas(&state.db, p.id, &shas).await {
            Ok(cached) => {
                for lane in &mut out {
                    for c in &mut lane.commits {
                        c.ci = cached.get(&c.sha).and_then(|r| r.ci.clone());
                    }
                }
            }
            Err(e) => {
                tracing::warn!(project = %p.id, error = %e, "reading cached commit_ci failed");
            }
        }
        crate::forge::sync::schedule_commit_ci(state.clone(), p.clone(), visible);
    }
    Ok(out)
}
