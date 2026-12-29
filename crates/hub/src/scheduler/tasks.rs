//! Tasks ([`turnout_protocol::tasks`]): Turnout keeps an agent at a Build step, round by
//! round, until the check passes and a reviewer agrees, or it needs the user.
//!
//! * A turn of the worker ends: the task waits for the node's check (`checking`); the chat stays
//!   `running` meanwhile, without a hold, so that the check and the reviewer find it idle and
//!   messages of the user wait.
//! * Red: the check's output is news for the agent anyway (catch-up); Turnout's next message says
//!   what to do with it. Green: Turnout commits the round, then starts the reviewer, or it is done.
//! * The reviewer is a hidden chat on the same branch (`reviews`), a fresh session of another
//!   agent if the node has one, in a Review step; it gets goal, plan, diff and check, not the
//!   conversation. Its `verdict` is recorded on the round as it arrives, and acted on once.
//! * The limit, or the same failure or problem twice: needs the user, with what is still open. A
//!   message of the user then starts another round.
//! * Every change of a task compares its state and round (`db::tasks::update`), and one task
//!   is moved on at a time ([`Scheduler::claim`]): of events that race, one acts.

use super::{Scheduler, edit::For, ops::NewBlock, transcript::label};
use crate::{
    db,
    error::{ApiErr, ApiResult},
    git::slugify,
};
use std::collections::BTreeSet;
use turnout_protocol::{
    artifacts::PLANS_DIR,
    events::{NoticeLevel, ServerEvent},
    ids::{BlockId, NodeId, SessionEventId},
    model::{Block, BlockStatus, CheckState, HarnessKind, IsolationTier, SessionPayload, StepKind},
    now_ms,
    tasks::{self as t, Round, Task, TaskAction, TaskSpec, TaskState},
};

/// How the check after a turn went, as far as a task cares.
#[derive(Clone, Debug)]
pub(crate) enum Checked {
    Ran {
        state: CheckState,
        command: String,
        output: String,
    },
    /// The repo has no check.
    None,
    /// It passed before, and nothing changed since.
    Unchanged,
}

/// What the reviewer is shown of a diff at most.
const DIFF_MAX: usize = 60_000;
/// Agents that review, in this order of preference.
const REVIEWERS: [HarnessKind; 3] = [
    HarnessKind::ClaudeCode,
    HarnessKind::Codex,
    HarnessKind::Antigravity,
];

fn cut(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let mut at = max;
    while !s.is_char_boundary(at) {
        at -= 1;
    }
    format!("{}\n[… {} more bytes]", &s[..at], s.len() - at)
}

/// The last lines of a check's output, for people and agents.
fn tail(output: &str, lines: usize) -> String {
    let all: Vec<&str> = output.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

fn validate(spec: &TaskSpec) -> ApiResult<TaskSpec> {
    let goal = spec.goal.trim();
    if goal.is_empty() {
        return Err(ApiErr::BadRequest("a task needs a goal".into()));
    }
    if !(1..=t::MAX_LIMIT).contains(&spec.limit) {
        return Err(ApiErr::BadRequest(format!(
            "a task may have 1 to {} rounds",
            t::MAX_LIMIT
        )));
    }
    Ok(TaskSpec {
        goal: goal.to_owned(),
        ..spec.clone()
    })
}

/// Turnout's message for the next round after a failed check.
fn after_failure(round: u32, limit: u32, command: &str, state: CheckState) -> String {
    let how = match state {
        CheckState::TimedOut => "took too long and was stopped",
        _ => "failed",
    };
    format!(
        "Round {round} of {limit}. Turnout's check `{command}` {how} after your turn; its output is \
         above. Find the cause and fix it, then end your turn: Turnout runs the check again."
    )
}

/// Turnout's message for the next round after a review, with the problems word for word.
fn after_review(round: u32, limit: u32, who: HarnessKind, problems: &[String]) -> String {
    let list: Vec<String> = problems
        .iter()
        .enumerate()
        .map(|(i, p)| format!("{}. {p}", i + 1))
        .collect();
    format!(
        "Round {round} of {limit}. A reviewer ({}) found these problems:\n\n{}\n\nFix them, then \
         end your turn: Turnout checks and reviews again.",
        label(who),
        list.join("\n")
    )
}

/// The user's "one more round".
fn once_more(round: u32, limit: u32, open: &[String]) -> String {
    let list: Vec<String> = open.iter().map(|p| format!("- {p}")).collect();
    format!(
        "Round {round} of {limit}. Still open:\n\n{}\n\nFix it, then end your turn.",
        list.join("\n")
    )
}

impl Scheduler {
    fn claim(&self, b: BlockId) -> Option<Claimed<'_>> {
        let new = self.advancing.lock().unwrap().insert(b);
        new.then(|| Claimed { s: self, b })
    }

    async fn task(&self, b: BlockId) -> ApiResult<Option<Task>> {
        Ok(db::tasks::get(&self.state.db, b).await?)
    }

    /// Write `next` if `was` is still current. Emits the chat.
    async fn save_task(&self, b: BlockId, was: &Task, next: &Task) -> ApiResult<bool> {
        let saved = db::tasks::update(&self.state.db, b, was, next).await?;
        if saved {
            self.emit_block(b).await;
        }
        Ok(saved)
    }

    // ---- starting ------------------------------------------------------------------------

    /// A new chat is a task: checked before anything is created.
    pub(super) fn task_spec(nb: &NewBlock) -> ApiResult<Option<TaskSpec>> {
        let Some(spec) = &nb.task else {
            return Ok(None);
        };
        if nb.prompt.as_deref().is_none_or(|p| p.trim().is_empty()) {
            return Err(ApiErr::BadRequest("a task needs a message".into()));
        }
        validate(spec).map(Some)
    }

    /// Record the task of a chat that was just created with its first message.
    pub(super) async fn begin_task(
        &self,
        b: BlockId,
        spec: TaskSpec,
        first: SessionEventId,
    ) -> ApiResult<()> {
        let task = Task {
            goal: spec.goal,
            review: spec.review,
            limit: spec.limit,
            round: 1,
            state: TaskState::Working,
            has_check: None,
            why: None,
            open: vec![],
            report: None,
            rounds: vec![Round {
                round: 1,
                message: first,
                automatic: false,
                check: None,
                failure: None,
                commit: None,
                reviewer_block: None,
                reviewer: None,
                verdict: None,
                problems: vec![],
            }],
        };
        db::tasks::insert(&self.state.db, b, &task).await?;
        Ok(())
    }

    /// A message of the user. One to a task that needs them starts another round.
    pub(super) async fn task_message(&self, b: BlockId, ev: SessionEventId) -> ApiResult<()> {
        let Some(was) = self.task(b).await? else {
            return Ok(());
        };
        if was.state != TaskState::NeedsYou {
            return Ok(());
        }
        let mut next = was.clone();
        self.next_round(&mut next, ev, false);
        self.save_task(b, &was, &next).await?;
        Ok(())
    }

    fn next_round(&self, t: &mut Task, message: SessionEventId, automatic: bool) {
        t.round += 1;
        t.limit = t.limit.max(t.round);
        t.state = TaskState::Working;
        t.why = None;
        t.open.clear();
        t.rounds.push(Round {
            round: t.round,
            message,
            automatic,
            check: None,
            failure: None,
            commit: None,
            reviewer_block: None,
            reviewer: None,
            verdict: None,
            problems: vec![],
        });
    }

    // ---- the worker's turn ---------------------------------------------------------------

    /// The worker's turn ended (called under `lock`). `true`: the task waits for the check, and
    /// the chat stays `running`.
    pub(super) async fn task_turn_ended(&self, b: &Block) -> ApiResult<bool> {
        let Some(was) = self.task(b.id).await? else {
            return Ok(false);
        };
        if was.state != TaskState::Working {
            return Ok(false);
        }
        let next = Task {
            state: TaskState::Checking,
            ..was.clone()
        };
        db::tasks::update(&self.state.db, b.id, &was, &next)
            .await
            .map_err(Into::into)
    }

    /// The worker stopped or failed in the middle of a round (called under `lock`).
    pub(super) async fn task_interrupted(&self, b: BlockId, why: &str) -> ApiResult<()> {
        let Some(was) = self.task(b).await? else {
            return Ok(());
        };
        if was.state.is_over() {
            return Ok(());
        }
        let next = Task {
            state: TaskState::NeedsYou,
            why: Some(why.to_owned()),
            open: was.open.clone(),
            ..was.clone()
        };
        db::tasks::update(&self.state.db, b, &was, &next).await?;
        Ok(())
    }

    /// The node checked (or didn't) after a turn of chat `b`.
    pub(crate) fn task_checked(&self, b: BlockId, checked: Checked) {
        let me = self.clone();
        tokio::spawn(async move {
            if let Err(e) = me.after_check(b, checked).await {
                tracing::warn!(block = %b, error = %e, "moving the task on after its check failed");
            }
        });
    }

    async fn after_check(&self, b: BlockId, checked: Checked) -> ApiResult<()> {
        let Some(_one) = self.claim(b) else {
            return Ok(());
        };
        let Some(was) = self.task(b).await? else {
            return Ok(());
        };
        if was.state != TaskState::Checking {
            return Ok(());
        }
        let mut next = was.clone();
        let round = next.rounds.last_mut().expect("a task has a round");
        match checked {
            Checked::Ran {
                state: CheckState::Running | CheckState::Stopped,
                ..
            } => return Ok(()),
            Checked::Ran {
                state: CheckState::Passed,
                ..
            } => {
                round.check = Some(CheckState::Passed);
                next.has_check = Some(true);
            }
            Checked::Unchanged => round.check = Some(CheckState::Passed),
            Checked::None => next.has_check = Some(false),
            Checked::Ran {
                state,
                command,
                output,
            } => {
                round.check = Some(state);
                let key = t::failure_key(&output);
                round.failure = Some(key.clone());
                next.has_check = Some(true);
                let before = was
                    .rounds
                    .iter()
                    .rev()
                    .nth(1)
                    .and_then(|r| r.failure.as_ref());
                let open = vec![format!("`{command}` fails:\n{}", tail(&output, 20))];
                if before == Some(&key) {
                    return self
                        .needs_you(b, &was, next, "The check failed the same way twice.", open)
                        .await;
                }
                if was.round >= was.limit {
                    let why = format!("{}, and the check still fails.", rounds(was.limit));
                    return self.needs_you(b, &was, next, &why, open).await;
                }
                let text = after_failure(was.round + 1, was.limit, &command, state);
                return self.send_round(b, &was, next, text).await;
            }
        }
        self.green(b, &was, next).await
    }

    /// The check passed, or there is none: commit the round, then review or done.
    async fn green(&self, b: BlockId, was: &Task, mut next: Task) -> ApiResult<()> {
        let block = self.block(b).await?;
        next.rounds.last_mut().unwrap().commit = self.commit_round(&block, &next).await;
        if !next.review {
            return self.done(b, was, next).await;
        }
        match self.start_review(&block, &next).await {
            Ok((reviewer, harness)) => {
                let round = next.rounds.last_mut().unwrap();
                round.reviewer_block = Some(reviewer);
                round.reviewer = Some(harness);
                next.state = TaskState::Reviewing;
                self.save_task(b, was, &next).await?;
                Ok(())
            }
            Err(e) => {
                let why = format!("The reviewer could not start: {e}");
                self.needs_you(b, was, next, &why, vec![]).await
            }
        }
    }

    /// Commit what the round changed: "Round N: <goal>". `None`: nothing to commit, or it failed
    /// (said in a notice).
    async fn commit_round(&self, b: &Block, t: &Task) -> Option<String> {
        let (p, branch) = (b.project_id, b.branch.as_str());
        let tip = format!("refs/heads/{branch}");
        let message = format!("Round {}: {}", t.round, one_line(&t.goal));
        let made = async {
            let _merging = self.merge_lock.lock().await;
            let before = self.state.repos.rev_parse(p, &tip).await?;
            // The worker's turn is over and the reviewer isn't there yet: nobody works there.
            let res = self.commit_held(p, branch, &message, For::Merge).await;
            let after = self.state.repos.rev_parse(p, &tip).await?;
            match (res, after) {
                (_, Some(after)) if Some(&after) != before.as_ref() => Ok(Some(after)),
                (Ok(()), _) => Ok(None),
                (Err(e), _) => Err(e),
            }
        };
        match made.await {
            Ok(c) => {
                crate::branches::changed(&self.state, p);
                c
            }
            Err(e) => {
                tracing::debug!(%branch, error = %e, "no commit for the round");
                if !e.to_string().contains("nothing to commit") {
                    self.notice_project(
                        p,
                        NoticeLevel::Error,
                        format!("Round {} on {branch} was not committed: {e}", t.round),
                    )
                    .await;
                }
                None
            }
        }
    }

    /// Turnout's message for the next round: recorded, and the chat goes on.
    async fn send_round(
        &self,
        b: BlockId,
        was: &Task,
        mut next: Task,
        text: String,
    ) -> ApiResult<()> {
        let id = SessionEventId::new();
        self.next_round(&mut next, id, true);
        if !self.save_task(b, was, &next).await? {
            return Ok(());
        }
        let said = SessionPayload::UserPrompt {
            text,
            attachments: vec![],
            step: Some(StepKind::Build),
        };
        let ev = db::events::append(&self.state.db, id, b, &said, now_ms(), Some(id))
            .await?
            .ok_or_else(|| ApiErr::Internal(anyhow::anyhow!("duplicate session event id")))?;
        self.state
            .emit_for_block(b, ServerEvent::SessionEventAppended { event: ev })
            .await;
        self.go_on(b).await
    }

    /// The chat stayed `running` while Turnout checked: now it runs again, or waits.
    async fn go_on(&self, b: BlockId) -> ApiResult<()> {
        {
            let _g = self.lock.lock().await;
            if self.block(b).await?.status == BlockStatus::Running
                && db::leases::get_hold(&self.state.db, b).await?.is_none()
            {
                db::blocks::set_status(&self.state.db, b, BlockStatus::Completed, now_ms()).await?;
            }
        }
        self.submit(b).await?;
        Ok(())
    }

    /// The chat stops by itself: `status` unless the user stopped it or wrote meanwhile.
    async fn settle_task(&self, b: BlockId, status: BlockStatus) -> ApiResult<()> {
        let waiting = {
            let _g = self.lock.lock().await;
            let block = self.block(b).await?;
            let idle = block.status == BlockStatus::Running
                && db::leases::get_hold(&self.state.db, b).await?.is_none();
            if idle {
                db::blocks::set_status(&self.state.db, b, status, now_ms()).await?;
                self.emit_block(b).await;
            }
            idle && !self.undelivered(b).await?.is_empty()
        };
        if waiting {
            self.submit(b).await?;
        }
        Ok(())
    }

    async fn needs_you(
        &self,
        b: BlockId,
        was: &Task,
        mut next: Task,
        why: &str,
        open: Vec<String>,
    ) -> ApiResult<()> {
        next.state = TaskState::NeedsYou;
        next.why = Some(why.to_owned());
        next.open = open;
        if !self.save_task(b, was, &next).await? {
            return Ok(());
        }
        self.settle_task(b, BlockStatus::NeedsApproval).await?;
        Ok(())
    }

    async fn done(&self, b: BlockId, was: &Task, mut next: Task) -> ApiResult<()> {
        let block = self.block(b).await?;
        next.state = TaskState::Done;
        next.why = None;
        next.open.clear();
        next.report = match self.write_report(&block, &next).await {
            Ok(p) => Some(p),
            Err(e) => {
                tracing::warn!(block = %b, error = %e, "the task's report could not be written");
                None
            }
        };
        if !self.save_task(b, was, &next).await? {
            return Ok(());
        }
        self.settle_task(b, BlockStatus::Completed).await?;
        Ok(())
    }

    /// `POST /blocks/{id}/task`.
    pub async fn task_action(&self, b: BlockId, action: TaskAction) -> ApiResult<Block> {
        let Some(_one) = self.claim(b) else {
            return Err(ApiErr::Conflict(
                "Turnout is just moving this task on".into(),
            ));
        };
        let Some(was) = self.task(b).await? else {
            return Err(ApiErr::NotFound(format!("task {b}")));
        };
        if was.state != TaskState::NeedsYou {
            return Err(ApiErr::Conflict("the task doesn't need you".into()));
        }
        let block = self.block(b).await?;
        if block.status == BlockStatus::Running || block.status == BlockStatus::QueuedForLease {
            return Err(ApiErr::Conflict("the agent is at work".into()));
        }
        match action {
            TaskAction::Finish => self.done(b, &was, was.clone()).await?,
            TaskAction::Continue => {
                self.usable(block.project_id, &block.branch).await?;
                let mut open = was.open.clone();
                if open.is_empty() {
                    open.push(format!("The goal: {}", was.goal));
                }
                let text = once_more(was.round + 1, was.limit.max(was.round + 1), &open);
                let next = Task {
                    open,
                    ..was.clone()
                };
                self.send_round(b, &was, next, text).await?;
            }
        }
        self.block(b).await
    }

    // ---- the reviewer --------------------------------------------------------------------

    /// Another agent than `worker` that is installed on `node` and logged in there (a login in
    /// the credentials, or a computer, which has its own), else `worker`.
    pub(super) async fn reviewer_for(
        &self,
        worker: HarnessKind,
        node: Option<NodeId>,
    ) -> ApiResult<HarnessKind> {
        let db = &self.state.db;
        let Some(n) = node else { return Ok(worker) };
        let Some(n) = db::nodes::get(db, n).await? else {
            return Ok(worker);
        };
        let installed = n
            .capabilities
            .runner
            .map(|r| r.harnesses)
            .unwrap_or_default();
        let logins: std::collections::HashSet<HarnessKind> = match self.state.node_owner(n.id).await
        {
            Some(owner) => db::credentials::list_for_user(db, owner)
                .await?
                .iter()
                .flat_map(|c| {
                    turnout_protocol::credentials::agents_of(&c.tool)
                        .iter()
                        .copied()
                })
                .collect(),
            None => Default::default(),
        };
        let computer = n.isolation_tier == IsolationTier::Host;
        Ok(REVIEWERS
            .into_iter()
            .find(|h| *h != worker && installed.contains(h) && (computer || logins.contains(h)))
            .unwrap_or(worker))
    }

    /// The node that has the branch (where the worker was).
    async fn node_of(&self, b: &Block) -> ApiResult<Option<NodeId>> {
        let lease = db::leases::get(&self.state.db, b.project_id, &b.branch).await?;
        Ok(lease.and_then(|l| l.holder_node_id).or(b.target_node_id))
    }

    /// The plan the task works from: the newest one its chat wrote or was given.
    async fn plan_of(&self, b: BlockId) -> ApiResult<Option<String>> {
        let events = db::events::conversation(&self.state.db, b).await?;
        let mut plan = None;
        for e in events {
            match e.payload {
                SessionPayload::UserPrompt { attachments, .. } => {
                    if let Some(p) = attachments.iter().rev().find(|a| is_plan(a)) {
                        plan = Some(p.clone());
                    }
                }
                SessionPayload::Artifact { path, deleted } if is_plan(&path) => {
                    plan = (!deleted).then_some(path);
                }
                _ => {}
            }
        }
        Ok(plan)
    }

    async fn diff_of(&self, b: &Block, max: usize) -> String {
        let p = db::projects::get(&self.state.db, b.project_id)
            .await
            .ok()
            .flatten();
        let base = b
            .parent_branch
            .clone()
            .or(p.map(|p| p.default_branch))
            .unwrap_or_default();
        let head = format!("refs/heads/{}", b.branch);
        match self
            .state
            .repos
            .diff_patch(b.project_id, &format!("refs/heads/{base}"), &head)
            .await
        {
            Ok(d) if d.trim().is_empty() => format!("(no changes against {base})"),
            Ok(d) => cut(&d, max),
            Err(e) => format!("(no diff against {base}: {e})"),
        }
    }

    async fn start_review(&self, b: &Block, task: &Task) -> ApiResult<(BlockId, HarnessKind)> {
        let node = self.node_of(b).await?;
        let harness = self.reviewer_for(b.harness, node).await?;
        let plan = self.plan_of(b.id).await?;
        let diff = self.diff_of(b, DIFF_MAX).await;
        let check = match (task.has_check, task.rounds.last().and_then(|r| r.check)) {
            (Some(false), _) => "The repository has no check.".to_owned(),
            (_, Some(CheckState::Passed)) => "Turnout's check passed.".to_owned(),
            (_, Some(s)) => format!("Turnout's check: {s}."),
            _ => "Turnout's check did not run.".to_owned(),
        };
        let plan_line = match &plan {
            Some(p) => format!("The plan is attached: {p}."),
            None => "There is no plan.".to_owned(),
        };
        let prompt = format!(
            "Review the work of another agent on branch `{}`. You don't see its conversation, only \
             what it was asked to do and what it did. Change nothing.\n\n\
             Goal: {}\n\n{plan_line}\n{check}\n\nThe changes (`git diff {}...{}`):\n\n```diff\n{diff}\n```\n\n\
             Judge the changes against the goal and the plan: is it done, is it correct, is \
             anything missing or broken? You may read the code in this folder. End with Turnout's \
             `verdict` tool: ok, or the problems, each one specific enough to fix without asking you.",
            b.branch,
            task.goal,
            b.parent_branch.as_deref().unwrap_or("its base"),
            b.branch,
        );
        let created = Box::pin(self.create_block(NewBlock {
            project_id: b.project_id,
            title: format!("Review: {}", b.title),
            branch: b.branch.clone(),
            parent_branch: None,
            harness,
            permission_mode: None,
            model: None,
            effort: None,
            use_browser: Some(b.use_browser),
            desktop_mode: Some(b.desktop_mode),
            target_node_id: node,
            sandbox_backend_id: None,
            prompt: Some(prompt),
            attachments: plan.into_iter().collect(),
            step: Some(StepKind::Review),
            step_input: None,
            task: None,
            reviews: Some(b.id),
            depends_on: vec![],
            title_source: turnout_protocol::model::TitleSource::Turnout,
            submit: true,
        }))
        .await?;
        Ok((created.id, harness))
    }

    /// A reviewer's `verdict` arrived (from its node, in order with its other events).
    pub(super) async fn verdict(
        &self,
        reviewer: BlockId,
        ok: bool,
        problems: &[String],
    ) -> ApiResult<()> {
        let Some(b) = db::tasks::review_of(&self.state.db, reviewer).await? else {
            return Ok(());
        };
        let Some(was) = self.task(b).await? else {
            return Ok(());
        };
        let last = was.rounds.last().unwrap();
        if was.state != TaskState::Reviewing
            || last.reviewer_block != Some(reviewer)
            || last.verdict.is_some()
        {
            return Ok(());
        }
        let mut next = was.clone();
        let round = next.rounds.last_mut().unwrap();
        round.verdict = Some(ok);
        round.problems = problems.to_vec();
        // Same state and round: the reviewing state moves on in `after_review`.
        db::tasks::update(&self.state.db, b, &was, &next).await?;
        self.emit_block(b).await;
        self.review_soon(b);
        Ok(())
    }

    /// A reviewer's turn is over (or it failed).
    pub(super) async fn reviewer_ended(&self, reviewer: BlockId) -> ApiResult<()> {
        if let Some(b) = db::tasks::review_of(&self.state.db, reviewer).await? {
            self.review_soon(b);
        }
        Ok(())
    }

    fn review_soon(&self, b: BlockId) {
        let me = self.clone();
        tokio::spawn(async move {
            if let Err(e) = me.after_review(b).await {
                tracing::warn!(block = %b, error = %e, "moving on after a review failed");
            }
        });
    }

    async fn after_review(&self, b: BlockId) -> ApiResult<()> {
        let Some(_one) = self.claim(b) else {
            return Ok(());
        };
        let Some(was) = self.task(b).await? else {
            return Ok(());
        };
        if was.state != TaskState::Reviewing {
            return Ok(());
        }
        let last = was.rounds.last().unwrap().clone();
        let next = was.clone();
        match last.verdict {
            Some(true) => self.done(b, &was, next).await,
            Some(false) => {
                let seen: BTreeSet<String> = was.rounds[..was.rounds.len() - 1]
                    .iter()
                    .flat_map(|r| r.problems.iter().map(|p| t::problem_key(p)))
                    .collect();
                if last
                    .problems
                    .iter()
                    .any(|p| seen.contains(&t::problem_key(p)))
                {
                    let why = "The reviewer found the same problem again.";
                    return self.needs_you(b, &was, next, why, last.problems).await;
                }
                if was.round >= was.limit {
                    let why = format!(
                        "{}, and the reviewer still finds problems.",
                        rounds(was.limit)
                    );
                    return self.needs_you(b, &was, next, &why, last.problems).await;
                }
                let who = last.reviewer.unwrap_or(HarnessKind::ClaudeCode);
                let text = after_review(was.round + 1, was.limit, who, &last.problems);
                self.send_round(b, &was, next, text).await
            }
            None => {
                let ended = match last.reviewer_block {
                    Some(r) => self.block(r).await?.status.is_terminal(),
                    None => true,
                };
                if !ended {
                    return Ok(());
                }
                let why = "The reviewer ended without a verdict.";
                self.needs_you(b, &was, next, why, vec![]).await
            }
        }
    }

    async fn write_report(&self, b: &Block, task: &Task) -> ApiResult<String> {
        let plan = self.plan_of(b.id).await?;
        let stem = match &plan {
            Some(p) => p.trim_end_matches(".md").to_owned(),
            None => {
                let s: String = slugify(&one_line(&task.goal)).chars().take(48).collect();
                format!("{PLANS_DIR}/{}", s.trim_end_matches('-'))
            }
        };
        let path = format!("{stem}.report.md");
        let text = report(b, task, plan.as_deref());
        self.put_artifact(b.project_id, &path, None, text.as_bytes())
            .await?;
        Ok(path)
    }

    /// After a Hub restart: tasks whose next step was due.
    pub(crate) async fn resume_tasks(&self) -> ApiResult<()> {
        let rows = sqlx::query_scalar::<_, String>(
            "SELECT block_id FROM tasks WHERE json_extract(json, '$.state') = 'reviewing'",
        )
        .fetch_all(&self.state.db)
        .await?;
        for b in rows {
            if let Ok(b) = b.parse() {
                self.review_soon(b);
            }
        }
        Ok(())
    }
}

/// Released when dropped.
struct Claimed<'a> {
    s: &'a Scheduler,
    b: BlockId,
}

impl Drop for Claimed<'_> {
    fn drop(&mut self) {
        self.s.advancing.lock().unwrap().remove(&self.b);
    }
}

fn is_plan(path: &str) -> bool {
    path.starts_with(&format!("{PLANS_DIR}/"))
        && path.ends_with(".md")
        && !path.ends_with(".report.md")
}

/// "1 round", "3 rounds".
fn rounds(n: u32) -> String {
    if n == 1 {
        "1 round".into()
    } else {
        format!("{n} rounds")
    }
}

fn one_line(s: &str) -> String {
    let l = s.lines().next().unwrap_or_default().trim();
    if l.chars().count() > 72 {
        let mut t: String = l.chars().take(71).collect();
        t.push('…');
        t
    } else {
        l.to_owned()
    }
}

/// The report of a finished task, for the artifacts.
fn report(b: &Block, task: &Task, plan: Option<&str>) -> String {
    let mut out = format!("# Report: {}\n\n", one_line(&task.goal));
    let rounds = match task.round {
        1 => "1 round".to_owned(),
        n => format!("{n} rounds"),
    };
    out += &format!(
        "Done in {rounds} on branch `{}` by {}. The branch is ready to merge.\n\n",
        b.branch,
        label(b.harness)
    );
    if let Some(p) = plan {
        out += &format!(
            "Plan: [{p}]({})\n\n",
            p.trim_start_matches(&format!("{PLANS_DIR}/"))
        );
    }
    if task.has_check == Some(false) {
        out += "The repository has no check (`check_cmd` in `.turnout.toml`).\n\n";
    }
    out += "| Round | Check | Review | Commit |\n|---|---|---|---|\n";
    for r in &task.rounds {
        let check = r.check.map_or("–".to_owned(), |c| c.to_string());
        let review = match (r.verdict, r.problems.len()) {
            (Some(true), _) => "agreed".to_owned(),
            (Some(false), 1) => "1 problem".to_owned(),
            (Some(false), n) => format!("{n} problems"),
            (None, _) => "–".to_owned(),
        };
        let commit = r
            .commit
            .as_deref()
            .map_or("–".to_owned(), |c| format!("`{}`", &c[..c.len().min(7)]));
        out += &format!("| {} | {check} | {review} | {commit} |\n", r.round);
    }
    let found: Vec<&Round> = task
        .rounds
        .iter()
        .filter(|r| !r.problems.is_empty())
        .collect();
    if !found.is_empty() {
        out += "\n## What the reviewer found\n";
        for r in found {
            out += &format!("\n### Round {}\n\n", r.round);
            for p in &r.problems {
                out += &format!("- {p}\n");
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_say_the_round_and_the_problems_word_for_word() {
        let m = after_review(
            2,
            3,
            HarnessKind::Codex,
            &["No test for logout.".into(), "Typo in README".into()],
        );
        assert!(m.starts_with("Round 2 of 3."), "{m}");
        assert!(
            m.contains("1. No test for logout.\n2. Typo in README"),
            "{m}"
        );
        let m = after_failure(3, 3, "make test", CheckState::Failed);
        assert!(m.contains("`make test` failed"), "{m}");
    }

    #[test]
    fn plans_are_not_reports() {
        assert!(is_plan("plans/login.md"));
        assert!(!is_plan("plans/login.report.md"));
        assert!(!is_plan("notes/login.md"));
    }
}
