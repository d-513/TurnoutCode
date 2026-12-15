//! Nothing is lost: when a branch moves other than forward, the Hub keeps where it was as an
//! undo point, for [`UNDO_DAYS`] days, with the uncommitted work of that moment. Every message
//! given to an agent remembers the same about its branch, so going back to it can put the files
//! back too.
//!
//! Also what the Hub last saw on origin ([`SEEN_REFS`]): when origin's branch no longer contains
//! it, its history was rewritten there ([`rewrites`]), and the Push button pushes with lease only
//! when the branch was rewritten here and origin still has exactly that ([`push`]).
//!
//! Moving a branch, which needs its folder, is `scheduler/undo.rs`.
//!
//! [`SEEN_REFS`]: crate::git::history::SEEN_REFS

use crate::{
    db::{self, undo::UndoRow},
    git::{history::undo_ref, refs::Fetched},
    state::AppState,
};
use std::collections::HashMap;
use turnout_protocol::{
    api::{OriginRewrite, UNDO_DAYS},
    cas::CasManifest,
    ids::ProjectId,
    model::{Block, UndoReason},
    now_ms,
    rpc::UserMessage,
};

const ORIGIN: &str = "refs/remotes/origin/";
const DAY_MS: i64 = 24 * 3600 * 1000;

/// A branch as it is somewhere: a commit, and uncommitted work on top of it.
#[derive(Clone, Debug, PartialEq)]
pub struct BranchState {
    pub commit: String,
    pub manifest: Option<CasManifest>,
}

impl BranchState {
    /// Same commit and same files: moving there changes nothing.
    pub fn same_as(&self, o: &BranchState) -> bool {
        let files = |s: &BranchState| {
            s.manifest
                .as_ref()
                .filter(|m| !m.is_empty())
                .map(|m| (m.files.clone(), m.deleted.clone(), m.env_files.clone()))
        };
        self.commit == o.commit && files(self) == files(o)
    }

    /// The snapshot that puts a folder of `branch` into this state.
    pub fn snapshot(&self, branch: &str) -> CasManifest {
        let mut m = self.manifest.clone().unwrap_or_default();
        m.branch = branch.to_owned();
        m.base_commit = self.commit.clone();
        m
    }

    pub fn files(&self) -> u32 {
        self.manifest
            .as_ref()
            .map_or(0, |m| (m.files.len() + m.deleted.len()) as u32)
    }
}

/// Where `branch` is now, as far as the Hub knows: its tip, with the newest snapshot if that has
/// anything and was taken on that tip (an older one is about to be replaced). `None`: the Hub
/// doesn't have the branch.
pub async fn current(
    state: &AppState,
    p: ProjectId,
    branch: &str,
) -> anyhow::Result<Option<BranchState>> {
    let Some(commit) = state
        .repos
        .rev_parse(p, &format!("refs/heads/{branch}"))
        .await?
    else {
        return Ok(None);
    };
    let manifest = db::leases::latest_snapshot(&state.db, p, branch)
        .await?
        .map(|(_, m)| m)
        .filter(|m| !m.is_empty() && m.base_commit == commit);
    Ok(Some(BranchState { commit, manifest }))
}

/// Keep `at` as an undo point of `branch`.
pub async fn keep(
    state: &AppState,
    p: ProjectId,
    branch: &str,
    at: &BranchState,
    reason: UndoReason,
    by: Option<String>,
) -> anyhow::Result<UndoRow> {
    let mut row = UndoRow {
        id: uuid::Uuid::now_v7().to_string(),
        project_id: p,
        branch: branch.to_owned(),
        commit: at.commit.clone(),
        manifest: at.manifest.clone().filter(|m| !m.is_empty()),
        reason,
        by,
        created_at: now_ms(),
    };
    // One per millisecond and branch.
    for _ in 0..8 {
        let name = undo_ref(branch, row.created_at);
        state.repos.set_ref(p, &name, &row.commit).await?;
        match db::undo::insert(&state.db, &row).await {
            Ok(()) => {
                tracing::info!(%branch, commit = %row.commit, reason = %reason, "kept an undo point");
                return Ok(row);
            }
            Err(sqlx::Error::Database(e)) if e.is_unique_violation() => row.created_at += 1,
            Err(e) => {
                state.repos.delete_ref(p, &name).await?;
                return Err(e.into());
            }
        }
    }
    anyhow::bail!("could not keep an undo point of {branch}")
}

/// Like [`keep`], for code that goes on whatever happens.
pub async fn keep_or_log(
    state: &AppState,
    p: ProjectId,
    branch: &str,
    at: &BranchState,
    reason: UndoReason,
    by: Option<String>,
) {
    if let Err(e) = keep(state, p, branch, at, reason, by).await {
        tracing::warn!(%branch, error = %e, "keeping an undo point failed");
    }
}

/// Undo points and message states older than [`UNDO_DAYS`] go.
pub async fn expire(state: &AppState) -> anyhow::Result<()> {
    let before = now_ms() - i64::from(UNDO_DAYS) * DAY_MS;
    for u in db::undo::older_than(&state.db, before).await? {
        if state.repos.exists(u.project_id).await {
            state
                .repos
                .delete_ref(u.project_id, &undo_ref(&u.branch, u.created_at))
                .await
                .ok();
        }
        db::undo::delete(&state.db, &u.id).await?;
    }
    db::undo::forget_messages_before(&state.db, before).await?;
    Ok(())
}

/// A node replaced branches that it pushed (rebase, amend, reset): keep where they were.
/// `before` and `after`: the Hub's branches around the push.
pub async fn replaced_by_node(
    state: &AppState,
    p: ProjectId,
    node_name: &str,
    before: &std::collections::BTreeMap<String, String>,
    after: &std::collections::BTreeMap<String, String>,
) -> anyhow::Result<()> {
    for (branch, old) in before {
        let Some(new) = after.get(branch).filter(|n| *n != old) else {
            continue;
        };
        if state.repos.is_ancestor(p, old, new).await? {
            continue;
        }
        let snapshot = db::leases::latest_snapshot(&state.db, p, branch).await?;
        let manifest = snapshot.map(|(_, m)| m).filter(|m| m.base_commit == *old);
        let at = BranchState {
            commit: old.clone(),
            manifest,
        };
        let by = db::blocks::list_for_branch(&state.db, p, branch)
            .await?
            .into_iter()
            .filter(|b| b.status == turnout_protocol::model::BlockStatus::Running)
            .max_by_key(|b| b.updated_at)
            .map_or_else(|| node_name.to_owned(), |b| b.title);
        keep(state, p, branch, &at, UndoReason::Rewritten, Some(by)).await?;
    }
    Ok(())
}

/// After a fetch: what the Hub last saw on origin is what both have, so it moves on once the
/// branch here has all of origin's. Commits that only origin had before it was rewritten are kept
/// as an undo point.
pub async fn after_fetch(state: &AppState, p: ProjectId, f: &Fetched) -> anyhow::Result<()> {
    let repos = &state.repos;
    let heads = repos.list_branches(p).await?;
    let origin = repos.list_refs(p, ORIGIN).await?;
    let seen = repos.all_seen(p).await?;
    for (branch, o) in &origin {
        let Some(h) = heads.get(branch) else {
            continue;
        };
        let new = match seen.get(branch) {
            Some(s) if s == o => None,
            _ if repos.is_ancestor(p, o, h).await? => Some(o.clone()),
            Some(_) => None,
            None => repos.merge_base(p, h, o).await?,
        };
        if let Some(sha) = new {
            repos.set_seen(p, branch, &sha).await?;
        }
    }
    for (branch, old) in &f.replaced {
        let Some(new) = origin.get(branch) else {
            continue;
        };
        if repos.is_ancestor(p, old, new).await?
            || heads.contains_key(branch) && repos.is_ancestor(p, old, &heads[branch]).await?
        {
            continue;
        }
        let at = BranchState {
            commit: old.clone(),
            manifest: None,
        };
        let by = Some("origin".to_owned());
        keep(state, p, branch, &at, UndoReason::RewrittenOnOrigin, by).await?;
    }
    Ok(())
}

/// Branches whose history was rewritten on origin, for the graph.
pub async fn rewrites(
    state: &AppState,
    p: ProjectId,
    tips: &crate::git::refs::Tips,
) -> anyhow::Result<HashMap<String, OriginRewrite>> {
    let mut out = HashMap::new();
    for (branch, s) in state.repos.all_seen(p).await? {
        let (Some(h), Some(o)) = (tips.heads.get(&branch), tips.origin.get(&branch)) else {
            continue;
        };
        if let Some(r) = rewrite_of(state, p, &h.sha, &o.sha, &s).await? {
            out.insert(branch, r);
        }
    }
    Ok(out)
}

/// The same for one branch.
pub async fn rewrite(
    state: &AppState,
    p: ProjectId,
    branch: &str,
) -> anyhow::Result<Option<OriginRewrite>> {
    let repos = &state.repos;
    let head = repos.rev_parse(p, &format!("refs/heads/{branch}")).await?;
    let origin = repos.rev_parse(p, &format!("{ORIGIN}{branch}")).await?;
    let seen = repos.seen(p, branch).await?;
    match (head, origin, seen) {
        (Some(h), Some(o), Some(s)) => rewrite_of(state, p, &h, &o, &s).await,
        _ => Ok(None),
    }
}

/// Rewritten on origin: origin no longer has what both had. Rewritten here, and origin got new
/// commits since: a push with lease would throw them away. Either way the branch isn't simply
/// ahead or behind.
async fn rewrite_of(
    state: &AppState,
    p: ProjectId,
    head: &str,
    origin: &str,
    seen: &str,
) -> anyhow::Result<Option<OriginRewrite>> {
    let repos = &state.repos;
    if repos.is_ancestor(p, head, origin).await? || repos.is_ancestor(p, origin, head).await? {
        return Ok(None);
    }
    let on_origin = !repos.is_ancestor(p, seen, origin).await?;
    let here = !repos.is_ancestor(p, seen, head).await?;
    if !on_origin && (!here || seen == origin) {
        return Ok(None); // diverged as usual, or a push with lease does it
    }
    let not = |c: &str| format!("^{c}");
    Ok(Some(OriginRewrite {
        here: !on_origin,
        mine: repos
            .never_on_origin(p, head, origin, Some(seen))
            .await?
            .len() as u32,
        theirs: repos.count(p, &[origin, &not(head)]).await?,
        dropped: repos.count(p, &[seen, &not(origin)]).await?,
    }))
}

/// Why a push of `branch` would throw away somebody's commits on origin.
fn would_lose(branch: &str, here: bool) -> String {
    let what = match here {
        true => format!(
            "{branch} was rewritten here, and origin got new commits since Turnout last saw it"
        ),
        false => format!("The history of {branch} was rewritten on origin"),
    };
    format!(
        "{what}, so pushing would throw away commits there. Choose on the branch: take theirs \
         and put your commits on top, take theirs, or keep yours."
    )
}

/// The Push button. Pushes with lease when the branch was rewritten here (rebase, amend, going
/// back) and origin still has exactly what the Hub last saw there; what it replaces is kept as
/// an undo point first. Returns the commits replaced on origin.
pub async fn push(state: &AppState, p: ProjectId, branch: &str) -> anyhow::Result<u32> {
    let repos = &state.repos;
    let tip = repos.rev_parse(p, &format!("refs/heads/{branch}")).await?;
    let origin = repos.rev_parse(p, &format!("{ORIGIN}{branch}")).await?;
    let seen = repos.seen(p, branch).await?;
    let mut lease = None;
    if let (Some(tip), Some(o)) = (&tip, &origin)
        && !repos.is_ancestor(p, o, tip).await?
        && let Some(s) = &seen
    {
        if !repos.is_ancestor(p, s, o).await? {
            anyhow::bail!("{}", would_lose(branch, false));
        }
        if !repos.is_ancestor(p, s, tip).await? {
            if s != o {
                anyhow::bail!("{}", would_lose(branch, true));
            }
            lease = Some(s.clone());
        }
    }
    let mut replaced = 0;
    if let (Some(s), Some(tip)) = (&lease, &tip) {
        replaced = repos.count(p, &[s, &format!("^{tip}")]).await?;
        let at = BranchState {
            commit: s.clone(),
            manifest: None,
        };
        keep(state, p, branch, &at, UndoReason::ReplacedOnOrigin, None).await?;
    }
    repos.push_origin(p, branch, lease.as_deref()).await?;
    if let Some(tip) = &tip {
        repos.set_seen(p, branch, tip).await?;
    }
    Ok(replaced)
}

/// Each message given to an agent remembers where its branch was.
pub async fn remember_messages(
    state: &AppState,
    b: &Block,
    messages: &[UserMessage],
) -> anyhow::Result<()> {
    if messages.is_empty() {
        return Ok(());
    }
    let at = match current(state, b.project_id, &b.branch).await? {
        Some(s) => Some(s),
        // A new branch starts from its parent.
        None => match &b.parent_branch {
            Some(parent) => {
                state
                    .repos
                    .tip(b.project_id, parent)
                    .await?
                    .map(|commit| BranchState {
                        commit,
                        manifest: None,
                    })
            }
            None => None,
        },
    };
    let Some(at) = at else {
        return Ok(());
    };
    let now = now_ms();
    for m in messages {
        let s = db::undo::MessageState {
            event_id: m.event_id,
            block_id: b.id,
            project_id: b.project_id,
            branch: b.branch.clone(),
            commit: at.commit.clone(),
            manifest: at.manifest.clone().filter(|m| !m.is_empty()),
            created_at: now,
        };
        db::undo::remember(&state.db, &s).await?;
    }
    Ok(())
}

/// `YYYY-MM-DD` of a time in ms (UTC).
pub fn date(ms: i64) -> String {
    // Howard Hinnant's days_from_civil, backwards.
    let z = ms.div_euclid(DAY_MS) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    #[test]
    fn dates() {
        assert_eq!(super::date(0), "1970-01-01");
        assert_eq!(super::date(1_765_800_000_000), "2025-12-15");
        assert_eq!(super::date(951_782_400_000), "2000-02-29");
    }
}
