//! Tasks: a Build step that doesn't stop at "I'm done" (`docs/Modes.md`, "Task, made useful").
//!
//! A task works on a branch of its own. After each turn of the agent Turnout's check decides
//! (`.turnout.toml` `check_cmd`, run by the node): red, and its output goes back as the next round;
//! green, and Turnout commits the round, then a reviewer judges it if asked for. The limit of
//! rounds, or the same problem twice, and it needs the user. Done: a short report next to the plan.
//!
//! *Try N×* ([`Trial`]) starts the same task on several new branches, maybe with other agents. When
//! all are over a reviewer compares them and recommends one; the user keeps one, the other
//! branches are deleted.

use crate::{
    api::{CreateBlockRequest, DeleteBranchesResponse},
    ids::{BlockId, ProjectId, SessionEventId, TrialId},
    model::{Block, CheckState, HarnessKind},
};
use serde::{Deserialize, Serialize};

/// Rounds when the user says nothing.
pub const DEFAULT_LIMIT: u32 = 3;
pub const MAX_LIMIT: u32 = 10;
/// Most attempts of one Try.
pub const MAX_TRIES: usize = 5;

/// What makes a new chat a task (`CreateBlockRequest::task`). Its first message is a Build step.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct TaskSpec {
    /// What it is for, in the user's words. The reviewer judges against it.
    pub goal: String,
    /// Also a reviewer must agree, not only the check.
    pub review: bool,
    /// Rounds before it needs the user (1 to [`MAX_LIMIT`]).
    pub limit: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    /// The agent works on the round.
    Working,
    /// Its turn is over; the node runs the check.
    Checking,
    /// The round is committed and a reviewer judges it.
    Reviewing,
    /// The limit, the same problem twice, a stop or a missing verdict: see `why` and `open`.
    NeedsYou,
    /// The check passed and the reviewer, if asked, agreed. The branch is ready to merge.
    Done,
}

impl TaskState {
    pub fn as_str(self) -> &'static str {
        match self {
            TaskState::Working => "working",
            TaskState::Checking => "checking",
            TaskState::Reviewing => "reviewing",
            TaskState::NeedsYou => "needs_you",
            TaskState::Done => "done",
        }
    }

    /// Nothing more happens by itself.
    pub fn is_over(self) -> bool {
        matches!(self, TaskState::NeedsYou | TaskState::Done)
    }
}

/// A task as it stands (`Block::task`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct Task {
    pub goal: String,
    pub review: bool,
    pub limit: u32,
    /// The current round, from 1.
    pub round: u32,
    pub state: TaskState,
    /// Whether the repo has a check: `None` until the node said so after the first turn.
    pub has_check: Option<bool>,
    /// Why it needs the user.
    pub why: Option<String>,
    /// What is still open when it needs the user: the reviewer's problems, or the failing check.
    pub open: Vec<String>,
    /// The report in the artifacts, once done.
    pub report: Option<String>,
    /// One attempt of a Try.
    pub trial: Option<TrialPart>,
    pub rounds: Vec<Round>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct TrialPart {
    pub id: TrialId,
    /// From 1.
    pub index: u32,
    pub of: u32,
}

/// One round of a task: a message to the agent, its turn, the check, the commit, the review.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct Round {
    pub round: u32,
    /// The message that started it: the user's for round 1 and after "Needs you", else Turnout's.
    pub message: SessionEventId,
    /// Written by Turnout, not by the user.
    pub automatic: bool,
    /// How Turnout's check went (`None`: not yet, or the repo has none).
    pub check: Option<CheckState>,
    /// The end of a failed check's output: the same twice means it is stuck.
    pub failure: Option<String>,
    /// The commit Turnout made of the round.
    pub commit: Option<String>,
    /// The reviewer's chat (hidden, `Block::reviewer`) and agent.
    pub reviewer_block: Option<BlockId>,
    pub reviewer: Option<HarnessKind>,
    /// `None`: no review (yet).
    pub verdict: Option<bool>,
    pub problems: Vec<String>,
}

/// `POST /blocks/{id}/task`: what the user does about a task that needs them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum TaskAction {
    /// One more round with what is still open (raises the limit by one).
    Continue,
    /// Accept it as it is: done, without the check or reviewer agreeing.
    Finish,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum TrialState {
    /// Its attempts work.
    Running,
    /// All are over; a reviewer compares them.
    Comparing,
    /// The reviewer is done (or there was nothing to compare); the user chooses.
    Compared,
    /// The user kept one; the others' branches are deleted.
    Kept,
}

impl TrialState {
    pub fn as_str(self) -> &'static str {
        match self {
            TrialState::Running => "running",
            TrialState::Comparing => "comparing",
            TrialState::Compared => "compared",
            TrialState::Kept => "kept",
        }
    }
}

/// *Try N×*: the same task on several new branches.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct Trial {
    pub id: TrialId,
    pub project_id: ProjectId,
    pub title: String,
    /// Where the attempts start.
    pub base: String,
    /// Its chats, in order.
    pub tries: Vec<BlockId>,
    pub state: TrialState,
    /// The comparing reviewer's chat (hidden).
    pub reviewer_block: Option<BlockId>,
    /// What the reviewer recommends, and why in its words.
    pub pick: Option<BlockId>,
    pub reason: Option<String>,
    pub kept: Option<BlockId>,
    #[specta(type = specta_typescript::Number)]
    pub created_at: i64,
}

/// `POST /projects/{id}/trials`: `chat` once per agent, each on a branch `<branch>-<n>`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct CreateTrialRequest {
    /// Must be a task (`task`), on a new branch.
    pub chat: CreateBlockRequest,
    /// One attempt each; the same agent may come more than once. 2 to [`MAX_TRIES`].
    pub agents: Vec<HarnessKind>,
}

/// `GET /trials/{id}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct TrialView {
    pub trial: Trial,
    /// The attempts' chats, in order.
    pub tries: Vec<Block>,
}

/// `POST /trials/{id}/keep`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct KeepTryRequest {
    pub block_id: BlockId,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct KeepTryResponse {
    pub trial: Trial,
    /// The other attempts' branches.
    pub deleted: DeleteBranchesResponse,
}

/// The branch of attempt `n` (from 1).
pub fn try_branch(branch: &str, n: usize) -> String {
    format!("{branch}-{n}")
}

/// The end of a failed check's output that says what failed: its last lines, without blanks and
/// numbers that change from run to run (times, durations).
pub fn failure_key(output: &str) -> String {
    let lines: Vec<String> = output
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| {
            l.chars()
                .map(|c| if c.is_ascii_digit() { '#' } else { c })
                .collect()
        })
        .collect();
    let from = lines.len().saturating_sub(8);
    lines[from..].join("\n")
}

/// A problem of a reviewer as it is compared with earlier ones.
pub fn problem_key(p: &str) -> String {
    p.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_end_matches('.')
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_failure_is_seen_through_timings() {
        let a = "running 3 tests\ntest a ... ok\n\nFAILED: login (0.21s)\nerror: 1 test failed";
        let b = "running 3 tests\ntest a ... ok\nFAILED: login (0.35s)\nerror: 1 test failed\n";
        assert_eq!(failure_key(a), failure_key(b));
        assert_ne!(
            failure_key(a),
            failure_key("FAILED: logout\nerror: 1 test failed")
        );
    }

    #[test]
    fn problems_are_compared_loosely() {
        assert_eq!(
            problem_key("No test for  the login."),
            problem_key("no test for the login")
        );
    }
}
