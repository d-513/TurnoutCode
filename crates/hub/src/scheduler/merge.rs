//! Merging branches on the Hub's bare mirror (no checkout needed).
//!
//! 1. Refuse while a chat works on either branch.
//! 2. Ask the node holding each branch to commit and push leftover changes
//!    (`HubRequest::CommitBranch`), so "merge" means *everything the chat did*.
//! 3. Merge in the mirror ([`crate::git::RepoStore::merge`]): fast-forward or merge commit.
//!    Conflicts change nothing; optionally a `merge` chat on `head` resolves them, and
//!    approving that chat ([`Scheduler::finish_merge_request`]) runs the same merge again.
//! 4. Bring `base`'s worktree forward, mark `head`'s finished chats as merged.

use super::{NewBlock, Scheduler, ops::validate_branch};
use crate::{
    db,
    error::{ApiErr, ApiResult},
    git::Merged,
};
use turnout_protocol::{
    api::{
        BranchCompare, BranchMerge, MergeBranchesRequest, MergeBranchesResponse, MergeOutcome,
        MergeStatus, UncommittedWork,
    },
    events::{NoticeLevel, ServerEvent},
    ids::{BlockId, NodeId, ProjectId},
    model::{Block, BlockKind, BlockStatus, HarnessKind, NodeStatus, Project},
    now_ms,
    rpc::{DaemonResponse, HubRequest, rpc_error_codes},
};

/// Where a branch's worktree is, and what is uncommitted in it.
struct Worktree {
    node: Option<(NodeId, String, bool)>,
    uncommitted: Vec<String>,
}

fn conflict(e: anyhow::Error) -> ApiErr {
    ApiErr::Conflict(format!("{e:#}"))
}

impl Scheduler {
    async fn project(&self, id: ProjectId) -> ApiResult<Project> {
        db::projects::get(&self.state.db, id)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("project {id}")))
    }

    async fn tips(&self, p: &Project, head: &str, base: &str) -> ApiResult<(String, String)> {
        validate_branch(head)?;
        validate_branch(base)?;
        if head == base {
            return Err(ApiErr::BadRequest(
                "a branch can't be merged into itself".into(),
            ));
        }
        let tip = async |b: &str| {
            self.state
                .repos
                .rev_parse(p.id, &format!("refs/heads/{b}"))
                .await?
                .ok_or_else(|| {
                    ApiErr::NotFound(format!("branch {b} has no commits on the Hub yet"))
                })
        };
        Ok((tip(head).await?, tip(base).await?))
    }

    async fn worktree(&self, p: ProjectId, branch: &str) -> ApiResult<Worktree> {
        let db = &self.state.db;
        let holder = db::leases::get(db, p, branch)
            .await?
            .and_then(|l| l.holder_node_id);
        let node = match holder {
            Some(id) => db::nodes::get(db, id).await?.map(|n| {
                let up = matches!(n.status, NodeStatus::Online | NodeStatus::Draining);
                (id, n.name, up)
            }),
            None => None,
        };
        let uncommitted = db::leases::latest_snapshot(db, p, branch)
            .await?
            .map(|(_, m)| m.files.into_keys().chain(m.deleted).collect())
            .unwrap_or_default();
        Ok(Worktree { node, uncommitted })
    }

    /// A chat that is using `branch` right now (other than `except`).
    async fn active_chat(
        &self,
        p: ProjectId,
        branch: &str,
        except: Option<BlockId>,
    ) -> ApiResult<Option<Block>> {
        for b in db::blocks::list_for_branch(&self.state.db, p, branch).await? {
            if Some(b.id) == except {
                continue;
            }
            let active = match b.status {
                BlockStatus::Running | BlockStatus::QueuedForLease => true,
                // Waiting for a permission answer mid-turn (as opposed to a finished
                // turn waiting for review).
                BlockStatus::NeedsApproval => {
                    db::leases::get_hold(&self.state.db, b.id).await?.is_some()
                }
                _ => false,
            };
            if active {
                return Ok(Some(b));
            }
        }
        Ok(None)
    }

    /// Why `head` can't be merged into `base` right now.
    async fn merge_blocker(
        &self,
        p: ProjectId,
        head: &str,
        base: &str,
        except: Option<BlockId>,
    ) -> ApiResult<Option<String>> {
        for branch in [head, base] {
            if let Some(b) = self.active_chat(p, branch, except).await? {
                return Ok(Some(format!(
                    "\"{}\" is still working on {branch}. Wait for it to finish or stop it.",
                    b.title
                )));
            }
            let wt = self.worktree(p, branch).await?;
            if let Some((_, name, false)) = &wt.node
                && !wt.uncommitted.is_empty()
            {
                return Ok(Some(format!(
                    "{branch} has uncommitted changes on {name}, which is offline."
                )));
            }
        }
        Ok(None)
    }

    /// Preview of merging `head` into `base`. Read-only.
    pub async fn compare_branches(
        &self,
        project_id: ProjectId,
        head: &str,
        base: &str,
    ) -> ApiResult<BranchCompare> {
        let p = self.project(project_id).await?;
        let (head_tip, base_tip) = self.tips(&p, head, base).await?;
        let repos = &self.state.repos;
        let mut conflicts = Vec::new();
        let status = if repos.is_ancestor(p.id, &head_tip, &base_tip).await? {
            MergeStatus::UpToDate
        } else if repos.is_ancestor(p.id, &base_tip, &head_tip).await? {
            MergeStatus::FastForward
        } else {
            match repos
                .merge_tree(p.id, &base_tip, &head_tip)
                .await
                .map_err(conflict)?
            {
                Ok(_) => MergeStatus::Clean,
                Err(paths) => {
                    conflicts = paths;
                    MergeStatus::Conflicts
                }
            }
        };
        let mut uncommitted = Vec::new();
        for branch in [head, base] {
            let wt = self.worktree(p.id, branch).await?;
            if wt.uncommitted.is_empty() {
                continue;
            }
            uncommitted.push(UncommittedWork {
                branch: branch.to_owned(),
                files: wt.uncommitted,
                node_id: wt.node.as_ref().map(|n| n.0),
                node_name: wt.node.as_ref().map(|n| n.1.clone()),
                node_online: wt.node.as_ref().is_some_and(|n| n.2),
            });
        }
        Ok(BranchCompare {
            commits: repos.log_oneline(p.id, &base_tip, &head_tip).await?,
            behind: repos.log_oneline(p.id, &head_tip, &base_tip).await?.len() as i64,
            files: repos.changed_files(p.id, &base_tip, &head_tip).await?,
            blocked: self.merge_blocker(p.id, head, base, None).await?,
            head: head.to_owned(),
            base: base.to_owned(),
            status,
            conflicts,
            uncommitted,
        })
    }

    /// Commit + push what is left in `branch`'s worktree.
    async fn commit_leftovers(&self, p: ProjectId, branch: &str, message: &str) -> ApiResult<()> {
        let wt = self.worktree(p, branch).await?;
        let Some((node, name, online)) = wt.node else {
            return Ok(()); // never checked out, or its node is gone: the mirror has it all
        };
        if !online {
            return Ok(()); // `merge_blocker` made sure nothing is uncommitted there
        }
        let res = self
            .dispatch
            .request(
                node,
                HubRequest::CommitBranch {
                    project_id: p,
                    branch: branch.to_owned(),
                    message: message.to_owned(),
                },
            )
            .await;
        match res {
            Ok(DaemonResponse::Committed { .. } | DaemonResponse::Ack) => Ok(()),
            // Worktree was deleted on the node: nothing left to commit.
            Err(e) if e.code == rpc_error_codes::NOT_FOUND => Ok(()),
            Ok(_) => Err(ApiErr::Conflict(format!("unexpected answer from {name}"))),
            Err(e) => Err(ApiErr::Conflict(format!(
                "committing the changes on {branch} ({name}) failed: {}",
                e.message
            ))),
        }
    }

    /// `POST /projects/{id}/branches/merge`.
    pub async fn merge_branches(
        &self,
        project_id: ProjectId,
        req: MergeBranchesRequest,
    ) -> ApiResult<MergeBranchesResponse> {
        self.merge_inner(project_id, req, None).await
    }

    async fn merge_inner(
        &self,
        project_id: ProjectId,
        req: MergeBranchesRequest,
        approving: Option<BlockId>,
    ) -> ApiResult<MergeBranchesResponse> {
        let p = self.project(project_id).await?;
        let (head, base) = (req.head.as_str(), req.base.as_str());
        self.tips(&p, head, base).await?;
        let _merging = self.merge_lock.lock().await;
        if let Some(why) = self.merge_blocker(p.id, head, base, approving).await? {
            return Err(ApiErr::Conflict(why));
        }
        let title = db::blocks::list_for_branch(&self.state.db, p.id, head)
            .await?
            .last()
            .map_or_else(|| format!("Changes on {head}"), |b| b.title.clone());
        self.commit_leftovers(p.id, head, &title).await?;
        self.commit_leftovers(p.id, base, &format!("Changes on {base}"))
            .await?;

        let (head_tip, _) = self.tips(&p, head, base).await?;
        let message = req
            .message
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map_or_else(|| format!("Merge {head} into {base}"), str::to_owned);
        // Committing can take a while; a chat may have been started meanwhile.
        if let Some(why) = self.merge_blocker(p.id, head, base, approving).await? {
            return Err(ApiErr::Conflict(why));
        }
        let merged = self
            .state
            .repos
            .merge(p.id, head, base, &message)
            .await
            .map_err(conflict)?;
        let mut res = MergeBranchesResponse {
            outcome: MergeOutcome::UpToDate,
            commit: None,
            conflicts: vec![],
            chat: None,
        };
        match merged {
            Merged::UpToDate => return Ok(res),
            Merged::Conflicts(paths) => {
                res.outcome = MergeOutcome::Conflicts;
                if req.resolve_with_agent {
                    res.chat = Some(self.conflict_chat(&p, &req, &message, &paths).await?);
                }
                res.conflicts = paths;
                return Ok(res);
            }
            Merged::Commit(sha) => {
                res.outcome = MergeOutcome::Merged;
                res.commit = Some(sha);
            }
        }
        let commit = res.commit.clone().unwrap_or_default();
        let now = now_ms();
        db::merges::insert(
            &self.state.db,
            p.id,
            &head_tip,
            &BranchMerge {
                head: head.to_owned(),
                base: base.to_owned(),
                commit: commit.clone(),
                merged_at: now,
            },
        )
        .await?;
        // `main` merged *into* a branch is an update, not the end of main.
        if head != p.default_branch {
            for b in db::blocks::list_for_branch(&self.state.db, p.id, head).await? {
                if b.status == BlockStatus::Completed {
                    db::blocks::set_status(&self.state.db, b.id, BlockStatus::Merged, now).await?;
                    self.emit_block(b.id).await;
                }
            }
        }
        // The "merge quarantined work back" reminder for this very merge is settled too.
        for b in db::blocks::list_for_branch(&self.state.db, p.id, base).await? {
            if b.kind == BlockKind::Merge
                && b.status == BlockStatus::Planned
                && b.parent_branch.as_deref() == Some(head)
            {
                db::blocks::set_status(&self.state.db, b.id, BlockStatus::Merged, now).await?;
                self.emit_block(b.id).await;
            }
        }
        // Bring `base`'s worktree along. If that isn't possible now, the node catches up
        // when the next chat starts there.
        if let Some((node, _, true)) = self.worktree(p.id, base).await?.node {
            self.best_effort(
                node,
                HubRequest::FastForward {
                    project_id: p.id,
                    branch: base.to_owned(),
                    commit: commit.clone(),
                },
            )
            .await;
        }
        self.state.emit(ServerEvent::OriginUpdated {
            project_id: p.id,
            branch: base.to_owned(),
            head: commit,
        });
        self.notice(NoticeLevel::Info, format!("Merged {head} into {base}"));
        Ok(res)
    }

    async fn conflict_chat(
        &self,
        p: &Project,
        req: &MergeBranchesRequest,
        message: &str,
        paths: &[String],
    ) -> ApiResult<Block> {
        let (head, base) = (&req.head, &req.base);
        let last = db::blocks::list_for_branch(&self.state.db, p.id, head)
            .await?
            .pop();
        let list: String = paths.iter().map(|f| format!("- {f}\n")).collect();
        let block = self
            .create_block(NewBlock {
                project_id: p.id,
                title: format!("Resolve conflicts with {base}"),
                kind: BlockKind::Merge,
                branch: head.clone(),
                parent_branch: last.as_ref().and_then(|b| b.parent_branch.clone()),
                harness: last.as_ref().map_or(HarnessKind::ClaudeCode, |b| b.harness),
                permission_mode: last.as_ref().map(|b| b.permission_mode),
                target_node_id: None,
                plan_mode: false,
                prompt: Some(format!(
                    "`{head}` can't be merged into `{base}` because these files conflict:\n\
                     {list}\n\
                     You are on `{head}`. Run `git fetch turnout`, then `git merge turnout/{base}`. \
                     Resolve every conflict so that the intent of both sides is kept, run the \
                     project's checks, and commit the merge. Don't push and don't touch `{base}`. \
                     Finish with a short summary of how you resolved each file."
                )),
                depends_on: vec![],
                submit: false,
            })
            .await?;
        db::merges::insert_request(&self.state.db, block.id, head, base, Some(message)).await?;
        self.run(block.id).await
    }

    /// Approving a conflict-resolving chat performs the merge it was created for. Returns
    /// whether the block was such a chat. Fails (leaving it waiting) if the merge can't be
    /// done yet, e.g. because conflicts remain.
    pub(crate) async fn finish_merge_request(&self, b: &Block) -> ApiResult<bool> {
        let Some((head, base, message)) = db::merges::request_for(&self.state.db, b.id).await?
        else {
            return Ok(false);
        };
        let res = self
            .merge_inner(
                b.project_id,
                MergeBranchesRequest {
                    head: head.clone(),
                    base: base.clone(),
                    message,
                    resolve_with_agent: false,
                    harness: None,
                    auto_finish: false,
                },
                Some(b.id),
            )
            .await?;
        if res.outcome == MergeOutcome::Conflicts {
            return Err(ApiErr::Conflict(format!(
                "{head} still conflicts with {base} in {}. Ask the agent to resolve it first.",
                res.conflicts.join(", ")
            )));
        }
        Ok(true)
    }
}
