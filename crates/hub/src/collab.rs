//! Working with others, on the timeline (`docs/Git.md`, "Working with others", "Small repairs").
//! [`annotate`] adds to the lanes of [`crate::branches::graph`]:
//!
//! * `incoming`: commits that came in on `origin/<branch>`, by whom, and how "Bring in" takes them:
//!   rebase when the branch's own commits were never published and contain no merge, merge
//!   otherwise, or always merge once the user chose that for the project ([`bring_in`]).
//! * `merged_into` for branches whose changes are in their base, or else in the default branch, as
//!   other commits (squash or rebase merges, any host, with or without a pull request).
//! * `restack`: the branch was started from a parent that went into another branch that way, so
//!   its own commits can move there (`git rebase --onto`, see `scheduler/collab.rs`).
//!
//! [`tags`] lists tags made in folders. Everything git is in `git/collab.rs`, remembered by commit.

use crate::{git::collab::IncomingCommits, state::AppState};
use std::collections::{BTreeMap, HashMap};
use turnout_protocol::{
    api::{BranchLane, BranchMerge},
    collab::{BringIn, GraphTag, Incoming, Restack},
    ids::ProjectId,
    model::{PrState, Project},
};

/// Tags shown at most.
const TAGS: usize = 30;

/// The way the user chose for the project, if not Turnout's default.
pub async fn bring_in(db: &sqlx::SqlitePool, p: ProjectId) -> anyhow::Result<Option<BringIn>> {
    let way: Option<String> =
        sqlx::query_scalar("SELECT way FROM project_bring_in WHERE project_id = ?")
            .bind(p.to_string())
            .fetch_optional(db)
            .await?;
    Ok(match way.as_deref() {
        Some("merge") => Some(BringIn::Merge),
        Some("rebase") => Some(BringIn::Rebase),
        _ => None,
    })
}

pub async fn set_bring_in(
    db: &sqlx::SqlitePool,
    p: ProjectId,
    way: Option<BringIn>,
) -> anyhow::Result<()> {
    let q = match way {
        Some(w) => sqlx::query(
            "INSERT INTO project_bring_in (project_id, way) VALUES (?, ?)
             ON CONFLICT(project_id) DO UPDATE SET way = excluded.way",
        )
        .bind(p.to_string())
        .bind(w.as_str()),
        None => {
            sqlx::query("DELETE FROM project_bring_in WHERE project_id = ?").bind(p.to_string())
        }
    };
    q.execute(db).await?;
    Ok(())
}

/// Turnout's default: rebase what only Turnout has, merge anything else. `None`: nothing of the
/// branch's own, it moves on.
pub fn rule(found: &IncomingCommits) -> Option<BringIn> {
    if found.own == 0 {
        return None;
    }
    Some(match found.can_rebase {
        true => BringIn::Rebase,
        false => BringIn::Merge,
    })
}

/// What "Bring in" does in a project where the user chose `pref`.
pub fn way(found: &IncomingCommits, pref: Option<BringIn>) -> Option<BringIn> {
    match (rule(found)?, pref) {
        (BringIn::Rebase, Some(BringIn::Merge)) => Some(BringIn::Merge),
        (w, _) => Some(w),
    }
}

fn merged_pr(l: &BranchLane) -> bool {
    l.pr.as_ref().is_some_and(|pr| pr.state == PrState::Merged)
}

/// Fill in `incoming`, `restack` and squash merges. `origin`: `origin/<branch>` tips. Whatever
/// fails leaves the lane as it was.
pub async fn annotate(
    state: &AppState,
    p: &Project,
    lanes: &mut [BranchLane],
    origin: &BTreeMap<String, String>,
) {
    let repos = &state.repos;
    let pref = bring_in(&state.db, p.id).await.unwrap_or_else(|e| {
        tracing::warn!(project = %p.id, error = %e, "reading how to bring in commits failed");
        None
    });
    let warn = |what: &str, branch: &str, e: anyhow::Error| {
        tracing::warn!(project = %p.id, %branch, error = %e, "{what} failed");
    };
    let hub_tip = |l: &BranchLane| {
        l.on_hub
            .then(|| l.tip.as_ref().map(|c| c.sha.clone()))
            .flatten()
    };
    for l in lanes.iter_mut() {
        let (Some(ours), Some(theirs)) = (hub_tip(l), origin.get(&l.branch)) else {
            continue;
        };
        // A rewritten lane has its own choices (`origin_rewritten`).
        if l.behind_origin <= 0 || l.origin_rewritten.is_some() {
            continue;
        }
        match repos.incoming(p.id, &ours, theirs).await {
            Ok(Some(found)) => {
                l.incoming = Some(Incoming {
                    commits: found.commits,
                    authors: found.authors.clone(),
                    way: way(&found, pref),
                    can_rebase: found.can_rebase,
                })
            }
            Ok(None) => {}
            Err(e) => warn("reading new commits", &l.branch, e),
        }
    }

    // Where each branch's work goes: its parent, else the default branch; origin's copy first,
    // since that is where hosts squash.
    let tips: HashMap<String, (Option<String>, Option<String>)> = lanes
        .iter()
        .map(|l| {
            (
                l.branch.clone(),
                (origin.get(&l.branch).cloned(), hub_tip(l)),
            )
        })
        .collect();
    let base_of = |l: &BranchLane| -> String {
        l.parent_branch
            .clone()
            .filter(|b| *b != l.branch && tips.contains_key(b))
            .unwrap_or_else(|| p.default_branch.clone())
    };
    let tips_of = |b: &str| -> Vec<String> {
        let Some((o, h)) = tips.get(b) else {
            return vec![];
        };
        let mut v: Vec<String> = o.iter().cloned().collect();
        v.extend(h.iter().filter(|h| Some(*h) != o.as_ref()).cloned());
        v
    };
    for l in lanes.iter_mut() {
        if l.branch == p.default_branch || l.merged_into.is_some() || merged_pr(l) {
            continue;
        }
        let Some(tip) = hub_tip(l) else { continue };
        // Its parent, then the default branch: a stacked branch is often squashed straight into
        // main, and the branches started from it then move onto main.
        let mut bases = vec![base_of(l)];
        if bases[0] != p.default_branch {
            bases.push(p.default_branch.clone());
        }
        'found: for base in bases {
            for base_tip in tips_of(&base) {
                match repos.already_in(p.id, &tip, &base_tip).await {
                    Ok(Some((commit, merged_at))) => {
                        l.merged_into = Some(BranchMerge {
                            head: l.branch.clone(),
                            base,
                            commit,
                            merged_at,
                            block_id: None,
                        });
                        break 'found;
                    }
                    Ok(None) => {}
                    Err(e) => warn("looking for a squash merge", &l.branch, e),
                }
            }
        }
    }

    // Branches started from one that went elsewhere as other commits.
    let gone: HashMap<String, (String, String)> = lanes
        .iter()
        .filter(|l| l.branch != p.default_branch)
        .filter_map(|l| {
            let into = match (&l.merged_into, merged_pr(l)) {
                (Some(m), _) => m.base.clone(),
                (None, true) => p.default_branch.clone(),
                _ => return None,
            };
            let tip = l.tip.as_ref()?.sha.clone();
            Some((l.branch.clone(), (tip, into)))
        })
        .collect();
    for l in lanes.iter_mut() {
        if l.merged_into.is_some() || merged_pr(l) {
            continue;
        }
        let (Some(parent), Some(tip)) = (l.parent_branch.clone(), hub_tip(l)) else {
            continue;
        };
        let Some((parent_tip, onto)) = gone.get(&parent) else {
            continue;
        };
        if *onto == l.branch {
            continue;
        }
        let Some(onto_tip) = tips_of(onto).into_iter().next() else {
            continue;
        };
        match repos.stacked(p.id, &tip, parent_tip, &onto_tip).await {
            Ok(Some((_, commits))) => {
                l.restack = Some(Restack {
                    parent,
                    onto: onto.clone(),
                    commits,
                })
            }
            Ok(None) => {}
            Err(e) => warn("looking at a stacked branch", &l.branch, e),
        }
    }
}

/// Tags made in folders (the Hub fetches none from origin), each on the first lane that has it.
pub async fn tags(state: &AppState, p: ProjectId, lanes: &[BranchLane]) -> Vec<GraphTag> {
    let found = match state.repos.tags(p, TAGS).await {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!(project = %p, error = %e, "listing tags failed");
            return vec![];
        }
    };
    let mut out = Vec::with_capacity(found.len());
    for (name, commit, at) in found {
        let has = state
            .repos
            .branches_with(p, &commit)
            .await
            .unwrap_or_default();
        let branch = lanes
            .iter()
            .find(|l| has.contains(&l.branch))
            .map(|l| l.branch.clone());
        out.push(GraphTag {
            name,
            commit,
            branch,
            at,
        });
    }
    out
}
