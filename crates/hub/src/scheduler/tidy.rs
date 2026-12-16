//! Branches made for one-shot subagents (`spawn` without `persistent`, see [`super::agents`]).
//!
//! Once such a chat is finished (and nothing it started still works or reports to it), the
//! branch `spawn` made for it is deleted whole through [`Scheduler::delete_branches`] (never
//! `force`), as soon as nothing would be lost: no uncommitted work, no unfinished Git operation,
//! and no commit that is in no other branch. A branch with more is kept, the chat that started
//! it is told once, and it is tried again when branches move ([`Scheduler::tidy_subagent_branches`],
//! every tick, cheap while nothing changed). Persistent and detached chats are never tidied; the
//! chats themselves stay ([`turnout_protocol::api::BranchGraph::cleaned_up`]).

use super::{Scheduler, agents::finished};
use crate::{db, db::agents::AgentChat, error::ApiResult};
use std::{
    collections::{HashMap, HashSet},
    hash::{DefaultHasher, Hash, Hasher},
};
use turnout_protocol::{
    api::{DeleteBranchesRequest, DeleteWhat},
    ids::{BlockId, ProjectId},
    model::{AgentMessageKind, Block},
    now_ms,
};

/// A kept branch is looked at again after this, even if no branch moved (uncommitted work).
const RETRY_MS: i64 = 60_000;

#[derive(Default)]
pub(super) struct Tidy {
    /// When a chat's branch was last looked at, and how the project's branches were then.
    tries: HashMap<BlockId, (u64, i64)>,
    /// Being looked at right now.
    busy: HashSet<BlockId>,
}

fn kept_note(branch: &str, lost: &[String]) -> String {
    format!(
        "\n\nIts branch {branch} is kept: {}. Merge what you need from it (`open_branch`, then \
         git) or leave it to the user; Turnout deletes the branch once nothing on it would be lost.",
        lost.join("; ")
    )
}

impl Scheduler {
    /// For the report of a one-shot whose turn ended: what becomes of the branch made for it.
    pub(super) async fn branch_note(&self, a: &AgentChat, c: &Block) -> ApiResult<String> {
        let db = &self.state.db;
        let Some(branch) = a.made_branch.as_deref().filter(|_| a.one_shot()) else {
            return Ok(String::new());
        };
        let Some(p) = db::projects::get(db, c.project_id).await? else {
            return Ok(String::new());
        };
        let lost = self.would_lose(&p, branch, false).await?;
        if lost.is_empty() {
            return Ok(format!(
                "\n\nIts branch {branch} has nothing that isn't in another branch, so Turnout \
                 deletes it."
            ));
        }
        db::agents::tell_kept(db, c.id).await?;
        Ok(kept_note(branch, &lost))
    }

    /// Look at the branch of one-shot `id` in the background.
    pub(super) fn tidy_soon(&self, id: BlockId) {
        if !self.tidy.lock().unwrap().busy.insert(id) {
            return;
        }
        let me = self.clone();
        tokio::spawn(async move {
            if let Err(e) = me.tidy_branch(id).await {
                tracing::warn!(block = %id, error = %e, "tidying a subagent's branch failed");
            }
            me.tidy.lock().unwrap().busy.remove(&id);
        });
    }

    /// Every tick: branches of finished one-shots that are still there, looked at again when
    /// the project's branches moved or a while has passed.
    pub(super) async fn tidy_subagent_branches(&self) -> ApiResult<()> {
        let rows = db::agents::made_branches(&self.state.db).await?;
        if rows.is_empty() {
            return Ok(());
        }
        let now = now_ms();
        let mut sigs: HashMap<ProjectId, u64> = HashMap::new();
        for (id, p, _) in rows {
            let sig = match sigs.get(&p) {
                Some(s) => *s,
                None => {
                    let mut h = DefaultHasher::new();
                    if let Ok(tips) = self.state.repos.branch_tips(p).await {
                        for (b, c) in &tips.heads {
                            (b, &c.sha).hash(&mut h);
                        }
                    }
                    *sigs.entry(p).or_insert(h.finish())
                }
            };
            {
                let mut t = self.tidy.lock().unwrap();
                let fresh = t
                    .tries
                    .get(&id)
                    .is_some_and(|(s, at)| *s == sig && now - at < RETRY_MS);
                if fresh {
                    continue;
                }
                t.tries.insert(id, (sig, now));
            }
            self.tidy_soon(id);
        }
        Ok(())
    }

    async fn tidy_branch(&self, id: BlockId) -> ApiResult<()> {
        let db = &self.state.db;
        let Some(a) = db::agents::get(db, id).await? else {
            return Ok(());
        };
        let Some(branch) = a.made_branch.clone().filter(|_| a.one_shot()) else {
            return Ok(());
        };
        let c = self.block(id).await?;
        if !finished(&c) || !db::agents::held(db, id).await?.is_empty() {
            return Ok(()); // it goes on, or reports to it will wake it
        }
        for (k, _) in db::agents::children(db, id).await? {
            let working = db::blocks::get(db, k)
                .await?
                .is_some_and(|k| k.work.is_some() || !k.status.is_terminal());
            if working {
                return Ok(());
            }
        }
        let Some(p) = db::projects::get(db, c.project_id).await? else {
            return Ok(());
        };
        let gone = db::deleted::get(db, p.id, &branch).await?.is_some()
            || self.state.repos.tip(p.id, &branch).await?.is_none();
        if gone {
            // Deleted by the user meanwhile.
            db::agents::branch_gone(db, id).await?;
            return Ok(());
        }
        for o in db::blocks::list_for_branch(db, p.id, &branch).await? {
            if o.id != id && !finished(&o) {
                return Ok(()); // another chat works there now: it is not only the subagent's
            }
        }
        let lost = self.would_lose(&p, &branch, false).await?;
        if !lost.is_empty() {
            return self.kept(&a, &c, &branch, &lost).await;
        }
        let req = DeleteBranchesRequest {
            branches: vec![branch.clone()],
            what: DeleteWhat::Branch,
            origin: false,
            chats: false,
            force: false,
        };
        let res = self.delete_branches(&p, req).await?;
        if res.deleted.iter().any(|d| d.branch == branch) {
            tracing::info!(block = %id, %branch, "deleted the branch of a finished subagent");
            db::agents::branch_gone(db, id).await?;
            self.tidy.lock().unwrap().tries.remove(&id);
            self.emit_block(id).await;
        } else if let Some(r) = res.refused.iter().find(|r| r.can_force) {
            self.kept(&a, &c, &branch, std::slice::from_ref(&r.reason))
                .await?;
        }
        Ok(())
    }

    /// The branch stays: the chat that started `c` hears it once, in the report if that still
    /// waits, else as a note in its conversation (it doesn't wake it).
    async fn kept(&self, a: &AgentChat, c: &Block, branch: &str, lost: &[String]) -> ApiResult<()> {
        let db = &self.state.db;
        if !db::agents::tell_kept(db, c.id).await? {
            return Ok(());
        }
        let note = kept_note(branch, lost);
        if db::agents::append_held(db, a.parent, c.id, &note).await? {
            return Ok(());
        }
        let Some(parent) = db::blocks::get(db, a.parent).await? else {
            return Ok(());
        };
        let ev = self
            .record(c, &parent, note.trim(), AgentMessageKind::Notice)
            .await?;
        self.reach(&parent, &ev, false).await?;
        Ok(())
    }
}
