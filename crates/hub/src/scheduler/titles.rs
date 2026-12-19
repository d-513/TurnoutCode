//! Chat titles. Best source first: the user's own name (never replaced by anything automatic), the
//! title the agent gives its session (ACP `session_info_update`), a short title a one-shot agent
//! writes from the chat's first message (the same machinery and the same Settings choice as commit
//! messages), and until then the cut-down message the browser made. `blocks.title_source` says
//! which one a title is; each automatic writer replaces only the sources below it, in one SQL
//! statement, so a rename that lands in between wins.
//!
//! Chats that Turnout or the agent that started them named (`TitleSource::Turnout`: subagents, task
//! rounds, reviewers, merges) are never retitled. A one-shot that fails or finds no node leaves the
//! placeholder, and is not tried again.

use super::{Scheduler, ops::truncate};
use crate::{db, edit, error::ApiResult, settings};
use std::time::Duration;
use turnout_protocol::{
    ids::BlockId,
    model::{SessionPayload, TitleSource},
    rpc::{DaemonResponse, HubRequest, Json},
};

/// The node gives up on its agent after 20 s.
const ASK_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a chat that isn't on a node yet is waited for.
const PLACE_WAIT: Duration = Duration::from_secs(60);
/// Longest title.
pub const TITLE_MAX: usize = 80;

/// One line without the clutter an agent or a model puts around a title; `None` if nothing is left.
pub fn clean(raw: &str) -> Option<String> {
    let line = raw.lines().map(str::trim).find(|l| !l.is_empty())?;
    let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
    let quotes: &[char] = &['"', '\'', '`', '\u{201c}', '\u{201d}', '*'];
    let line = line.trim_matches(quotes).trim();
    let line = line.trim_end_matches(['.', '。']).trim();
    (!line.is_empty()).then(|| truncate(line, TITLE_MAX))
}

impl Scheduler {
    /// The first message of a chat whose title is still the cut-down message: ask for a better one
    /// in the background.
    pub(super) async fn name_after(&self, id: BlockId, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        let db = &self.state.db;
        let Ok(Some(TitleSource::Prompt)) = db::blocks::title_source(db, id).await else {
            return;
        };
        let said = db::events::list_of_type(
            db,
            id,
            turnout_protocol::model::SessionEventType::UserPrompt,
        )
        .await
        .unwrap_or_default();
        let first = said
            .iter()
            .filter(|e| matches!(&e.payload, SessionPayload::UserPrompt { text, .. } if !text.trim().is_empty()))
            .count()
            == 1;
        if !first {
            return;
        }
        let (me, text) = (self.clone(), text.to_owned());
        tokio::spawn(async move {
            // The chat is placed when its first turn starts.
            let start = std::time::Instant::now();
            loop {
                match me.name_now(id, &text).await {
                    Ok(Some(_)) | Err(_) => return,
                    Ok(None) if start.elapsed() > PLACE_WAIT => return,
                    Ok(None) => tokio::time::sleep(Duration::from_secs(1)).await,
                }
            }
        });
    }

    /// One try: `Ok(Some(title))` when the chat got a title or the user named it meanwhile (done),
    /// `Ok(None)` when no node holds the chat's branch yet (try later). A node that can't write one
    /// is also done: the placeholder stays.
    pub async fn name_now(&self, id: BlockId, text: &str) -> ApiResult<Option<String>> {
        let b = self.block(id).await?;
        if db::blocks::title_source(&self.state.db, id).await? != Some(TitleSource::Prompt) {
            return Ok(Some(b.title));
        }
        let Some(n) = edit::holder(&self.state, b.project_id, &b.branch).await? else {
            return Ok(None);
        };
        if !edit::is_up(&n) {
            return Ok(None);
        }
        let chosen = settings::helper_agent(&self.state).await;
        let Some(harness) = self
            .writer(
                b.project_id,
                &b.branch,
                &n,
                chosen.harness.or(Some(b.harness)),
            )
            .await?
        else {
            return Ok(Some(b.title));
        };
        let req = HubRequest::SuggestChatTitle {
            project_id: b.project_id,
            branch: b.branch.clone(),
            harness,
            // A model belongs to the agent it was chosen for.
            model: chosen.model.filter(|_| Some(harness) == chosen.harness),
            effort: chosen.effort,
            prompt: text.to_owned(),
            setup: Json(self.agent_setup(&n, b.project_id, harness).await?),
        };
        match tokio::time::timeout(ASK_TIMEOUT, self.dispatch.request(n.id, req)).await {
            Ok(Ok(DaemonResponse::ChatTitle(Some(t)))) => {
                if let Some(t) = clean(&t) {
                    self.set_title(id, &t, TitleSource::Helper, &[TitleSource::Prompt])
                        .await?;
                }
            }
            Ok(Ok(DaemonResponse::ChatTitle(None))) => {
                tracing::debug!(node = %n.name, "the agent gave no chat title")
            }
            Ok(Ok(_)) => tracing::warn!(node = %n.name, "unexpected answer to a chat title"),
            Ok(Err(e)) => tracing::warn!(node = %n.name, error = %e.message, "no chat title"),
            Err(_) => tracing::warn!(node = %n.name, "no chat title in time"),
        }
        Ok(Some(self.block(id).await?.title))
    }

    /// `DaemonEvent::ChatTitle`: the agent named its session. Replaces the cut-down message and a
    /// helper's title, never the user's or Turnout's.
    pub(super) async fn agent_titled(&self, id: BlockId, title: &str) -> ApiResult<()> {
        let Some(t) = clean(title) else {
            return Ok(());
        };
        self.set_title(
            id,
            &t,
            TitleSource::Agent,
            &[TitleSource::Prompt, TitleSource::Helper, TitleSource::Agent],
        )
        .await
    }

    async fn set_title(
        &self,
        id: BlockId,
        title: &str,
        source: TitleSource,
        replaces: &[TitleSource],
    ) -> ApiResult<()> {
        if db::blocks::set_title_if(&self.state.db, id, title, source, replaces).await? {
            self.emit_block(id).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::clean;

    #[test]
    fn tidies_what_a_model_wraps_around_a_title() {
        assert_eq!(
            clean("\"Fix the login form.\"\n").as_deref(),
            Some("Fix the login form")
        );
        assert_eq!(
            clean("  **Add dark mode**  ").as_deref(),
            Some("Add dark mode")
        );
        assert_eq!(clean("\n\n  \n"), None);
        assert_eq!(clean("a  b\nsecond line").as_deref(), Some("a b"));
        let long = "word ".repeat(40);
        assert!(clean(&long).unwrap().chars().count() <= super::TITLE_MAX + 1);
    }
}
