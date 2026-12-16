//! What happened to the branches, read from Git history rather than from who did it.
//!
//! The Hub records the merges it makes itself (`scheduler/merge.rs`), but agents merge with
//! plain `git` in their folders (on their own branch or one they opened), fast-forward, and
//! people merge on origin. [`observe`] compares every branch with where it was when the Hub last
//! looked (`seen_heads`) and records a merge for each other branch whose tip came into it
//! (`branch_merges`, deduplicated by `(head, base, head_commit)`): through a merge commit, or by a
//! fast-forward onto a branch that existed before. Not counted: the default branch or the
//! receiving branch's parent coming in (that is bringing it up to date), and a tip that was in
//! the default branch or that parent already (it came along with them). The chat is named when
//! one is clearly at it: the one that has the branch open, else the one working on it.
//!
//! [`moves`] lists chats that went from one branch to another (`Moved` events).
//!
//! It runs before `BranchesChanged` is sent, after a node's push and before the graph is read,
//! so it doesn't matter which way a branch moved.

use crate::{db, git::observe::Mainline, state::AppState};
use std::{
    collections::{BTreeMap, HashSet},
    sync::LazyLock,
};
use turnout_protocol::{
    api::{BranchMerge, ChatMove},
    events::ServerEvent,
    ids::{BlockId, NodeId, ProjectId},
    model::{BlockStatus, SessionPayload},
    now_ms,
};

/// Commits of a branch read at most per look.
const MAINLINE: usize = 1000;
/// A chat counts as the one that merged when it was busy this close to the merge.
const NEAR_MS: i64 = 5 * 60_000;

static ONE: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(Default::default);

/// Record what moved since the last look. `before`: the branches before a push from `node`,
/// for branches the Hub hasn't looked at yet. Returns whether a merge was recorded.
pub async fn observe(
    state: &AppState,
    p: ProjectId,
    before: Option<(&BTreeMap<String, String>, NodeId)>,
) -> anyhow::Result<bool> {
    let _one = ONE.lock().await;
    if !state.repos.exists(p).await {
        return Ok(false);
    }
    let Some(project) = db::projects::get(&state.db, p).await? else {
        return Ok(false);
    };
    let tips = state.repos.branch_tips(p).await?;
    let origin: BTreeMap<String, String> = tips
        .origin
        .iter()
        .map(|(b, c)| (b.clone(), c.sha.clone()))
        .collect();
    let heads: BTreeMap<String, String> = tips
        .heads
        .iter()
        .map(|(b, c)| (b.clone(), c.sha.clone()))
        .collect();
    // Origin's branches count as ones that can be merged, the Hub's copy first.
    let mut now = heads.clone();
    for (b, c) in &tips.origin {
        now.entry(b.clone()).or_insert_with(|| c.sha.clone());
    }
    let mut old = db::merges::seen_heads(&state.db, p).await?;
    if let Some((before, _)) = before {
        for (b, sha) in before {
            old.entry(b.clone()).or_insert_with(|| sha.clone());
        }
    }
    if old == now {
        return Ok(false);
    }
    let mut found = false;
    if !old.is_empty() {
        let look = Look {
            state,
            p,
            default: &project.default_branch,
            old: &old,
            now: &now,
            origin: &origin,
            node: before.map(|(_, n)| n),
        };
        found = look.all(&heads).await;
    } else if let Some(main) = now.get(&project.default_branch) {
        // The first look: what is in the default branch through a merge.
        let look = Look {
            state,
            p,
            default: &project.default_branch,
            old: &old,
            now: &now,
            origin: &origin,
            node: None,
        };
        for (head, tip) in now.iter().filter(|(b, _)| **b != project.default_branch) {
            if tip == main {
                continue;
            }
            match look.appeared(head, tip, &project.default_branch).await {
                Ok(n) => found |= n,
                Err(e) => tracing::warn!(project = %p, %head, error = %e, "reading merges failed"),
            }
        }
    }
    let mut tx = db::begin_write(&state.db).await?;
    db::merges::set_seen_heads(&mut tx, p, &now).await?;
    tx.commit().await?;
    Ok(found)
}

/// One look at a project: where the branches were, are, and are on origin.
struct Look<'a> {
    state: &'a AppState,
    p: ProjectId,
    default: &'a str,
    old: &'a BTreeMap<String, String>,
    now: &'a BTreeMap<String, String>,
    origin: &'a BTreeMap<String, String>,
    node: Option<NodeId>,
}

impl Look<'_> {
    async fn all(&self, heads: &BTreeMap<String, String>) -> bool {
        let mut moved: Vec<&String> = heads
            .iter()
            .filter(|(b, sha)| self.old.get(*b) != Some(*sha))
            .map(|(b, _)| b)
            .collect();
        moved.sort_by_key(|b| (*b != self.default, (*b).clone()));
        let mut found = false;
        for base in &moved {
            match self.moved(base).await {
                Ok(n) => found |= n,
                Err(e) => {
                    tracing::warn!(project = %self.p, %base, error = %e, "reading merges failed")
                }
            }
        }
        // A branch that arrives after the merge that took it in (a node pushes the branch it
        // merged after the branch it merged into).
        let unmoved: Vec<&String> = heads.keys().filter(|b| !moved.contains(b)).collect();
        for (head, tip) in self.now.iter().filter(|(b, _)| !self.old.contains_key(*b)) {
            for base in &unmoved {
                match self.appeared(head, tip, base).await {
                    Ok(true) => {
                        found = true;
                        break;
                    }
                    Ok(false) => {}
                    Err(e) => {
                        tracing::warn!(project = %self.p, %head, error = %e, "reading merges failed")
                    }
                }
            }
        }
        found
    }

    /// Merges into `base`, which moved.
    async fn moved(&self, base: &str) -> anyhow::Result<bool> {
        let new = &self.now[base];
        let was = self.old.get(base);
        let not: Vec<String> = match was {
            Some(w) => vec![w.clone()],
            None => self
                .old
                .values()
                .cloned()
                .collect::<HashSet<_>>()
                .into_iter()
                .collect(),
        };
        let line = self
            .state
            .repos
            .mainline_since(self.p, new, &not, MAINLINE)
            .await?;
        if line.is_empty() {
            return Ok(false);
        }
        let guard = self.guard(base).await?;
        let came = self
            .state
            .repos
            .tips_merged(self.p, new, was.map(String::as_str))
            .await?;
        let mut found = false;
        for (head, tip) in self.now.iter().filter(|(_, t)| came.contains(*t)) {
            // A fast-forward only of a branch that was there before, onto one that was too.
            let ff = self.old.contains_key(head) && was.is_some();
            found |= self.took(base, &guard, &line, head, tip, ff).await?;
        }
        Ok(found)
    }

    /// Whether the new branch `head` went into `base` before it was seen.
    async fn appeared(&self, head: &str, tip: &str, base: &str) -> anyhow::Result<bool> {
        let new = &self.now[base];
        if head == base || tip == new || !self.state.repos.is_ancestor(self.p, tip, new).await? {
            return Ok(false);
        }
        let line = self
            .state
            .repos
            .mainline_since(self.p, new, &[tip.to_owned()], MAINLINE)
            .await?;
        let guard = self.guard(base).await?;
        self.took(base, &guard, &line, head, tip, false).await
    }

    /// Branches whose coming into `base` is not a merge: the default branch and `base`'s parent,
    /// and their tips: what they have comes along with them.
    async fn guard(&self, base: &str) -> anyhow::Result<(Vec<String>, Vec<String>)> {
        let parent = parent_of(self.state, self.p, base)
            .await?
            .filter(|b| b != base);
        let names: Vec<String> = [Some(self.default.to_owned()), parent]
            .into_iter()
            .flatten()
            .collect();
        let tips = match base == self.default {
            true => vec![],
            false => names
                .iter()
                .filter_map(|b| self.now.get(b).cloned())
                .collect(),
        };
        Ok((names, tips))
    }

    /// Record `head` at `tip` as merged into `base` if one of the commits of `line` (`base`'s new
    /// first-parent line, oldest first) took it in. `ff`: also when `tip` is on that line.
    async fn took(
        &self,
        base: &str,
        (names, along): &(Vec<String>, Vec<String>),
        line: &[Mainline],
        head: &str,
        tip: &str,
        ff: bool,
    ) -> anyhow::Result<bool> {
        let (db, repos, p) = (&self.state.db, &self.state.repos, self.p);
        let new = &self.now[base];
        if head == base || names.iter().any(|n| n == head) {
            return Ok(false);
        }
        if !repos.is_ancestor(p, tip, new).await?
            || db::merges::merged_at_tip(db, p, head, tip).await?
        {
            return Ok(false);
        }
        for a in along {
            if repos.is_ancestor(p, tip, a).await? {
                return Ok(false);
            }
        }
        let took = if line.iter().any(|c| c.sha == tip) {
            // On `base`'s own line: a fast-forward, or `head` was started from `base`.
            ff.then(|| (tip.to_owned(), now_ms()))
        } else {
            let mut took = None;
            'merge: for c in line.iter().filter(|c| c.parents.len() > 1) {
                for other in &c.parents[1..] {
                    if repos.is_ancestor(p, tip, other).await? {
                        took = Some((c.sha.clone(), c.at));
                        break 'merge;
                    }
                }
            }
            took
        };
        let Some((commit, merged_at)) = took else {
            return Ok(false);
        };
        // One that came from origin wasn't made by a chat here.
        let from_origin = match self.origin.get(base) {
            Some(o) => repos.is_ancestor(p, &commit, o).await?,
            None => false,
        };
        let block_id = match from_origin {
            true => None,
            false => who(self.state, p, base, self.node, merged_at).await?,
        };
        let merge = BranchMerge {
            head: head.to_owned(),
            base: base.to_owned(),
            commit,
            merged_at,
            block_id,
        };
        if !db::merges::insert_seen(db, p, tip, &merge).await? {
            return Ok(false);
        }
        tracing::info!(project = %p, %head, %base, commit = %merge.commit, "merge seen");
        // As after a merge by the Hub: the chats of the branch are done.
        for b in db::blocks::list_for_branch(db, p, head).await? {
            if b.status == BlockStatus::Completed {
                db::blocks::set_status(db, b.id, BlockStatus::Merged, now_ms()).await?;
                if let Some(block) = db::blocks::get(db, b.id).await? {
                    self.state.emit(ServerEvent::BlockUpserted { block });
                }
            }
        }
        Ok(true)
    }
}

/// Where `branch` started: recorded, else its chats', else the default branch.
async fn parent_of(state: &AppState, p: ProjectId, branch: &str) -> anyhow::Result<Option<String>> {
    if let Some(r) = db::branches::get(&state.db, p, branch).await?
        && r.parent_branch.is_some()
    {
        return Ok(r.parent_branch);
    }
    let blocks = db::blocks::list_for_branch(&state.db, p, branch).await?;
    Ok(blocks.into_iter().find_map(|b| b.parent_branch))
}

/// The chat that merged into `base` at `at`, if one clearly did: the one that has it open, else
/// the only one at work on it (on `node`, when known).
async fn who(
    state: &AppState,
    p: ProjectId,
    base: &str,
    node: Option<NodeId>,
    at: i64,
) -> anyhow::Result<Option<BlockId>> {
    let db = &state.db;
    if at + NEAR_MS < now_ms() {
        return Ok(None); // history from before
    }
    if let Some(l) = db::leases::lock_on(db, p, base).await? {
        return Ok(Some(l.block_id));
    }
    let mut on: Vec<_> = db::blocks::list_for_branch(db, p, base)
        .await?
        .into_iter()
        .filter(|b| !b.reviewer)
        .filter(|b| node.is_none() || b.target_node_id == node)
        .collect();
    let busy: Vec<_> = on
        .iter()
        .filter(|b| matches!(b.status, BlockStatus::Running | BlockStatus::NeedsApproval))
        .map(|b| b.id)
        .collect();
    if busy.len() == 1 {
        return Ok(busy.first().copied());
    }
    if !busy.is_empty() {
        return Ok(None);
    }
    on.retain(|b| b.updated_at + NEAR_MS >= at && b.created_at <= at + NEAR_MS);
    Ok((on.len() == 1).then(|| on[0].id))
}

/// Chats that went from one branch to another, oldest first.
pub async fn moves(state: &AppState, p: ProjectId) -> anyhow::Result<Vec<ChatMove>> {
    let rows: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT e.block_id, e.payload_json, e.created_at FROM session_events e \
         JOIN blocks b ON b.id = e.block_id \
         WHERE b.project_id = ? AND e.event_type = 'moved' ORDER BY e.created_at, e.seq",
    )
    .bind(p.to_string())
    .fetch_all(&state.db)
    .await?;
    let mut out = Vec::new();
    for (block, json, at) in rows {
        let Ok(SessionPayload::Moved {
            from_branch,
            to_branch,
            ..
        }) = serde_json::from_str(&json)
        else {
            continue;
        };
        if from_branch != to_branch {
            out.push(ChatMove {
                block_id: block.parse()?,
                from_branch,
                to_branch,
                at,
            });
        }
    }
    Ok(out)
}
