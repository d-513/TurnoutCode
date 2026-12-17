//! A working chat goes on with another branch, which means in another folder: every branch has
//! its own. Either the agent asks for it ([`Runner::switch_branch`], a tool) or it has used plain
//! `git switch`, and the folder is put right when its turn ends ([`Runner::settle`]). To only do
//! something in another branch's folder it needn't move: see [`super::open`].

use super::{
    BlockState, Runner,
    acp::{Place, SessionEmitter},
    git::{self, current_branch, git, git_ok},
    workspace::{self, TURNOUT_REMOTE, WorkspaceInfo},
};
use std::path::{Path, PathBuf};
use turnout_cas::unfinished;
use turnout_protocol::{
    cas::Unfinished,
    ids::{BlockId, ProjectId},
    model::StepKind,
    rpc::{DaemonRequest, HubResponse, StartBlockSpec},
};

/// Uncommitted work taken out of one folder to be put into another.
struct Carried {
    from: PathBuf,
    /// A stash, or what [`unfinished::park`] makes.
    commit: String,
    /// Keeps it safe, also after it has arrived.
    name: String,
    /// The merge, … it is part of.
    unfinished: Option<Unfinished>,
}

const CARRIED: &str = "refs/turnout/carried/";

/// Why the branch can't be taken away from this folder, if it can't.
pub(super) async fn cant_leave(dir: &Path, branch: &str) -> Option<String> {
    let op = git::unfinished(dir).await?;
    let kept = unfinished::read(dir).await.ok().flatten();
    if kept.is_some_and(|u| u.kept.is_some()) {
        return None;
    }
    Some(format!(
        "a {op} is not finished on {branch}, and that can only be done where it was started, in \
         {}. Finish or abort it there first",
        dir.display()
    ))
}

/// Where uncommitted work taken out of the folder of `branch` is kept.
pub(super) fn carried_ref(branch: &str) -> String {
    format!("{CARRIED}{}", workspace::branch_slug(branch))
}

/// Take all uncommitted changes out of `dir`, new files included. `None` if there are none.
async fn pick_up(dir: &Path, branch: &str) -> anyhow::Result<Option<Carried>> {
    let name = carried_ref(branch);
    let unfinished = unfinished::read(dir).await?;
    let commit = if let Some(u) = &unfinished {
        // Git doesn't stash in the middle of something.
        let parked = unfinished::park(dir, u).await?;
        git(dir, &["update-ref", &name, &parked]).await?;
        unfinished::leave(dir).await?;
        parked
    } else if git::is_clean(dir).await? {
        return Ok(None);
    } else {
        // `stash create` would leave out new files.
        let mut args = git::identity(dir).await.to_vec();
        args.extend([
            "stash",
            "push",
            "--quiet",
            "--include-untracked",
            "-m",
            "turnout",
        ]);
        git(dir, &args).await?;
        // Stashes are shared between folders. Ours is only passing through there.
        let sha = git(dir, &["rev-parse", "refs/stash"]).await?;
        git(dir, &["update-ref", &name, &sha]).await?;
        if git(dir, &["rev-parse", "refs/stash"]).await.ok().as_deref() == Some(sha.as_str()) {
            git(dir, &["stash", "drop", "--quiet"]).await?;
        }
        sha
    };
    Ok(Some(Carried {
        from: dir.to_owned(),
        commit,
        name,
        unfinished,
    }))
}

/// Empty the folder of a branch that goes on elsewhere, unless something else is checked out
/// there. Its uncommitted work stays available under [`CARRIED`].
pub(super) async fn leave_clean(dir: &Path, branch: &str) -> anyhow::Result<()> {
    if current_branch(dir).await.as_deref() == Some(branch) && !git::is_unborn(dir).await {
        pick_up(dir, branch).await?;
    }
    Ok(())
}

async fn put_down(dir: &Path, c: &Carried) -> anyhow::Result<()> {
    // Sandboxes have a clone per branch instead of linked worktrees.
    if !git_ok(dir, &["cat-file", "-e", &c.commit]).await {
        let spec = format!("+{0}:{0}", c.name);
        let from = c.from.display().to_string();
        git(dir, &["fetch", "--quiet", &from, &spec]).await?;
    }
    if let Some(u) = &c.unfinished {
        unfinished::unpark(dir, &c.commit, u).await?;
        return Ok(());
    }
    if git_ok(dir, &["stash", "apply", "--quiet", "--index", &c.commit]).await {
        return Ok(());
    }
    git(dir, &["stash", "apply", "--quiet", &c.commit])
        .await
        .map(drop)
}

/// What git calls a branch in this folder: clones only have the Hub's copy of other branches.
pub(super) async fn name_in(dir: &Path, branch: &str) -> String {
    let local = format!("refs/heads/{branch}");
    match git_ok(dir, &["rev-parse", "--verify", "--quiet", &local]).await {
        true => branch.to_owned(),
        false => format!("{TURNOUT_REMOTE}/{branch}"),
    }
}

/// For the agent: nobody has run the `setup_cmd` in a folder that was made for it just now.
pub(super) async fn setup_hint(ws: &WorkspaceInfo) -> String {
    let cfg = workspace::load_repo_config(&ws.path).await;
    let cmd = cfg.ok().and_then(|c| c.setup_cmd);
    match cmd.filter(|c| ws.created && !c.trim().is_empty()) {
        Some(cmd) => format!(" This folder is new: run `{cmd}` before you build or test."),
        None => String::new(),
    }
}

pub(super) fn files(n: usize) -> String {
    format!("{n} uncommitted file{}", if n == 1 { "" } else { "s" })
}

impl Runner {
    pub(super) fn working(&self, id: BlockId) -> anyhow::Result<BlockState> {
        self.block(id)
            .ok_or_else(|| anyhow::anyhow!("this chat is not running here any more"))
    }

    /// Another chat's agent is working in the branch's folder right now.
    fn shared_now(&self, id: BlockId, project: ProjectId, branch: &str) -> bool {
        self.blocks_on(project, branch)
            .iter()
            .any(|b| *b != id && self.acp.is_busy(*b))
    }

    pub async fn overview(&self, id: BlockId) -> anyhow::Result<String> {
        match self
            .link
            .request(DaemonRequest::Overview { block_id: id })
            .await?
        {
            HubResponse::Overview(s) => {
                let dir = self.working(id)?.workspace.path;
                Ok(format!("{s}\nYour folder: {}\n", dir.display()))
            }
            _ => anyhow::bail!("unexpected answer from the Hub"),
        }
    }

    pub async fn move_to_node(&self, id: BlockId, node: String) -> anyhow::Result<String> {
        let req = DaemonRequest::MoveToNode {
            block_id: id,
            node: node.clone(),
        };
        self.link.request(req).await?;
        Ok(format!(
            "You are being moved to {node} now and will continue there. Stop here."
        ))
    }

    pub async fn switch_branch(
        &self,
        id: BlockId,
        branch: &str,
        create: bool,
        from: Option<String>,
    ) -> anyhow::Result<String> {
        let _one = self.switching.lock().await;
        let b = self.working(id)?;
        let dir = b.workspace.path.clone();
        if b.branch == branch {
            return Ok(format!("You are on {branch} already, in {}", dir.display()));
        }
        anyhow::ensure!(
            b.step != Some(StepKind::Reconcile),
            "this chat is finishing a merge into {}, so it stays on that branch",
            b.branch
        );
        if let Some(why) = cant_leave(&dir, &b.branch).await {
            anyhow::bail!("{why}");
        }
        let on = current_branch(&dir).await;
        anyhow::ensure!(
            on.as_deref() == Some(b.branch.as_str()),
            "{} is on {}, not on {}. Switch it back with plain git first",
            dir.display(),
            on.as_deref().unwrap_or("a detached commit"),
            b.branch
        );
        // The Hub needs the commits, and whoever continues here the rest.
        self.cas.sync_now(b.project.id, &b.branch, &dir).await?;

        let from = from.unwrap_or_else(|| b.branch.clone());
        let left = git::git(&dir, &["status", "--porcelain"]).await?;
        let left = left.lines().count();
        let shared = self.shared_now(id, b.project.id, &b.branch);
        let op = git::unfinished(&dir).await;
        let take = create && from == b.branch && (left > 0 || op.is_some()) && !shared;
        if let Some(op) = op.filter(|_| !take) {
            anyhow::bail!("finish or abort the {op} in {} first", dir.display());
        }

        let spec = self.ask_switch(id, branch, create.then_some(from)).await?;
        let carried = match take {
            true => pick_up(&dir, &b.branch).await?,
            false => None,
        };
        let ws = self.enter(id, &spec, carried.as_ref()).await?;

        let mut s = format!(
            "You are on {branch} now. Its folder is\n{}\nRun commands and edit files there from now on (`cd` there first).",
            ws.path.display()
        );
        if let Some(op) = op {
            s.push_str(&format!(
                " The {op} came along as it was, with {}.",
                files(left)
            ));
        } else if take {
            s.push_str(&format!(" Your {} came along.", files(left)));
        } else if left > 0 {
            s.push_str(&format!(" {} stayed on {}", files(left), b.branch));
            s.push_str(if create && shared {
                ", because another chat is working there too."
            } else {
                "."
            });
        }
        let old = name_in(&ws.path, &b.branch).await;
        s.push_str(&format!(
            " The commits of the branch you left are in `{old}`."
        ));
        s.push_str(&setup_hint(&ws).await);
        Ok(s)
    }

    async fn ask_switch(
        &self,
        id: BlockId,
        branch: &str,
        new_from: Option<String>,
    ) -> anyhow::Result<StartBlockSpec> {
        let req = DaemonRequest::SwitchBranch {
            block_id: id,
            branch: branch.to_owned(),
            new_from,
        };
        match self.link.request(req).await? {
            HubResponse::Switched(spec) => Ok(spec),
            _ => anyhow::bail!("unexpected answer from the Hub"),
        }
    }

    /// Set up the folder of the branch the Hub has put the chat on, and have the agent go on
    /// there from its next turn on.
    async fn enter(
        &self,
        id: BlockId,
        spec: &StartBlockSpec,
        carried: Option<&Carried>,
    ) -> anyhow::Result<WorkspaceInfo> {
        let ws = self.prepare(spec).await?;
        if let Some(c) = carried {
            put_down(&ws.path, c).await.map_err(|e| {
                anyhow::anyhow!(
                    "the uncommitted changes did not fit into {}; they are safe in {}: {e:#}",
                    ws.path.display(),
                    c.name
                )
            })?;
        }
        let place = Place {
            cwd: ws.path.clone(),
            env: self.chat_env(id, &ws),
        };
        // A branch it had open is its own now: no longer open, and the Hub has dropped that lock.
        if let Some(all) = self.opened.lock().unwrap().get_mut(&id) {
            all.retain(|w| w.project_id != spec.project.id || w.branch != spec.block.branch);
        }
        if let Some(b) = self.blocks.lock().unwrap().get_mut(&id) {
            b.branch = spec.block.branch.clone();
            b.lease_epoch = spec.lease_epoch;
            b.workspace = ws.clone();
            b.acp.cwd = place.cwd.clone();
            b.acp.env = place.env.clone();
        }
        if let Err(e) = self.cache.cache_block(&spec.block).await {
            tracing::warn!(error = %e, "caching block failed");
        }
        self.acp.relocate(id, place);
        if let Err(e) = self
            .cas
            .watch(spec.project.id, &spec.block.branch, &ws.path)
        {
            tracing::warn!(error = %e, "cas watcher failed to start");
        }
        self.follow_branches(spec.project.id, &ws.path).await;
        Ok(ws)
    }

    /// The end of a turn. Did the agent leave its folder on another branch? Then the chat goes on
    /// with that branch, in that branch's folder, and this one returns to its own. What happens
    /// *during* a turn is the agent's business: it may go somewhere and come back.
    pub(super) async fn settle(&self, id: BlockId) -> anyhow::Result<()> {
        let _one = self.switching.lock().await;
        let Some(b) = self.block(id) else {
            return Ok(());
        };
        let (dir, p) = (b.workspace.path.clone(), b.project.id);
        let on = current_branch(&dir).await;
        if on.as_deref() == Some(b.branch.as_str()) {
            self.strays.lock().unwrap().remove(&id);
            return Ok(());
        }
        let emitter = SessionEmitter::new(id, self.link.clone(), self.cache.clone()).await?;
        let op = git::unfinished(&dir).await;
        let stays = op.filter(|op| !op.can_travel());
        let (Some(on), None) = (&on, stays) else {
            let what = match op {
                Some(op) => format!("A {op} is not finished"),
                None => format!("The folder is on a single commit, not on {}", b.branch),
            };
            emitter.note("branch", &what, true, String::new()).await;
            return Ok(());
        };
        match self.renamed(id, on).await {
            Ok(true) => {
                self.strays.lock().unwrap().remove(&id);
                let what = format!("{} is called {on} now", b.branch);
                emitter.note("branch", &what, true, String::new()).await;
                return Ok(());
            }
            Ok(false) => {}
            Err(e) => {
                let what = format!("The folder of {} is on {on}", b.branch);
                emitter.note("branch", &what, false, format!("{e:#}")).await;
                return Ok(());
            }
        }
        // Another agent works in this folder and expects its branch there: give it back at once.
        let shared = self.shared_now(id, p, &b.branch);
        let mut stayed = 0;
        if shared {
            let back = match op {
                Some(op) => Err(format!("a {op} is not finished there")),
                None => self.give_back(&dir, &b.branch).await,
            };
            match back {
                Ok(n) => {
                    stayed = n;
                    let what = format!("The folder of {} was on {on} for a while", b.branch);
                    let why = format!(
                        "Another chat switched it with git and goes on with {on}. It is back on {} \
                         now; anything committed in it meanwhile is on {on}.",
                        b.branch
                    );
                    self.tell_others(id, p, &b.branch, &what, true, why).await;
                }
                Err(why) => {
                    // Whoever finishes last takes everybody along, with all that is in the folder.
                    self.strays.lock().unwrap().insert(id);
                    let what = format!("The folder of {} is on {on}", b.branch);
                    let mine = format!(
                        "Another chat is working in it, and it can't go back to {} ({why}). Once \
                         that chat's turn ends, both chats go on with {on}.",
                        b.branch
                    );
                    emitter.note("branch", &what, false, mine).await;
                    let theirs = format!(
                        "Another chat switched it with git and left it there ({why}). Until it is \
                         back on {0}, commits made in it go to {on}, and when this turn ends this chat \
                         goes on with {on} too. To stay on {0}, sort that out and switch the folder \
                         back with git.",
                        b.branch
                    );
                    self.tell_others(id, p, &b.branch, &what, false, theirs)
                        .await;
                    return Ok(());
                }
            }
        }
        let mut movers = vec![id];
        {
            let mut strays = self.strays.lock().unwrap();
            for other in self.blocks_on(p, &b.branch) {
                if strays.remove(&other) && other != id {
                    movers.push(other);
                }
            }
        }
        let what = match shared {
            true => format!("The folder of {} went back to it, not to {on}", b.branch),
            false => format!("The folder of {} is on {on}", b.branch),
        };
        if b.step == Some(StepKind::Reconcile) || !self.acp.can_move(id) {
            let why = "This chat can't follow there. Ask the agent to switch back, or start a \
                       chat on that branch.";
            emitter.note("branch", &what, false, why.into()).await;
            return Ok(());
        }

        // The Hub has to know the branch before it can put the chat on it.
        self.cas.publish_branches(p, &dir).await?;
        let spec = match self.ask_switch(id, on, None).await {
            Ok(s) => s,
            Err(e) => {
                emitter.note("branch", &what, false, format!("{e:#}")).await;
                return Ok(());
            }
        };
        // What is in a shared folder may be the other agent's too: it stays.
        let carried = match shared {
            true => None,
            false => pick_up(&dir, on).await?,
        };
        self.return_home(&dir, &b.branch).await?;
        if let Err(e) = self.enter(id, &spec, carried.as_ref()).await {
            let what = format!("Going on on {on} did not work out completely");
            emitter.note("branch", &what, false, format!("{e:#}")).await;
            return Err(e);
        }
        if stayed > 0 {
            let what = format!("{} stayed on {}", files(stayed), b.branch);
            let why = format!(
                "Another chat is working in the folder of {}, so that folder went back to it, with \
                 what was not committed there.",
                b.branch
            );
            emitter.note("branch", &what, true, why).await;
        }
        for other in movers.into_iter().skip(1) {
            if let Ok(spec) = self.ask_switch(other, on, None).await {
                self.enter(other, &spec, None).await?;
            }
        }
        Ok(())
    }

    /// Put a folder that is on another branch back on `branch`, uncommitted changes and all.
    /// `Ok`: how many uncommitted files are in it; `Err`: why it can't go back.
    async fn give_back(&self, dir: &Path, branch: &str) -> Result<usize, String> {
        if let Err(e) = git(dir, &["checkout", "--quiet", branch, "--"]).await {
            let e = format!("{e:#}");
            let why = e.lines().find(|l| !l.trim().is_empty()).unwrap_or(&e);
            return Err(format!("git refused: {}", why.trim()));
        }
        let left = git(dir, &["status", "--porcelain"]).await;
        Ok(left.map(|l| l.lines().count()).unwrap_or(0))
    }

    /// A note in every other chat that works on this branch right now.
    async fn tell_others(
        &self,
        id: BlockId,
        p: ProjectId,
        branch: &str,
        what: &str,
        ok: bool,
        why: String,
    ) {
        for other in self.blocks_on(p, branch) {
            if other == id || !self.acp.is_busy(other) {
                continue;
            }
            match SessionEmitter::new(other, self.link.clone(), self.cache.clone()).await {
                Ok(e) => e.note("branch", what, ok, why.clone()).await,
                Err(e) => tracing::warn!(error = %e, "can't tell another chat"),
            }
        }
    }

    /// Put a clean folder back on its branch.
    async fn return_home(&self, dir: &Path, branch: &str) -> anyhow::Result<()> {
        if git_ok(dir, &["checkout", "--quiet", branch, "--"]).await {
            return Ok(());
        }
        // Renamed or deleted: start again from what the Hub has.
        let theirs = format!("refs/remotes/{TURNOUT_REMOTE}/{branch}");
        if git_ok(
            dir,
            &["checkout", "--quiet", "--no-track", "-b", branch, &theirs],
        )
        .await
        {
            return Ok(());
        }
        git(dir, &["checkout", "--quiet", "--detach"])
            .await
            .map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn uncommitted_work_moves_between_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
        let g = |dir: &Path, args: &'static [&'static str]| {
            let dir = dir.to_owned();
            async move {
                let mut all = vec![
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t",
                    "-c",
                    "commit.gpgsign=false",
                ];
                all.extend(args);
                git(&dir, &all).await.unwrap()
            }
        };
        std::fs::create_dir(&a).unwrap();
        g(&a, &["init", "-q", "-b", "main"]).await;
        std::fs::write(a.join("f"), "1\n").unwrap();
        g(&a, &["add", "f"]).await;
        g(&a, &["commit", "-qm", "i"]).await;
        g(&a, &["branch", "side"]).await;
        // Somebody's stash stays the newest one.
        std::fs::write(a.join("f"), "theirs\n").unwrap();
        g(&a, &["stash", "push", "-q", "-m", "mine"]).await;

        assert!(pick_up(&a, "side").await.unwrap().is_none());
        std::fs::write(a.join("f"), "2\n").unwrap();
        std::fs::write(a.join("staged"), "s").unwrap();
        g(&a, &["add", "staged"]).await;
        std::fs::write(a.join("new"), "n").unwrap();
        // Once into a worktree, once into a clone.
        let c = pick_up(&a, "side").await.unwrap().unwrap();
        assert!(git::is_clean(&a).await.unwrap());
        assert!(g(&a, &["stash", "list"]).await.ends_with("mine"));
        g(&a, &["worktree", "add", "-q", "../b", "side"]).await;
        put_down(&b, &c).await.unwrap();
        g(tmp.path(), &["clone", "-q", "a", "c"]).await;
        let clone = tmp.path().join("c");
        put_down(&clone, &c).await.unwrap();
        for dir in [&b, &clone] {
            let s = git(dir, &["status", "--porcelain"]).await.unwrap();
            assert_eq!(s, " M f\nA  staged\n?? new", "{}", dir.display());
        }
    }

    /// A merge that is going on comes along to a new branch.
    #[tokio::test]
    async fn an_unfinished_merge_moves_between_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b, clone) = (
            tmp.path().join("a"),
            tmp.path().join("b"),
            tmp.path().join("c"),
        );
        let g = async |dir: &Path, args: &[&str]| {
            let mut all = vec!["-c", "user.name=t", "-c", "user.email=t@t"];
            all.extend(["-c", "commit.gpgsign=false"]);
            all.extend(args);
            git(dir, &all).await
        };
        std::fs::create_dir(&a).unwrap();
        g(&a, &["init", "-q", "-b", "main"]).await.unwrap();
        for (on, text) in [("main", "1\n"), ("side", "2\n"), ("main", "3\n")] {
            let _ = g(&a, &["checkout", "-q", "-B", on]).await;
            if text == "3\n" {
                g(&a, &["reset", "-q", "--hard", "side~1"]).await.unwrap();
            }
            std::fs::write(a.join("f"), text).unwrap();
            g(&a, &["add", "f"]).await.unwrap();
            g(&a, &["commit", "-qm", text]).await.unwrap();
        }
        assert!(g(&a, &["merge", "side"]).await.is_err());
        std::fs::write(a.join("new"), "n").unwrap();
        let c = pick_up(&a, "main").await.unwrap().unwrap();
        assert!(git::is_clean(&a).await.unwrap());
        assert_eq!(git::unfinished(&a).await, None);

        g(&a, &["worktree", "add", "-q", "-b", "other", "../b"])
            .await
            .unwrap();
        g(tmp.path(), &["clone", "-q", "a", "c"]).await.unwrap();
        for dir in [&b, &clone] {
            put_down(dir, &c).await.unwrap();
            let s = git(dir, &["status", "--porcelain"]).await.unwrap();
            assert_eq!(s, "UU f\n?? new", "{}", dir.display());
            g(dir, &["add", "f"]).await.unwrap();
            g(dir, &["commit", "-qm", "merged"]).await.unwrap();
            let parents = g(dir, &["log", "-1", "--format=%p"]).await.unwrap();
            assert_eq!(parents.split(' ').count(), 2);
        }
    }
}
