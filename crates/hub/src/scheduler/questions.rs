//! Questions of agents to the user (`SessionPayload::{Question, Answer}`; on nodes
//! `runner/questions.rs`).
//!
//! * A question makes a working chat `needs_approval` ("Needs you") until it is answered.
//! * The answer is recorded, then given to the node that waits for it
//!   (`HubRequest::AnswerQuestion`). A node that can't be reached asks for it when it is back
//!   (`DaemonRequest::Answers`).
//! * When nobody waits any more, a question of Turnout's `ask` is answered with the next message.
//!   The agent's own ones (ACP) are closed with a note, also when its turn ends or it is stopped.
//! * A message written while a question is open declines it: the agent gets the message instead.

use super::Scheduler;
use crate::{
    db,
    error::{ApiErr, ApiResult},
};
use std::collections::HashSet;
use turnout_protocol::{
    api::AnswerQuestion,
    ids::{BlockId, NodeId},
    model::{Block, BlockStatus, SessionEventType, SessionPayload},
    now_ms,
    questions::{self, Answer, AnswerAction, AnswerValue, FieldInput, QuestionField},
    rpc::{HubRequest, HubResponse, Json, rpc_error_codes as codes},
};

/// What the user sees when an agent's question can't be answered any more.
pub(super) const GONE: &str = "The agent stopped waiting for an answer.";

/// A question nobody has answered yet.
#[derive(Clone, Debug)]
pub(super) struct Open {
    pub request_id: String,
    pub message: String,
    pub fields: Vec<QuestionField>,
    pub answer_later: bool,
}

/// Keep what belongs to the question, refuse what can't be right.
fn checked(q: &Open, mut answer: Answer) -> ApiResult<Answer> {
    if answer.action == AnswerAction::Cancel {
        return Err(ApiErr::BadRequest("decline instead".into()));
    }
    if answer.action != AnswerAction::Accept {
        answer.values.clear();
        return Ok(answer);
    }
    let known: HashSet<&str> = q
        .fields
        .iter()
        .flat_map(|f| match &f.input {
            FieldInput::Choice { other: Some(o), .. } => vec![f.id.as_str(), o.as_str()],
            _ => vec![f.id.as_str()],
        })
        .collect();
    answer.values.retain(|k, v| {
        known.contains(k.as_str())
            && !matches!(v, AnswerValue::Text(t) if t.trim().is_empty())
            && !matches!(v, AnswerValue::Many(m) if m.is_empty())
    });
    for f in q.fields.iter().filter(|f| f.required) {
        let other = match &f.input {
            FieldInput::Choice { other, .. } => other.as_deref(),
            _ => None,
        };
        if !answer.values.contains_key(&f.id)
            && other.is_none_or(|o| !answer.values.contains_key(o))
        {
            let name = f
                .title
                .as_deref()
                .or(f.description.as_deref())
                .unwrap_or(&f.id);
            return Err(ApiErr::BadRequest(format!("{name} needs an answer")));
        }
    }
    Ok(answer)
}

/// The message that carries a late answer.
fn as_message(q: &Open, answer: &Answer) -> String {
    format!(
        "My answer to your question \"{}\":\n\n{}",
        q.message.trim(),
        questions::describe(&q.fields, answer)
    )
}

impl Scheduler {
    pub(super) async fn open_questions(&self, id: BlockId) -> ApiResult<Vec<Open>> {
        let db = &self.state.db;
        let done: HashSet<String> = db::events::list_of_type(db, id, SessionEventType::Answer)
            .await?
            .into_iter()
            .filter_map(|e| match e.payload {
                SessionPayload::Answer { request_id, .. } => Some(request_id),
                _ => None,
            })
            .collect();
        Ok(db::events::list_of_type(db, id, SessionEventType::Question)
            .await?
            .into_iter()
            .filter_map(|e| match e.payload {
                SessionPayload::Question {
                    request_id,
                    message,
                    fields,
                    answer_later,
                    ..
                } if !done.contains(&request_id) => Some(Open {
                    request_id,
                    message,
                    fields,
                    answer_later,
                }),
                _ => None,
            })
            .collect())
    }

    pub(super) async fn answered(&self, id: BlockId, request_id: &str) -> ApiResult<bool> {
        let all = db::events::list_of_type(&self.state.db, id, SessionEventType::Answer).await?;
        Ok(all.iter().any(
            |e| matches!(&e.payload, SessionPayload::Answer { request_id: r, .. } if r == request_id),
        ))
    }

    /// A chat that waits after its turn is only for answers, not for review.
    pub(super) async fn gated(&self, b: &Block) -> ApiResult<bool> {
        Ok(db::blocks::children_of(&self.state.db, b.id)
            .await?
            .iter()
            .any(|d| d.require_approval))
    }

    /// `BlockAction::Answer`.
    pub async fn answer(&self, id: BlockId, a: AnswerQuestion) -> ApiResult<Block> {
        let db = &self.state.db;
        let q = self
            .open_questions(id)
            .await?
            .into_iter()
            .find(|q| q.request_id == a.request_id)
            .ok_or_else(|| ApiErr::Conflict("this question is not open any more".into()))?;
        let answer = checked(&q, a.answer)?;
        // `None`: the node can't be reached now, and asks for it when it is back.
        let waits = match db::leases::get_hold(db, id).await? {
            Some(h) => {
                let req = HubRequest::AnswerQuestion {
                    block_id: id,
                    request_id: q.request_id.clone(),
                    answer: Json(answer.clone()),
                };
                match self.dispatch.request(h.node_id, req).await {
                    Ok(_) => Some(true),
                    Err(e) if e.code == codes::NOT_FOUND => Some(false),
                    Err(e) => {
                        tracing::info!(%id, error = %e.message, "the answer waits for the node");
                        None
                    }
                }
            }
            None => Some(false),
        };
        let request_id = q.request_id.clone();
        match waits {
            Some(true) | None => {
                let note = None;
                self.append_event(
                    id,
                    SessionPayload::Answer {
                        request_id,
                        answer,
                        note,
                    },
                )
                .await?;
                self.back_to_work(id).await?;
            }
            Some(false) if q.answer_later => {
                let accepted = answer.action == AnswerAction::Accept;
                let note = accepted.then(|| "Sent to the agent as your next message.".to_owned());
                let text = as_message(&q, &answer);
                self.append_event(
                    id,
                    SessionPayload::Answer {
                        request_id,
                        answer,
                        note,
                    },
                )
                .await?;
                if accepted {
                    self.prompt(id, text, vec![], None).await?;
                } else {
                    self.back_to_work(id).await?;
                }
            }
            Some(false) => {
                let answer = Answer::closed(AnswerAction::Cancel);
                let note = Some(GONE.to_owned());
                self.append_event(
                    id,
                    SessionPayload::Answer {
                        request_id,
                        answer,
                        note,
                    },
                )
                .await?;
                self.back_to_work(id).await?;
            }
        }
        self.block(id).await
    }

    /// Nothing is open any more: a chat that waited only for that goes on, or is done.
    pub(super) async fn back_to_work(&self, id: BlockId) -> ApiResult<()> {
        let db = &self.state.db;
        let _g = self.lock.lock().await;
        let b = self.block(id).await?;
        if b.status != BlockStatus::NeedsApproval || !self.open_questions(id).await?.is_empty() {
            return Ok(());
        }
        let next = if db::leases::get_hold(db, id).await?.is_some() {
            BlockStatus::Running
        } else if self.gated(&b).await? {
            return Ok(());
        } else {
            BlockStatus::Completed
        };
        db::blocks::set_status(db, id, next, now_ms()).await?;
        self.emit_block(id).await;
        Ok(())
    }

    /// Close the questions that nobody can answer any more: the agent's own ones, and with
    /// `later_too` also those of `ask`.
    pub(super) async fn close_questions(
        &self,
        id: BlockId,
        later_too: bool,
        note: &str,
    ) -> ApiResult<()> {
        for q in self.open_questions(id).await? {
            if q.answer_later && !later_too {
                continue;
            }
            let answer = SessionPayload::Answer {
                request_id: q.request_id,
                answer: Answer::closed(AnswerAction::Cancel),
                note: Some(note.to_owned()),
            };
            self.append_event(id, answer).await?;
        }
        // Credentials the agent asked for are closed the same way, but stay answerable.
        self.stop_waiting_for_credentials(id).await
    }

    /// The user wrote a message instead of answering.
    pub(super) async fn decline_questions(&self, id: BlockId) -> ApiResult<()> {
        let open = self.open_questions(id).await?;
        if open.is_empty() {
            return Ok(());
        }
        let hold = db::leases::get_hold(&self.state.db, id).await?;
        for q in open {
            let answer = Answer::closed(AnswerAction::Decline);
            if let Some(h) = &hold {
                let req = HubRequest::AnswerQuestion {
                    block_id: id,
                    request_id: q.request_id.clone(),
                    answer: Json(answer.clone()),
                };
                // Nobody waits, or it is told when it is back: either way it is declined.
                let _ = self.dispatch.request(h.node_id, req).await;
            }
            let note = Some("You wrote a message instead.".to_owned());
            let request_id = q.request_id;
            self.append_event(
                id,
                SessionPayload::Answer {
                    request_id,
                    answer,
                    note,
                },
            )
            .await?;
        }
        if hold.is_some() {
            self.back_to_work(id).await?;
        }
        Ok(())
    }

    /// `DaemonRequest::Answers`.
    pub(super) async fn answers_for(
        &self,
        node: NodeId,
        id: BlockId,
        request_ids: &[String],
    ) -> ApiResult<HubResponse> {
        let db = &self.state.db;
        let hold = db::leases::get_hold(db, id).await?;
        if hold.is_none_or(|h| h.node_id != node) {
            return Err(ApiErr::NotFound(format!(
                "chat {id} doesn't work on this node"
            )));
        }
        let all = db::events::list_of_type(db, id, SessionEventType::Answer).await?;
        let answers = all
            .into_iter()
            .filter_map(|e| match e.payload {
                SessionPayload::Answer {
                    request_id, answer, ..
                } if request_ids.contains(&request_id) => Some((request_id, answer)),
                _ => None,
            })
            .collect();
        Ok(HubResponse::Answers(Json(answers)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use turnout_protocol::questions::ChoiceOption;

    #[test]
    fn answers_are_checked() {
        let q = Open {
            request_id: "r".into(),
            message: "Which?".into(),
            answer_later: false,
            fields: vec![QuestionField {
                id: "db".into(),
                title: Some("Database".into()),
                description: None,
                required: true,
                input: FieldInput::Choice {
                    options: vec![ChoiceOption {
                        value: "pg".into(),
                        label: "Postgres".into(),
                        description: None,
                    }],
                    multiple: false,
                    default: vec![],
                    other: Some("db_other".into()),
                },
            }],
        };
        let mut a = Answer::closed(AnswerAction::Accept);
        a.values
            .insert("db_other".into(), AnswerValue::Text("MySQL".into()));
        a.values.insert("stray".into(), AnswerValue::Bool(true));
        let a = checked(&q, a).unwrap();
        assert_eq!(
            a.values.len(),
            1,
            "the user's own words count, strays don't"
        );
        let mut empty = Answer::closed(AnswerAction::Accept);
        empty
            .values
            .insert("db".into(), AnswerValue::Text(" ".into()));
        assert!(matches!(checked(&q, empty), Err(ApiErr::BadRequest(m)) if m.contains("Database")));
        assert!(checked(&q, Answer::closed(AnswerAction::Decline)).is_ok());
        assert!(checked(&q, Answer::closed(AnswerAction::Cancel)).is_err());
        assert!(as_message(&q, &a).contains("Database: MySQL"));
    }
}
