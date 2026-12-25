//! Deleting branches, and the folders that nodes keep for them.
//!
//! * [`Scheduler::branch_usage`]: what there is, how big it is and what deleting would lose.
//! * [`Scheduler::delete_branches`]: folders first (`HubRequest::DeleteFolder`; the node hands
//!   over its work before), then the branch in the database, in the mirror and on origin. If
//!   something in between fails, asking again goes on from there.
//! * A node that is offline does it when it is back ([`Scheduler::finish_removals`], every tick).
//!   Work that the Hub has never seen arrives as a branch of its own then, see
//!   `daemon::reconcile_offline`.
//!
//! A deleted branch leaves a row in `deleted_branches`. As long as it is there, pushes and
//! snapshots for the branch are refused and its chats don't go on ([`Scheduler::usable`]);
//! [`Scheduler::revive`] ends that when the user wants a branch of that name.

use super::{Scheduler, ops::validate_branch, rpc_error_codes as codes};
use crate::{
    branches, code, db,
    db::deleted::Removal,
    error::{ApiErr, ApiResult},
    gc, history,
};
use futures::StreamExt;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};
use turnout_protocol::{
    api::{
        BranchFolder, BranchUsage, DeleteBranchesRequest, DeleteBranchesResponse, DeleteWhat,
        DeletedBranch, RefusedBranch,
    },
    events::{NoticeLevel, ServerEvent},
    ids::{BlockId, NodeId, ProjectId},
    model::{Node, NodeStatus, PrState, Project, UndoReason},
    now_ms,
    rpc::{DaemonResponse, DeleteFolder, HubRequest},
};

/// How long nodes may measure folders before the answer is shown without the rest.
const MEASURE: Duration = Duration::from_secs(8);
const RETRY_MS: i64 = 60_000;
const PARALLEL: usize = 4;

pub(super) type Key = (ProjectId, String);

/// Keeps chats, merges and other deletions off a branch while it exists.
pub(super) struct Busy(pub(super) Vec<(Arc<Mutex<HashSet<Key>>>, Key)>);

impl Drop for Busy {
    fn drop(&mut self) {
        for (set, key) in &self.0 {
            set.lock().unwrap().remove(key);
        }
    }
}

fn plural(n: u32, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

fn up(n: &Node) -> bool {
    matches!(n.status, NodeStatus::Online | NodeStatus::Draining)
}

enum Outcome {
    Deleted(DeletedBranch),
    Refused { reason: String, can_force: bool },
}

impl Scheduler {
    // ---- deleted branches ----------------------------------------------------------------

    /// Refuses a branch that was deleted, or is about to be.
    pub(super) async fn usable(&self, p: ProjectId, branch: &str) -> ApiResult<()> {
        if self
            .deleting
            .lock()
            .unwrap()
            .contains(&(p, branch.to_owned()))
        {
            return Err(ApiErr::Conflict(format!("{branch} is being deleted")));
        }
        if db::deleted::get(&self.state.db, p, branch).await?.is_some() {
            return Err(ApiErr::Conflict(format!(
                "{branch} was deleted. Move this chat to another branch to go on."
            )));
        }
        // Work on an archived branch brings it back.
        self.wake_branch(p, branch).await
    }

    /// The user wants to work on a branch of this name (again). Also refuses one that is being
    /// deleted at this moment.
    pub(super) async fn revive(&self, p: ProjectId, branch: &str) -> ApiResult<()> {
        if self
            .deleting
            .lock()
            .unwrap()
            .contains(&(p, branch.to_owned()))
        {
            return Err(ApiErr::Conflict(format!("{branch} is being deleted")));
        }
        let mut tx = db::begin_write(&self.state.db).await?;
        db::deleted::revive(&mut tx, p, branch, now_ms()).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Make sure the Hub has the branch itself, e.g. one that was only deleted here and that
    /// origin still has. `false`: it exists nowhere.
    pub(super) async fn bring_here(&self, p: ProjectId, branch: &str) -> ApiResult<bool> {
        if self.state.repos.tip(p, branch).await?.is_none() {
            return Ok(false);
        }
        self.revive(p, branch).await?;
        Ok(self.state.repos.ensure_local(p, branch).await?)
    }

    // ---- usage ---------------------------------------------------------------------------

    /// Why `branch` can't be deleted now, whatever the user says.
    pub(super) async fn in_the_way(&self, p: &Project, branch: &str) -> ApiResult<Option<String>> {
        if let Some(b) = self.active_chat(p.id, branch, None).await? {
            return Ok(Some(format!("\"{}\" is working on it", b.title)));
        }
        if db::edits::on(&self.state.db, p.id, branch).await?.is_some() {
            return Ok(Some("you are editing this branch by hand".into()));
        }
        if let Some(title) = db::deleted::open_merge(&self.state.db, p.id, branch).await? {
            return Ok(Some(format!(
                "it is being merged: \"{title}\" is not finished"
            )));
        }
        for b in db::blocks::list_for_branch(&self.state.db, p.id, branch).await? {
            if self.moving.lock().unwrap().contains(&b.id) {
                return Ok(Some(format!("\"{}\" is being moved", b.title)));
            }
        }
        Ok(None)
    }

    /// `GET /projects/{id}/branches/usage`.
    pub async fn branch_usage(&self, p: &Project) -> ApiResult<Vec<BranchUsage>> {
        let db = &self.state.db;
        let nodes: HashMap<NodeId, Node> = match self.state.project_owner(p.id).await {
            Some(u) => db::nodes::list_for_user(db, u).await?,
            None => db::nodes::list(db).await?,
        }
        .into_iter()
        .map(|n| (n.id, n))
        .collect();
        let mut on_node: BTreeMap<NodeId, Vec<String>> = BTreeMap::new();
        let mut folders: BTreeMap<String, Vec<BranchFolder>> = BTreeMap::new();
        for w in db::workspaces::list_for_project(db, p.id).await? {
            let Some(n) = nodes.get(&w.node_id).filter(|_| !w.path.is_empty()) else {
                continue; // reserved, not there yet
            };
            if up(n) {
                on_node.entry(n.id).or_default().push(w.branch.clone());
            }
            folders.entry(w.branch).or_default().push(BranchFolder {
                node_id: n.id,
                node_name: n.name.clone(),
                node_online: up(n),
                path: w.path,
                bytes: None,
                stashes: vec![],
            });
        }
        let measuring =
            futures::future::join_all(on_node.into_iter().map(async |(node, branches)| {
                let req = HubRequest::MeasureFolders {
                    project_id: p.id,
                    branches,
                    within_ms: MEASURE.as_millis() as u64,
                };
                let res = tokio::time::timeout(2 * MEASURE, self.dispatch.request(node, req)).await;
                match res {
                    Ok(Ok(DaemonResponse::Folders(sizes))) => (node, sizes),
                    other => {
                        tracing::info!(%node, ?other, "folders not measured");
                        (node, vec![])
                    }
                }
            }));
        let (graph, sizes) = tokio::join!(branches::graph(&self.state, p), measuring);
        for (node, sizes) in sizes {
            for found in sizes {
                let of_branch = folders.get_mut(&found.branch).into_iter().flatten();
                for f in of_branch.filter(|f| f.node_id == node) {
                    f.bytes = found.bytes.map(|b| b as i64);
                    f.stashes = found.stashes.clone();
                }
            }
        }
        let mut out: Vec<BranchUsage> = graph?
            .lanes
            .into_iter()
            .map(|l| BranchUsage {
                folders: folders.remove(&l.branch).unwrap_or_default(),
                own_commits: 0,
                uncommitted_files: l.dirty.map_or(0, |d| d.files),
                chats: l.blocks.len() as u32,
                merged_into: l.merged_into.map(|m| m.base),
                on_origin: l.on_origin,
                last_activity_at: l.last_activity_at,
                blocked: None,
                branch: l.branch,
            })
            .collect();
        // Folders of branches that are gone otherwise.
        out.extend(folders.into_iter().map(|(branch, folders)| BranchUsage {
            branch,
            folders,
            own_commits: 0,
            uncommitted_files: 0,
            chats: 0,
            merged_into: None,
            on_origin: false,
            last_activity_at: 0,
            blocked: None,
        }));
        futures::stream::iter(out)
            .map(async |mut u| {
                u.own_commits = self.state.repos.own_commits(p.id, &u.branch, false).await?;
                u.blocked = match u.branch == p.default_branch {
                    true => Some("it is the default branch".into()),
                    false => self.in_the_way(p, &u.branch).await?,
                };
                Ok(u)
            })
            .buffered(2 * PARALLEL)
            .collect::<Vec<ApiResult<BranchUsage>>>()
            .await
            .into_iter()
            .collect()
    }

    // ---- deleting ------------------------------------------------------------------------

    /// `POST /projects/{id}/branches/delete`.
    pub async fn delete_branches(
        &self,
        p: &Project,
        req: DeleteBranchesRequest,
    ) -> ApiResult<DeleteBranchesResponse> {
        let names: BTreeSet<String> = req.branches.iter().map(|b| b.trim().to_owned()).collect();
        if names.is_empty() {
            return Err(ApiErr::BadRequest("no branches given".into()));
        }
        for b in &names {
            validate_branch(b)?;
        }
        let done: Vec<(String, ApiResult<Outcome>)> = futures::stream::iter(names)
            .map(async |b| {
                let res = self.delete_branch(p, &b, &req).await;
                (b, res)
            })
            .buffered(PARALLEL)
            .collect()
            .await;
        let mut out = DeleteBranchesResponse {
            deleted: vec![],
            refused: vec![],
        };
        for (branch, res) in done {
            let (reason, can_force) = match res {
                Ok(Outcome::Deleted(d)) => {
                    out.deleted.push(d);
                    continue;
                }
                Ok(Outcome::Refused { reason, can_force }) => (reason, can_force),
                Err(e) => {
                    tracing::warn!(project = %p.id, %branch, error = %e, "deleting a branch failed");
                    (e.to_string(), false)
                }
            };
            out.refused.push(RefusedBranch {
                branch,
                reason,
                can_force,
            });
        }
        branches::changed(&self.state, p.id);
        gc::soon(&self.state);
        self.schedule().await?;
        Ok(out)
    }

    async fn delete_branch(
        &self,
        p: &Project,
        branch: &str,
        req: &DeleteBranchesRequest,
    ) -> ApiResult<Outcome> {
        let refuse = |reason: String, can_force: bool| Ok(Outcome::Refused { reason, can_force });
        let (db, whole) = (&self.state.db, req.what == DeleteWhat::Branch);
        if whole && branch == p.default_branch {
            return refuse("it is the default branch".into(), false);
        }
        let _busy = {
            let _merging = self.merge_lock.lock().await;
            let writing = self.writing(p.id, branch);
            let _one = writing.lock().await;
            let _g = self.lock.lock().await;
            if let Some(why) = self.in_the_way(p, branch).await? {
                return refuse(why, false);
            }
            let key = (p.id, branch.to_owned());
            if !self.transfers.lock().unwrap().insert(key.clone()) {
                return refuse("it is being moved or deleted right now".into(), false);
            }
            let mut busy = Busy(vec![(self.transfers.clone(), key.clone())]);
            if whole {
                self.deleting.lock().unwrap().insert(key.clone());
                busy.0.push((self.deleting.clone(), key));
            }
            busy
        };

        let folders: Vec<_> = db::workspaces::list_for_project(db, p.id).await?;
        if whole && !self.exists(p.id, branch, req.origin).await? {
            let left = folders.iter().any(|w| w.branch == branch)
                || !db::blocks::list_for_branch(db, p.id, branch)
                    .await?
                    .is_empty();
            if !left {
                return refuse("there is no such branch".into(), false);
            }
        }
        if whole && !req.force {
            self.sync_branch(p.id, branch).await?;
            let lost = self.would_lose(p, branch, req.origin).await?;
            if !lost.is_empty() {
                return refuse(lost.join(". "), true);
            }
        }

        // Nodes that have its folder; to delete it whole, also those whose repository has it.
        let nodes: BTreeSet<NodeId> = folders
            .iter()
            .filter(|w| whole || w.branch == branch)
            .map(|w| w.node_id)
            .collect();
        let chats: Vec<BlockId> = match whole && req.chats {
            true => db::blocks::list_for_branch(db, p.id, branch)
                .await?
                .iter()
                .map(|b| b.id)
                .collect(),
            false => vec![],
        };
        let (mut freed, mut notes) = (0, Vec::new());
        for id in nodes {
            let Some(node) = db::nodes::get(db, id).await? else {
                continue;
            };
            let has_folder = folders
                .iter()
                .any(|w| w.node_id == id && w.branch == branch && !w.path.is_empty());
            let removal = Removal {
                node_id: id,
                project_id: p.id,
                branch: branch.to_owned(),
                branch_too: whole,
                force: req.force,
            };
            let answer = match up(&node) {
                // What the user agreed to lose needn't be saved.
                true => self
                    .remove_folder(p, &removal, !(whole && req.force), &chats)
                    .await
                    .map(Some),
                false => Ok(None),
            };
            match answer {
                Ok(Some(DaemonResponse::FolderDeleted { freed_bytes, note })) => {
                    freed += freed_bytes as i64;
                    notes.extend(note.map(|n| format!("{}: {n}", node.name)));
                }
                Ok(Some(DaemonResponse::FolderKept { why })) => {
                    return refuse(
                        format!("the folder on {} has {why}. It would be lost", node.name),
                        true,
                    );
                }
                Ok(Some(other)) => {
                    return Err(ApiErr::Internal(anyhow::anyhow!(
                        "unexpected answer to DeleteFolder: {other:?}"
                    )));
                }
                Ok(None) => {
                    db::deleted::add_removal(db, &removal, now_ms()).await?;
                    if has_folder {
                        notes.push(format!(
                            "{} is offline. The folder there is deleted when it is back.",
                            node.name
                        ));
                    }
                }
                Err(e) if e.code == codes::BUSY => {
                    return refuse(format!("{} on {}", e.message, node.name), false);
                }
                Err(e) if whole && req.force => {
                    notes.push(format!(
                        "The folder on {} was not deleted: {}.",
                        node.name, e.message
                    ));
                }
                Err(e) => return refuse(format!("{}: {}", node.name, e.message), false),
            }
        }
        if whole {
            // The nodes may have handed over more than they had synced before.
            let lost = match req.force {
                true => vec![],
                false => self.would_lose(p, branch, req.origin).await?,
            };
            if !lost.is_empty() {
                return refuse(lost.join(". "), true);
            }
            notes.extend(self.delete_in_hub(p, branch, req).await?);
        }
        Ok(Outcome::Deleted(DeletedBranch {
            branch: branch.to_owned(),
            freed_bytes: freed,
            note: (!notes.is_empty()).then(|| notes.join(" ")),
        }))
    }

    async fn exists(&self, p: ProjectId, branch: &str, on_origin: bool) -> ApiResult<bool> {
        let repos = &self.state.repos;
        let here = repos.rev_parse(p, &format!("refs/heads/{branch}")).await?;
        Ok(here.is_some() || (on_origin && repos.tip(p, branch).await?.is_some()))
    }

    /// What deleting the branch would lose, for the user to agree to.
    pub(super) async fn would_lose(
        &self,
        p: &Project,
        branch: &str,
        on_origin: bool,
    ) -> ApiResult<Vec<String>> {
        let mut out = Vec::new();
        let commits = self
            .state
            .repos
            .own_commits(p.id, branch, on_origin)
            .await?;
        if commits > 0 {
            out.push(format!(
                "{} {} in no other branch",
                plural(commits, "commit"),
                if commits == 1 { "is" } else { "are" }
            ));
        }
        let (files, unfinished) = match self.state.repos.tip(p.id, branch).await? {
            Some(_) => (
                code::uncommitted_files(&self.state, p.id, branch).await?,
                code::unfinished(&self.state, p.id, branch).await?,
            ),
            None => (0, None),
        };
        if let Some(u) = unfinished {
            out.push(format!(
                "a {} is not finished",
                super::merge::op_name(u.kind)
            ));
        }
        if files > 0 {
            out.push(format!("{} not committed", plural(files, "file")));
        }
        if on_origin {
            let prs = db::prs::list_for_project(&self.state.db, p.id).await?;
            out.extend(
                prs.iter()
                    .filter(|pr| pr.branch == branch)
                    .filter(|pr| matches!(pr.state, PrState::Open | PrState::Draft))
                    .map(|pr| {
                        format!(
                            "{} is open and would be closed",
                            crate::forge::pr_ref(pr.forge, pr.number)
                        )
                    }),
            );
        }
        Ok(out)
    }

    /// Ask a node to delete the folder, and forget it. A node that can't be reached counts as
    /// offline (`Err` with that code becomes a removal for later).
    async fn remove_folder(
        &self,
        p: &Project,
        r: &Removal,
        save: bool,
        chats: &[BlockId],
    ) -> Result<DaemonResponse, super::RpcError> {
        let req = HubRequest::DeleteFolder(DeleteFolder {
            project: p.clone(),
            branch: r.branch.clone(),
            branch_too: r.branch_too,
            save,
            force: r.force,
            chats: chats.to_vec(),
        });
        let answer = self.dispatch.request(r.node_id, req).await?;
        if matches!(answer, DaemonResponse::FolderDeleted { .. }) {
            let forget = async {
                let _g = self.lock.lock().await;
                let mut tx = db::begin_write(&self.state.db).await?;
                db::deleted::folder_gone(&mut tx, r.node_id, p.id, &r.branch).await?;
                tx.commit().await
            };
            forget
                .await
                .map_err(|e| super::rpc_err(codes::INTERNAL, e.to_string()))?;
            self.emit_lease(p.id, &r.branch).await;
        }
        Ok(answer)
    }

    /// The branch itself: database, mirror, origin, chats. Returns what the user should know.
    async fn delete_in_hub(
        &self,
        p: &Project,
        branch: &str,
        req: &DeleteBranchesRequest,
    ) -> ApiResult<Vec<String>> {
        let (db, repos) = (&self.state.db, &self.state.repos);
        let head = repos
            .rev_parse(p.id, &format!("refs/heads/{branch}"))
            .await?;
        let parent = db::branches::get(db, p.id, branch)
            .await?
            .and_then(|b| b.parent_branch)
            .filter(|parent| parent != branch)
            .unwrap_or_else(|| p.default_branch.clone());
        if let Some(at) = history::current(&self.state, p.id, branch).await? {
            history::keep(&self.state, p.id, branch, &at, UndoReason::Deleted, None).await?;
        }
        let changed = {
            let _g = self.lock.lock().await;
            let mut tx = db::begin_write(db).await?;
            let idle = db::deleted::forget_branch(
                &mut tx,
                p.id,
                branch,
                &parent,
                head.as_deref(),
                now_ms(),
            )
            .await?;
            tx.commit().await?;
            idle
        };
        for id in changed {
            self.emit_block(id).await;
        }
        branches::forget(&self.state, p.id, branch);
        self.state
            .codegraph
            .prune_branch(&self.state, p.id, branch)
            .await;
        repos.forget_branch(p.id, branch).await?;
        branches::drop_finished(&self.state, p.id).await?;
        // What ran there was stopped by the nodes as they let go of the folders.
        for r in self.state.apps.drop_of(p.id, Some(branch)) {
            self.state
                .emit_for_project(
                    r.project_id,
                    ServerEvent::AppRemoved {
                        project_id: r.project_id,
                        run_id: r.id,
                    },
                )
                .await;
        }
        for t in self.state.terminals.drop_of(p.id, Some(branch)) {
            self.state
                .emit_for_project(
                    t.project_id,
                    ServerEvent::TerminalRemoved {
                        project_id: t.project_id,
                        terminal_id: t.id,
                    },
                )
                .await;
        }

        let mut notes = Vec::new();
        let theirs = format!("refs/remotes/origin/{branch}");
        if repos.rev_parse(p.id, &theirs).await?.is_some() {
            if !req.origin {
                notes.push(format!("{branch} is still on origin."));
            } else {
                match repos.delete_on_origin(p.id, branch).await {
                    Ok(false) => {}
                    Ok(true) => notes.push(format!(
                        "{branch} is still on the remote of the project's folder."
                    )),
                    Err(e) => notes.push(format!("{branch} was not deleted on origin: {e:#}.")),
                }
            }
        }
        if req.chats {
            let (deleted, waiting) = {
                let _g = self.lock.lock().await;
                let mut tx = db::begin_write(db).await?;
                let res = db::deleted::delete_chats(&mut tx, p.id, branch).await?;
                tx.commit().await?;
                res
            };
            for block_id in deleted {
                self.state.live.forget(block_id);
                self.state
                    .emit_for_project(p.id, ServerEvent::BlockDeleted { block_id })
                    .await;
            }
            for id in waiting {
                self.emit_block(id).await;
            }
        }
        Ok(notes)
    }

    // ---- nodes that were offline ---------------------------------------------------------

    /// A branch whose deletion was interrupted after it was forgotten.
    pub(super) async fn resume_deletions(&self) -> anyhow::Result<()> {
        for d in db::deleted::list(&self.state.db).await? {
            if self.state.repos.exists(d.project_id).await {
                self.state
                    .repos
                    .forget_branch(d.project_id, &d.branch)
                    .await?;
            }
        }
        Ok(())
    }

    /// Delete folders on nodes that are back.
    pub(super) async fn finish_removals(&self) -> ApiResult<()> {
        let db = &self.state.db;
        let now = now_ms();
        for r in db::deleted::removals(db).await? {
            let Some(node) = db::nodes::get(db, r.node_id).await?.filter(up) else {
                continue;
            };
            let Some(p) = db::projects::get(db, r.project_id).await? else {
                continue;
            };
            let key = (p.id, r.branch.clone());
            let busy = {
                let _g = self.lock.lock().await;
                if db::edits::on(db, p.id, &r.branch).await?.is_some() {
                    continue;
                }
                let mut tries = self.removal_tries.lock().unwrap();
                if tries.get(&r).is_some_and(|last| now - last < RETRY_MS)
                    || !self.transfers.lock().unwrap().insert(key.clone())
                {
                    continue;
                }
                tries.insert(r.clone(), now);
                Busy(vec![(self.transfers.clone(), key)])
            };
            let me = self.clone();
            tokio::spawn(async move {
                if let Err(e) = me.finish_removal(&p, &node, &r).await {
                    tracing::warn!(node = %node.id, branch = %r.branch, error = %e, "deleting a folder failed");
                }
                drop(busy);
                me.schedule_soon(Duration::ZERO);
            });
        }
        Ok(())
    }

    async fn finish_removal(&self, p: &Project, node: &Node, r: &Removal) -> ApiResult<()> {
        let db = &self.state.db;
        let kept = match self.remove_folder(p, r, true, &[]).await {
            Ok(DaemonResponse::FolderDeleted { freed_bytes, note }) => {
                tracing::info!(node = %node.id, branch = %r.branch, freed_bytes, ?note, "folder deleted");
                self.removal_tries.lock().unwrap().remove(r);
                branches::changed(&self.state, p.id);
                return Ok(());
            }
            Ok(DaemonResponse::FolderKept { why }) => format!("it has {why}"),
            Ok(other) => format!("unexpected answer: {other:?}"),
            Err(e) if [codes::NODE_OFFLINE, codes::TIMEOUT, codes::BUSY].contains(&&*e.code) => {
                tracing::info!(node = %node.id, branch = %r.branch, why = %e.message, "folder not deleted yet");
                return Ok(());
            }
            Err(e) => e.message,
        };
        // Nothing that trying again would change. The folder still shows up in the usage.
        db::deleted::drop_removal(db, r).await?;
        self.removal_tries.lock().unwrap().remove(r);
        self.notice_project(
            p.id,
            NoticeLevel::Warn,
            format!(
                "The folder of {} on {} was not deleted: {kept}.",
                r.branch, node.name
            ),
        )
        .await;
        Ok(())
    }
}
