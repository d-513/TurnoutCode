//! A chat uses the folder of another branch for a while without leaving its own: to merge into it,
//! commit a fix there, push it. The Hub locks the branch for the chat, so that no other chat
//! starts in that folder ([`Runner::open_branch`], [`Runner::close_branch`]). What an agent leaves
//! open is closed when its turn ends ([`Runner::close_all`]), except in the middle of a merge.

use super::{
    Runner,
    acp::SessionEmitter,
    git::{self, current_branch},
    reconcile,
    switch::{files, name_in, setup_hint},
    workspace::{self, WorkspaceInfo},
};
use turnout_protocol::{
    ids::{BlockId, ProjectId},
    rpc::{DaemonEvent, DaemonRequest, HubResponse, StartBlockSpec},
};

/// What an agent has to know about the folder it is about to work in.
async fn what_is_there(ws: &WorkspaceInfo) -> anyhow::Result<String> {
    if let Some(s) = reconcile::describe(&ws.path).await {
        return Ok(format!(" {s}"));
    }
    let left = git::git(&ws.path, &["status", "--porcelain"]).await?;
    Ok(match left.lines().count() {
        0 => String::new(),
        n => format!(
            " That folder has {} in it; leave those as they are.",
            files(n)
        ),
    })
}

impl Runner {
    /// Folders of other branches the chat has open.
    fn opened_by(&self, id: BlockId) -> Vec<WorkspaceInfo> {
        let opened = self.opened.lock().unwrap();
        opened.get(&id).cloned().unwrap_or_default()
    }

    /// An agent is working in the folder of this branch although its chat is on another one.
    pub(super) fn is_open(&self, project: ProjectId, branch: &str) -> bool {
        let opened = self.opened.lock().unwrap();
        opened.iter().any(|(id, all)| {
            let this = |w: &WorkspaceInfo| w.project_id == project && w.branch == branch;
            all.iter().any(this) && self.acp.is_busy(*id)
        })
    }

    /// What the Hub says the chat has open: the daemon may have been restarted.
    pub(super) async fn restore_open(&self, spec: &StartBlockSpec) -> anyhow::Result<()> {
        let mut all = Vec::new();
        for branch in &spec.open_branches {
            all.extend(self.workspaces.get(spec.project.id, branch).await?);
        }
        self.opened.lock().unwrap().insert(spec.block.id, all);
        Ok(())
    }

    pub(super) fn forget_open(&self, project: ProjectId, branch: &str) {
        for all in self.opened.lock().unwrap().values_mut() {
            all.retain(|w| w.project_id != project || w.branch != branch);
        }
    }

    /// Save what is in the folders the chat has open, whatever state they are in.
    pub(super) async fn sync_open(&self, id: BlockId) {
        for ws in self.opened_by(id) {
            let synced = self.cas.sync_now(ws.project_id, &ws.branch, &ws.path).await;
            if let Err(e) = synced {
                tracing::warn!(branch = %ws.branch, error = %e, "syncing an open branch failed");
            }
        }
    }

    pub async fn open_branch(
        &self,
        id: BlockId,
        branch: &str,
        create: bool,
        from: Option<String>,
    ) -> anyhow::Result<String> {
        let b = self.working(id)?;
        let own = &b.workspace.path;
        if b.branch == branch {
            return Ok(format!("You are on {branch} already, in {}", own.display()));
        }
        if let Some(ws) = self.opened_by(id).iter().find(|w| w.branch == branch) {
            return Ok(format!(
                "{branch} is already open for you in\n{}\n{}",
                ws.path.display(),
                what_is_there(ws).await?.trim_start()
            ));
        }
        // The other folder may be a clone, which gets this branch's commits from the Hub.
        if current_branch(own).await.as_deref() == Some(b.branch.as_str()) {
            self.cas.sync_now(b.project.id, &b.branch, own).await?;
        }
        let req = DaemonRequest::OpenBranch {
            block_id: id,
            branch: branch.to_owned(),
            new_from: create.then(|| from.unwrap_or_else(|| b.branch.clone())),
        };
        let HubResponse::Switched(spec) = self.link.request(req).await? else {
            anyhow::bail!("unexpected answer from the Hub");
        };
        let ws = match self.set_up_open(&spec).await {
            Ok(ws) => ws,
            Err(e) => {
                self.say_closed(id, branch).await;
                return Err(e);
            }
        };
        let mut s = format!(
            "{branch} is open for you in\n{}\nUse `git -C` with it, or `cd` there. No other chat starts \
             in that folder until you call `close_branch` or your turn ends. You are still on {}, in {}. \
             In the other folder your branch is called `{}`.{}",
            ws.path.display(),
            b.branch,
            own.display(),
            name_in(&ws.path, &b.branch).await,
            what_is_there(&ws).await?,
        );
        s.push_str(&setup_hint(&ws).await);
        self.opened.lock().unwrap().entry(id).or_default().push(ws);
        if !self.acp.is_busy(id) {
            // Stopped while this was waiting: nobody is left to close it.
            self.close_all(id).await?;
            anyhow::bail!("your turn is over");
        }
        Ok(s)
    }

    async fn set_up_open(&self, spec: &StartBlockSpec) -> anyhow::Result<WorkspaceInfo> {
        let _one = self.switching.lock().await;
        let (p, branch) = (spec.project.id, spec.block.branch.as_str());
        self.free_branch(p, branch).await?;
        let ws = self.prepare(spec).await?;
        let on = workspace::return_to_branch(&ws.path, branch).await;
        // In the middle of a rebase there is no branch: that is for the agent to see.
        anyhow::ensure!(
            on.as_deref() == Some(branch) || git::unfinished(&ws.path).await.is_some(),
            "the folder of {branch} is on {}, with work in it that is not committed: {}",
            on.as_deref().unwrap_or("a detached commit"),
            ws.path.display()
        );
        if let Err(e) = self.cas.watch(p, branch, &ws.path) {
            tracing::warn!(error = %e, "cas watcher failed to start");
        }
        self.follow_branches(p, &ws.path).await;
        Ok(ws)
    }

    pub async fn close_branch(&self, id: BlockId, branch: &str) -> anyhow::Result<String> {
        let opened = self.opened_by(id);
        let ws = opened.iter().find(|w| w.branch == branch);
        let ws = ws.ok_or_else(|| anyhow::anyhow!("you don't have {branch} open"))?;
        if let Some(what) = git::unfinished(&ws.path).await {
            anyhow::bail!("finish or abort the {what} in {} first", ws.path.display());
        }
        let on = workspace::return_to_branch(&ws.path, branch).await;
        anyhow::ensure!(
            on.as_deref() == Some(branch),
            "{} is on {}. Commit what is there, or undo it, and switch it back to {branch} first",
            ws.path.display(),
            on.as_deref().unwrap_or("a detached commit"),
        );
        let left = git::git(&ws.path, &["status", "--porcelain"]).await?;
        let synced = self.cas.sync_now(ws.project_id, branch, &ws.path).await;
        self.say_closed(id, branch).await;
        synced?;
        let tip = git::git(&ws.path, &["log", "-1", "--format=%h %s"]).await;
        let mut s = format!("{branch} is closed, at {}.", tip.unwrap_or_default());
        if !left.is_empty() {
            let n = files(left.lines().count());
            s.push_str(&format!(" {n} stayed in its folder."));
        }
        Ok(s)
    }

    /// Queued while the Hub is out of reach, and in order: it hears this before that the turn ended.
    async fn say_closed(&self, id: BlockId, branch: &str) {
        if let Some(all) = self.opened.lock().unwrap().get_mut(&id) {
            all.retain(|w| w.branch != branch);
        }
        let branch = branch.to_owned();
        let closed = DaemonEvent::BranchClosed {
            block_id: id,
            branch,
        };
        self.link.emit(closed).await;
    }

    /// The end of a turn: close what is still open. A folder in the middle of a merge stays
    /// locked for this chat, which can finish it when the user writes back.
    pub(super) async fn close_all(&self, id: BlockId) -> anyhow::Result<()> {
        for ws in self.opened_by(id) {
            let Some(what) = git::unfinished(&ws.path).await else {
                let Err(e) = self.close_branch(id, &ws.branch).await else {
                    continue;
                };
                let still_open = self.opened_by(id).iter().any(|w| w.branch == ws.branch);
                if still_open {
                    let title = format!("The folder of {} was not left tidy", ws.branch);
                    let emitter =
                        SessionEmitter::new(id, self.link.clone(), self.cache.clone()).await?;
                    emitter
                        .note("branch", &title, false, format!("{e:#}"))
                        .await;
                    self.say_closed(id, &ws.branch).await;
                } else {
                    tracing::warn!(branch = %ws.branch, error = %e, "syncing a closed branch failed");
                }
                continue;
            };
            let title = format!("{} stays locked: a {what} is not finished there", ws.branch);
            let why = format!(
                "Other chats on {} wait until this chat has finished or aborted it, in {}",
                ws.branch,
                ws.path.display()
            );
            let emitter = SessionEmitter::new(id, self.link.clone(), self.cache.clone()).await?;
            emitter.note("branch", &title, false, why).await;
        }
        Ok(())
    }
}
