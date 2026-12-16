//! The task lists agents keep while they work (ACP `plan` / `plan_update` / `plan_removed`:
//! Claude's TodoWrite and Task tools, Codex's `update_plan`, opencode's todos). Recorded as
//! [`SessionPayload::Plan`](crate::model::SessionPayload::Plan), whole, only when it changed.

use serde::{Deserialize, Serialize};

/// A plan of a subagent that the main agent keeps for it: `plan:<parent tool call>`.
pub const SUBAGENT_PLAN_PREFIX: &str = "plan:";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    Pending,
    InProgress,
    Completed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct PlanEntry {
    pub content: String,
    pub status: PlanStatus,
}

/// How far the chat's own list is: for the sidebar and the timeline.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct PlanSummary {
    pub done: u32,
    pub total: u32,
    /// The entry that is being worked on, the first one if there are several.
    pub current: Option<String>,
}

impl PlanSummary {
    /// `None` for an empty list.
    pub fn of(entries: &[PlanEntry]) -> Option<Self> {
        if entries.is_empty() {
            return None;
        }
        Some(Self {
            done: entries
                .iter()
                .filter(|e| e.status == PlanStatus::Completed)
                .count() as u32,
            total: entries.len() as u32,
            current: entries
                .iter()
                .find(|e| e.status == PlanStatus::InProgress)
                .map(|e| e.content.clone()),
        })
    }
}

/// Whether this is the chat's own list (what [`PlanSummary`] is made of), not a subagent's.
pub fn is_main(session_id: Option<&str>, plan_id: &str) -> bool {
    session_id.is_none() && !plan_id.starts_with(SUBAGENT_PLAN_PREFIX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(content: &str, status: PlanStatus) -> PlanEntry {
        PlanEntry {
            content: content.into(),
            status,
        }
    }

    #[test]
    fn summary_counts_and_names_the_current_entry() {
        let list = [
            e("a", PlanStatus::Completed),
            e("b", PlanStatus::InProgress),
            e("c", PlanStatus::Pending),
        ];
        let s = PlanSummary::of(&list).unwrap();
        assert_eq!((s.done, s.total, s.current.as_deref()), (1, 3, Some("b")));
        assert_eq!(PlanSummary::of(&[]), None);
    }

    #[test]
    fn subagent_lists_are_not_the_chats() {
        assert!(is_main(None, "plan"));
        assert!(is_main(None, "codex-structured-plan"));
        assert!(!is_main(None, "plan:toolu_1"));
        assert!(!is_main(Some("s1"), "plan"));
    }
}
