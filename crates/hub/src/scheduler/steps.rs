//! Steps the user chooses for a message: Plan, Build (and Fix, a Build with the problems of a
//! review), Review. The user's text is only their own words; the step's brief is made here, from
//! the step and what it works from ([`StepInput`]: plan, base, problems), recorded right after the
//! message as a [`SessionPayload::StepBrief`] and given to the agent before the text.
//!
//! Turnout's own messages (task rounds, reviewers, merges) carry no input and get no brief: their
//! text says everything. Reconcile has no brief either.

use super::Scheduler;
use crate::{
    db,
    error::{ApiErr, ApiResult},
};
use std::collections::HashMap;
use turnout_protocol::{
    artifacts::normalize_path,
    events::ServerEvent,
    ids::{BlockId, ProjectId, SessionEventId},
    model::{SessionEvent, SessionEventType, SessionPayload, StepInput, StepKind},
    now_ms,
    rpc::UserMessage,
};

/// A step the user chose, checked and complete: what is recorded and told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Briefed {
    pub input: StepInput,
    pub brief: String,
}

/// What the agent is told for `step` before the user's words. `branch` is the chat's; the input is
/// complete (a review has its `base`). `own_words`: the user wrote something too.
pub(super) fn brief(
    step: StepKind,
    input: &StepInput,
    branch: &str,
    own_words: bool,
) -> Option<String> {
    let plan = input.plan.as_deref();
    let decisions = match plan {
        Some(p) => {
            format!("decide yourself and write each decision and why under *Decisions* in `{p}`")
        }
        None => "decide yourself and say at the end what you decided".to_owned(),
    };
    let text = match step {
        StepKind::Plan => {
            let mut t = "Plan this with me. Look at the code and ask me what you need to know, \
                         then wait for my answers. Don't change any code. Write the plan as a new \
                         file in plans/ of the project's artifacts folder: the goal, decisions, \
                         open questions, and the work as `- [ ]` points."
                .to_owned();
            if !own_words {
                t.push_str(" The goal is what this chat has been about so far.");
            }
            t
        }
        StepKind::Build if !input.problems.is_empty() => {
            let list: Vec<String> = input
                .problems
                .iter()
                .enumerate()
                .map(|(i, p)| format!("{}. {p}", i + 1))
                .collect();
            format!(
                "Fix what a review of this branch found. Its problems, word for word:\n\n{}\n\n\
                 Fix each of them and change nothing else. Don't stop to ask: {decisions}.",
                list.join("\n")
            )
        }
        StepKind::Build => match plan {
            Some(p) => format!(
                "Build this: carry out the plan `{p}` (attached) point by point, and tick each \
                 point in that file (`- [ ]` → `- [x]`) as soon as it is done. Don't stop to ask: \
                 {decisions}. Stop when every point is ticked."
            ),
            None => format!(
                "Build this: carry out what we agreed in this chat. Don't stop to ask: {decisions}."
            ),
        },
        StepKind::Review => {
            let base = input.base.as_deref().unwrap_or(branch);
            let changes = if base == branch {
                format!(
                    "Review the changes on branch `{branch}`: what is not committed yet \
                     (`git status`, `git diff`) and its latest commits."
                )
            } else {
                format!(
                    "Review the changes on branch `{branch}` against `{base}`: what \
                     `git diff {base}...HEAD` shows, and what is not committed yet (`git status`, \
                     `git diff`)."
                )
            };
            let against = match plan {
                Some(p) => format!("the plan `{p}` (attached)"),
                None => "what was asked in this chat".to_owned(),
            };
            format!(
                "{changes} Judge them against {against}: is it done, is it correct, is anything \
                 missing or broken? Change nothing. End with Turnout's `verdict` tool: ok, or the \
                 problems, each one specific enough to fix without asking."
            )
        }
        StepKind::Orchestrator => {
            let mut t = String::from(
                "Act as an orchestrator: plan, delegate, coordinate, and stay fast and responsive \
                 to the user. Delegate heavy work (codebase exploration, multi-file edits, \
                 builds/tests, reviews) with `spawn` instead of doing it yourself, and keep your \
                 own turns short so you return quickly for user queries. Only spawn when it pays \
                 off: answer simple questions directly and don't spawn trivial one-step tasks. \
                 Launch independent work in parallel in a single turn. Give parallel writers \
                 non-overlapping file scopes or `branch: \"new\"` (and manage branches with \
                 `open_branch`/`close_branch`) so they don't collide; use `agent: \"other\"` or a \
                 fresh subagent to review changes rather than letting a builder self-review. Make \
                 every `spawn` task self-contained (`context: \"brief\"` by default): state the \
                 goal, starting files, constraints, what not to touch, and a concise output format \
                 (put long outputs in artifacts and return the path). Don't block or poll: after \
                 spawning background work, briefly tell the user what you launched and end your \
                 turn so you stay available for follow-up questions; Turnout wakes you with \
                 subagent reports. Only call `wait` when a quick result is strictly needed \
                 immediately, and never poll in a loop. When the user pivots or adds constraints \
                 while subagents run, check `chats` (`filter: \"mine\"` or `\"running\"`) and use \
                 `message` to steer or `stop` to cancel obsolete workers; use `read` to inspect \
                 worker state and diffs before integrating, and `ask` if a product decision needs \
                 the user. Synthesize concise status updates or final answers as reports arrive; \
                 if a worker fails twice, stop retrying and escalate clearly to the user.",
            );
            if let Some(p) = plan {
                t.push_str(&format!(" Work from the plan `{p}` (attached)."));
            }
            if !own_words {
                t.push_str(" Coordinate the work this chat has been about so far.");
            }
            t
        }
        StepKind::Reconcile => return None,
    };
    Some(text)
}

/// The brief, then the user's words.
fn told(brief: Option<&String>, text: &str) -> String {
    match brief {
        Some(b) if text.is_empty() => b.clone(),
        Some(b) => format!("{b}\n\n{text}"),
        None => text.to_owned(),
    }
}

impl Scheduler {
    /// The step the user `chose` for a message on `branch` (which started from `parent`), its
    /// input checked and completed. A plan goes with the message (`attachments`). `None`: no step
    /// was chosen (a plain message, or one of Turnout's), or one without a brief.
    pub(super) async fn prepare_step(
        &self,
        project: ProjectId,
        branch: &str,
        parent: Option<&str>,
        chose: Option<(StepKind, StepInput)>,
        own_words: bool,
        attachments: &mut Vec<String>,
    ) -> ApiResult<Option<Briefed>> {
        let Some((step, input)) = chose else {
            return Ok(None);
        };
        if step == StepKind::Reconcile {
            return Ok(None);
        }
        let plan = match (step, input.plan) {
            (StepKind::Build | StepKind::Review | StepKind::Orchestrator, Some(p)) => {
                Some(normalize_path(&p).ok_or_else(|| {
                    ApiErr::BadRequest(format!("not a path in the artifacts: {p}"))
                })?)
            }
            _ => None,
        };
        if let Some(p) = &plan
            && !attachments.contains(p)
        {
            attachments.push(p.clone());
        }
        let base = match step {
            StepKind::Review => Some(match input.base.map(|b| b.trim().to_owned()) {
                Some(b) if !b.is_empty() => {
                    super::ops::validate_branch(&b)?;
                    b
                }
                _ => self.base_of(project, branch, parent).await?,
            }),
            _ => None,
        };
        let problems: Vec<String> = match step {
            StepKind::Build => input
                .problems
                .into_iter()
                .map(|p| p.trim().to_owned())
                .filter(|p| !p.is_empty())
                .collect(),
            _ => vec![],
        };
        let input = StepInput {
            plan,
            base,
            problems,
        };
        Ok(brief(step, &input, branch, own_words).map(|brief| Briefed { input, brief }))
    }

    /// Where `branch` started: its parent, else the project's default branch.
    async fn base_of(
        &self,
        project: ProjectId,
        branch: &str,
        parent: Option<&str>,
    ) -> ApiResult<String> {
        let db = &self.state.db;
        if let Some(p) = parent {
            return Ok(p.to_owned());
        }
        if let Some(p) = db::branches::get(db, project, branch)
            .await?
            .and_then(|r| r.parent_branch)
        {
            return Ok(p);
        }
        let p = db::projects::get(db, project)
            .await?
            .ok_or_else(|| ApiErr::NotFound(format!("project {project}")))?;
        Ok(p.default_branch)
    }

    /// Record a message of the user, and the brief of its step right after it, in its turn.
    pub(super) async fn record_prompt(
        &self,
        id: BlockId,
        text: String,
        attachments: Vec<String>,
        step: Option<StepKind>,
        briefed: Option<Briefed>,
    ) -> ApiResult<SessionEvent> {
        let named = text.clone();
        let said = SessionPayload::UserPrompt {
            text,
            attachments,
            step,
        };
        let ev = self.append_event(id, said).await?;
        self.name_after(id, &named).await;
        if let Some(Briefed { input, brief }) = briefed {
            let payload = SessionPayload::StepBrief { input, brief };
            let db = &self.state.db;
            if let Some(b) = db::events::append(
                db,
                SessionEventId::new(),
                id,
                &payload,
                now_ms(),
                Some(ev.id),
            )
            .await?
            {
                self.state
                    .emit_for_block(id, ServerEvent::SessionEventAppended { event: b })
                    .await;
            }
        }
        Ok(ev)
    }

    /// What an agent is given for these messages: each with the brief of its step before it.
    pub(super) async fn told(
        &self,
        id: BlockId,
        messages: Vec<SessionEvent>,
    ) -> ApiResult<Vec<UserMessage>> {
        let briefs: HashMap<SessionEventId, String> =
            db::events::list_of_type(&self.state.db, id, SessionEventType::StepBrief)
                .await?
                .into_iter()
                .filter_map(|e| match (e.turn, e.payload) {
                    (Some(t), SessionPayload::StepBrief { brief, .. }) => Some((t, brief)),
                    _ => None,
                })
                .collect();
        Ok(messages
            .into_iter()
            .filter_map(super::conversation::message)
            .map(|mut m| {
                if let Some(b) = briefs.get(&m.event_id) {
                    let text = told(Some(b), &m.text);
                    m.said = Some(std::mem::replace(&mut m.text, text));
                }
                m
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(plan: Option<&str>, base: Option<&str>, problems: &[&str]) -> StepInput {
        StepInput {
            plan: plan.map(Into::into),
            base: base.map(Into::into),
            problems: problems.iter().map(|p| p.to_string()).collect(),
        }
    }

    #[test]
    fn plan_asks_and_writes_a_plan() {
        let b = brief(StepKind::Plan, &input(None, None, &[]), "feat", true).unwrap();
        assert!(b.contains("wait for my answers") && b.contains("plans/"));
        assert!(!b.contains("goal is what"));
        // Without words of the user, the conversation is the goal.
        let b = brief(StepKind::Plan, &input(None, None, &[]), "feat", false).unwrap();
        assert!(b.ends_with("The goal is what this chat has been about so far."));
    }

    #[test]
    fn build_names_its_plan() {
        let b = brief(
            StepKind::Build,
            &input(Some("plans/login.md"), None, &[]),
            "f",
            false,
        )
        .unwrap();
        assert!(b.contains("carry out the plan `plans/login.md` (attached)"));
        assert!(b.contains("under *Decisions* in `plans/login.md`"));
        let b = brief(StepKind::Build, &input(None, None, &[]), "f", false).unwrap();
        assert!(b.contains("what we agreed in this chat") && !b.contains("plans/"));
    }

    #[test]
    fn fix_lists_the_problems_word_for_word() {
        let b = brief(
            StepKind::Build,
            &input(
                Some("plans/a.md"),
                None,
                &["no test for login", "typo in `auth.rs`"],
            ),
            "f",
            false,
        )
        .unwrap();
        assert!(b.starts_with("Fix what a review"));
        assert!(b.contains("1. no test for login\n2. typo in `auth.rs`"));
        assert!(b.contains("change nothing else"));
    }

    #[test]
    fn review_compares_with_its_base() {
        let b = brief(
            StepKind::Review,
            &input(Some("plans/a.md"), Some("main"), &[]),
            "feat",
            false,
        )
        .unwrap();
        assert!(b.contains("`git diff main...HEAD`"));
        assert!(b.contains("against the plan `plans/a.md`"));
        assert!(b.contains("`verdict`"));
        // On the branch it would compare with: what is uncommitted and the latest commits.
        let b = brief(
            StepKind::Review,
            &input(None, Some("main"), &[]),
            "main",
            false,
        )
        .unwrap();
        assert!(!b.contains("...HEAD") && b.contains("what was asked in this chat"));
        assert_eq!(
            brief(StepKind::Reconcile, &StepInput::default(), "m", true),
            None
        );
    }

    #[test]
    fn orchestrator_delegates_and_stays_responsive() {
        let b = brief(
            StepKind::Orchestrator,
            &input(None, None, &[]),
            "feat",
            true,
        )
        .unwrap();
        assert!(b.contains("`spawn`") && b.contains("`wait`") && b.contains("`chats`"));
        assert!(b.contains("`message`") && b.contains("`stop`") && b.contains("`read`"));
        assert!(!b.contains("Coordinate the work this chat has been about so far."));
        assert!(!b.contains("Work from the plan"));

        let b = brief(
            StepKind::Orchestrator,
            &input(Some("plans/arch.md"), None, &[]),
            "feat",
            false,
        )
        .unwrap();
        assert!(b.contains("Work from the plan `plans/arch.md` (attached)."));
        assert!(b.ends_with("Coordinate the work this chat has been about so far."));
    }

    #[test]
    fn the_agent_gets_the_brief_then_the_words() {
        let b = "Build this.".to_owned();
        assert_eq!(told(Some(&b), "also docs"), "Build this.\n\nalso docs");
        assert_eq!(told(Some(&b), ""), "Build this.");
        assert_eq!(told(None, "hi"), "hi");
    }
}
