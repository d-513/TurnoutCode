//! Working on a branch together with others (`docs/Git.md`, "Working with others" and "Small
//! repairs"): commits that arrived on origin, branches stacked on one that was squashed, tags.

use crate::model::HarnessKind;
use serde::{Deserialize, Serialize};

/// How new commits from origin get into a branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum BringIn {
    /// The branch's own commits go on top of origin's.
    Rebase,
    /// A merge commit joins both.
    Merge,
}

impl BringIn {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rebase => "rebase",
            Self::Merge => "merge",
        }
    }
}

/// Commits on `origin/<branch>` that the branch doesn't have yet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct Incoming {
    pub commits: u32,
    /// Who made them, most commits first.
    pub authors: Vec<String>,
    /// What bringing them in does. `None`: the branch has nothing of its own, it just moves on.
    pub way: Option<BringIn>,
    /// The branch's own commits can go on top: they were never published and contain no merge.
    pub can_rebase: bool,
}

/// The branch was started from `parent`, whose commits went into `onto` as other commits
/// (squashed or rebased). Its own commits can be moved onto `onto`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct Restack {
    pub parent: String,
    pub onto: String,
    /// The branch's own commits, the ones that move.
    pub commits: u32,
}

/// `POST /projects/{project_id}/branches/restack`: `git rebase --onto <onto> <old parent> <branch>`.
/// Conflicts go to an agent, in a chat on the branch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct RestackRequest {
    pub branch: String,
    #[serde(default)]
    pub harness: Option<HarnessKind>,
}

/// A tag made in a folder, with the branch it is on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct GraphTag {
    pub name: String,
    pub commit: String,
    /// The first lane whose branch has the commit.
    pub branch: Option<String>,
    /// When the commit was made (Unix ms).
    #[specta(type = specta_typescript::Number)]
    pub at: i64,
}
