//! Questions of an agent to the user: ACP form and URL elicitations (`elicitation/create`, which
//! claude-agent-acp uses for Claude's `AskUserQuestion` and for MCP servers' own questions) and
//! Turnout's `ask` tool for agents without them. Both become a `SessionPayload::Question`; the
//! user's `Answer` comes back as `HubRequest::AnswerQuestion`, or is asked for after a reconnect
//! (`DaemonRequest::Answers`).

use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;
use turnout_protocol::{
    model::HarnessKind,
    questions::{Answer, AnswerAction, AnswerValue, ChoiceOption, FieldInput, QuestionField},
};

/// How long `ask` waits before it tells the agent to end its turn. Agents give up on a tool
/// call after a while of their own.
pub const ASK_WAIT: std::time::Duration = std::time::Duration::from_secs(10 * 60);

pub const ASK_GAVE_UP: &str = "No answer yet. End your turn now: when the user answers, the answer \
comes to you as their next message.";

/// Whether the agent asks over ACP itself, so it doesn't get `ask` too.
pub fn asks_by_itself(harness: HarnessKind) -> bool {
    matches!(
        harness,
        // claude-agent-acp: AskUserQuestion. opencode (local models): its question tool.
        HarnessKind::ClaudeCode
            | HarnessKind::Ollama
            | HarnessKind::LlamaCpp
            | HarnessKind::LmStudio
    )
}

/// A question as the user sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct Asked {
    pub message: String,
    pub fields: Vec<QuestionField>,
    pub url: Option<String>,
}

/// The params of an `elicitation/create`. Fields keep the agent's order.
pub fn from_elicitation(p: &Value) -> Result<Asked, String> {
    let message = p["message"].as_str().unwrap_or_default().trim().to_owned();
    match p["mode"].as_str().unwrap_or("form") {
        "url" => {
            let url = p["url"].as_str().filter(|u| !u.is_empty());
            let url = url.ok_or("a URL elicitation without a URL")?;
            if !(url.starts_with("https://") || url.starts_with("http://")) {
                return Err(format!("not a web address: {url}"));
            }
            Ok(Asked {
                message,
                fields: vec![],
                url: Some(url.to_owned()),
            })
        }
        "form" => {
            let schema = &p["requestedSchema"];
            let required: Vec<&str> = schema["required"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let props = schema["properties"].as_object();
            let mut fields = Vec::new();
            for (id, prop) in props.into_iter().flatten() {
                let f = field(id, prop, required.contains(&id.as_str()))
                    .ok_or_else(|| format!("can't show the field {id:?}"))?;
                fields.push(f);
            }
            pair_others(&mut fields);
            Ok(Asked {
                message,
                fields,
                url: None,
            })
        }
        m => Err(format!("unknown elicitation mode {m:?}")),
    }
}

fn text(v: &Value) -> Option<String> {
    v.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn options(v: &Value) -> Option<Vec<ChoiceOption>> {
    let all = v.as_array()?;
    Some(
        all.iter()
            .filter_map(|o| match o {
                Value::String(s) => Some(ChoiceOption {
                    value: s.clone(),
                    label: s.clone(),
                    description: None,
                }),
                o => {
                    let value = o["const"].as_str()?.to_owned();
                    Some(ChoiceOption {
                        label: text(&o["title"]).unwrap_or_else(|| value.clone()),
                        value,
                        description: text(&o["description"]),
                    })
                }
            })
            .collect(),
    )
}

fn field(id: &str, p: &Value, required: bool) -> Option<QuestionField> {
    let input = match p["type"].as_str()? {
        "string" => match options(&p["oneOf"]).or_else(|| options(&p["enum"])) {
            Some(options) => FieldInput::Choice {
                default: text(&p["default"]).into_iter().collect(),
                options,
                multiple: false,
                other: None,
            },
            None => FieldInput::Text {
                format: text(&p["format"]),
                default: text(&p["default"]),
            },
        },
        "array" => FieldInput::Choice {
            options: options(&p["items"]["anyOf"]).or_else(|| options(&p["items"]["enum"]))?,
            multiple: true,
            default: p["default"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(text)
                .collect(),
            other: None,
        },
        t @ ("number" | "integer") => FieldInput::Number {
            integer: t == "integer",
            minimum: p["minimum"].as_f64(),
            maximum: p["maximum"].as_f64(),
            default: p["default"].as_f64(),
        },
        "boolean" => FieldInput::Boolean {
            default: p["default"].as_bool(),
        },
        _ => return None,
    };
    Some(QuestionField {
        id: id.to_owned(),
        title: text(&p["title"]),
        description: text(&p["description"]),
        required,
        input,
    })
}

/// claude-agent-acp follows each of its choices with a text field `<id>_custom` for the user's own
/// words: that is the choice's "Other".
fn pair_others(fields: &mut Vec<QuestionField>) {
    let mut i = 0;
    while i + 1 < fields.len() {
        let companion = format!("{}_custom", fields[i].id);
        if fields[i + 1].id == companion
            && matches!(fields[i + 1].input, FieldInput::Text { .. })
            && let FieldInput::Choice { other, .. } = &mut fields[i].input
        {
            *other = Some(companion);
            fields.remove(i + 1);
        }
        i += 1;
    }
}

/// The `elicitation/create` result for an answer.
pub fn response(fields: &[QuestionField], answer: &Answer) -> Value {
    match answer.action {
        AnswerAction::Accept => {}
        AnswerAction::Decline => return json!({"action": "decline"}),
        AnswerAction::Cancel => return json!({"action": "cancel"}),
    }
    let mut content = serde_json::Map::new();
    for f in fields {
        let ids = match &f.input {
            FieldInput::Choice { other: Some(o), .. } => vec![&f.id, o],
            _ => vec![&f.id],
        };
        for id in ids {
            let Some(v) = answer.values.get(id) else {
                continue;
            };
            let v = match (v, &f.input) {
                (AnswerValue::Number(n), FieldInput::Number { integer: true, .. }) => {
                    json!(n.round() as i64)
                }
                (v, _) => serde_json::to_value(v).unwrap_or_default(),
            };
            content.insert(id.clone(), v);
        }
    }
    json!({"action": "accept", "content": content})
}

/// The arguments of Turnout's `ask` tool.
pub fn from_ask(args: &Value) -> Result<Asked, String> {
    let qs = args["questions"].as_array().filter(|q| !q.is_empty());
    let qs = qs.ok_or("`questions` is missing")?;
    let single = qs.len() == 1;
    let mut fields = Vec::new();
    for (i, q) in qs.iter().enumerate() {
        let question = text(&q["question"]).ok_or(format!("question {} has no text", i + 1))?;
        let id = format!("q{}", i + 1);
        let options = q["options"].as_array().map(|all| {
            all.iter()
                .filter_map(|o| {
                    let label = text(&o["label"]).or_else(|| text(o))?;
                    Some(ChoiceOption {
                        value: label.clone(),
                        label,
                        description: text(&o["description"]),
                    })
                })
                .collect::<Vec<_>>()
        });
        let input = match options.filter(|o| !o.is_empty()) {
            Some(options) => FieldInput::Choice {
                options,
                multiple: q["multiple"] == true,
                default: vec![],
                other: Some(format!("{id}_other")),
            },
            None => FieldInput::Text {
                format: None,
                default: None,
            },
        };
        fields.push(QuestionField {
            id,
            title: text(&q["header"]),
            description: (!single).then(|| question.clone()),
            required: false,
            input,
        });
    }
    let message = match single {
        true => text(&qs[0]["question"]).unwrap_or_default(),
        false => format!("{} questions", qs.len()),
    };
    Ok(Asked {
        message,
        fields,
        url: None,
    })
}

/// What `ask` returns to the agent.
pub fn ask_result(asked: &Asked, answer: &Answer) -> String {
    match answer.action {
        AnswerAction::Accept if asked.fields.len() == 1 => {
            let said = turnout_protocol::questions::describe(&asked.fields, answer);
            // One question: the line doesn't need to say which.
            match said.split_once(": ") {
                Some((_, a)) if !said.contains('\n') => a.to_owned(),
                _ => said,
            }
        }
        AnswerAction::Accept => turnout_protocol::questions::describe(&asked.fields, answer),
        AnswerAction::Decline => {
            "The user didn't answer. Decide yourself, and say what you decided.".into()
        }
        AnswerAction::Cancel => "The question was withdrawn.".into(),
    }
}

/// Questions of one chat that wait for the user.
#[derive(Clone, Default)]
pub struct Waiting {
    pending: Arc<Mutex<HashMap<String, oneshot::Sender<Answer>>>>,
}

impl Waiting {
    pub fn register(&self, request_id: String) -> oneshot::Receiver<Answer> {
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(request_id, tx);
        rx
    }

    /// `false`: nobody waits for it.
    pub fn answer(&self, request_id: &str, answer: Answer) -> bool {
        match self.pending.lock().unwrap().remove(request_id) {
            Some(tx) => tx.send(answer).is_ok(),
            None => false,
        }
    }

    pub fn forget(&self, request_id: &str) {
        self.pending.lock().unwrap().remove(request_id);
    }

    pub fn ids(&self) -> Vec<String> {
        self.pending.lock().unwrap().keys().cloned().collect()
    }

    /// Nobody will answer: everyone still waiting gets `None`.
    pub fn clear(&self) {
        self.pending.lock().unwrap().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What claude-agent-acp 0.117 sends for AskUserQuestion with two questions.
    fn claude() -> Value {
        json!({
            "mode": "form",
            "sessionId": "s",
            "toolCallId": "toolu_1",
            "message": "Please answer the following questions.",
            "requestedSchema": {"type": "object", "properties": {
                "question_0": {"type": "string", "title": "Database", "description": "Which database?",
                    "oneOf": [{"const": "Postgres", "title": "Postgres", "description": "Relational"},
                              {"const": "SQLite", "title": "SQLite"}]},
                "question_0_custom": {"type": "string", "title": "Other", "description": "Type your own answer"},
                "question_1": {"type": "array", "title": "Extras", "description": "Which extras?",
                    "items": {"anyOf": [{"const": "Auth", "title": "Auth"}, {"const": "Search", "title": "Search"}]}},
                "question_1_custom": {"type": "string", "title": "Other"}
            }}
        })
    }

    #[test]
    fn claude_questions_become_fields() {
        let a = from_elicitation(&claude()).unwrap();
        assert_eq!(a.message, "Please answer the following questions.");
        let ids: Vec<&str> = a.fields.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(ids, ["question_0", "question_1"], "in order, others paired");
        let FieldInput::Choice {
            options,
            multiple,
            other,
            ..
        } = &a.fields[0].input
        else {
            panic!("{:?}", a.fields[0]);
        };
        assert!(!multiple);
        assert_eq!(other.as_deref(), Some("question_0_custom"));
        assert_eq!(options[0].description.as_deref(), Some("Relational"));
        assert!(
            matches!(&a.fields[1].input, FieldInput::Choice { multiple: true, options, .. } if options.len() == 2)
        );
        assert_eq!(a.fields[1].description.as_deref(), Some("Which extras?"));

        let mut answer = Answer::closed(AnswerAction::Accept);
        answer
            .values
            .insert("question_0".into(), AnswerValue::Text("SQLite".into()));
        answer.values.insert(
            "question_0_custom".into(),
            AnswerValue::Text("in WAL mode".into()),
        );
        answer
            .values
            .insert("question_1".into(), AnswerValue::Many(vec!["Auth".into()]));
        answer
            .values
            .insert("nonsense".into(), AnswerValue::Bool(true));
        assert_eq!(
            response(&a.fields, &answer),
            json!({"action": "accept", "content": {
                "question_0": "SQLite", "question_0_custom": "in WAL mode", "question_1": ["Auth"]
            }})
        );
        assert_eq!(
            response(&a.fields, &Answer::closed(AnswerAction::Decline)),
            json!({"action": "decline"})
        );
    }

    #[test]
    fn other_fields_and_modes() {
        let p = json!({"mode": "form", "message": "Settings", "requestedSchema": {
            "properties": {
                "port": {"type": "integer", "minimum": 1, "maximum": 65535, "default": 8080},
                "ratio": {"type": "number"},
                "ok": {"type": "boolean", "default": true},
                "mail": {"type": "string", "format": "email"},
                "size": {"type": "string", "enum": ["s", "m"]}
            },
            "required": ["port"]
        }});
        let a = from_elicitation(&p).unwrap();
        assert_eq!(a.fields.len(), 5);
        assert!(a.fields[0].required && !a.fields[1].required);
        assert!(
            matches!(a.fields[0].input, FieldInput::Number { integer: true, default: Some(d), .. } if d == 8080.0)
        );
        assert!(
            matches!(&a.fields[3].input, FieldInput::Text { format: Some(f), .. } if f == "email")
        );
        assert!(
            matches!(&a.fields[4].input, FieldInput::Choice { options, .. } if options[1].label == "m")
        );
        let mut answer = Answer::closed(AnswerAction::Accept);
        answer
            .values
            .insert("port".into(), AnswerValue::Number(3000.0));
        answer
            .values
            .insert("ratio".into(), AnswerValue::Number(0.5));
        assert_eq!(
            response(&a.fields, &answer)["content"],
            json!({"port": 3000, "ratio": 0.5})
        );

        let url = from_elicitation(&json!({"mode": "url", "message": "Log in", "url": "https://x.example/auth", "elicitationId": "e"})).unwrap();
        assert_eq!(url.url.as_deref(), Some("https://x.example/auth"));
        assert!(from_elicitation(&json!({"mode": "url", "url": "javascript:alert(1)"})).is_err());
        assert!(from_elicitation(&json!({"mode": "telepathy"})).is_err());
        let odd =
            json!({"mode": "form", "requestedSchema": {"properties": {"x": {"type": "object"}}}});
        assert!(from_elicitation(&odd).is_err());
    }

    #[test]
    fn ask_tool() {
        let one = from_ask(&json!({"questions": [{"question": "Which port?"}]})).unwrap();
        assert_eq!(one.message, "Which port?");
        assert!(matches!(one.fields[0].input, FieldInput::Text { .. }));
        let mut answer = Answer::closed(AnswerAction::Accept);
        answer
            .values
            .insert("q1".into(), AnswerValue::Text("8080".into()));
        assert_eq!(ask_result(&one, &answer), "8080");

        let two = from_ask(&json!({"questions": [
            {"question": "Which database?", "header": "Database", "options": [{"label": "Postgres"}, {"label": "SQLite", "description": "a file"}]},
            {"question": "Which extras?", "options": ["Auth", "Search"], "multiple": true}
        ]}))
        .unwrap();
        assert_eq!(two.message, "2 questions");
        let mut answer = Answer::closed(AnswerAction::Accept);
        answer
            .values
            .insert("q1_other".into(), AnswerValue::Text("MySQL".into()));
        answer.values.insert(
            "q2".into(),
            AnswerValue::Many(vec!["Auth".into(), "Search".into()]),
        );
        assert_eq!(
            ask_result(&two, &answer),
            "Which database?: MySQL\nWhich extras?: Auth, Search"
        );
        assert!(
            ask_result(&two, &Answer::closed(AnswerAction::Decline))
                .starts_with("The user didn't answer")
        );
        assert!(from_ask(&json!({"questions": []})).is_err());
        assert!(from_ask(&json!({"questions": [{"options": ["a"]}]})).is_err());
    }

    #[test]
    fn waiting() {
        let w = Waiting::default();
        let mut rx = w.register("a".into());
        assert_eq!(w.ids(), ["a"]);
        assert!(w.answer("a", Answer::closed(AnswerAction::Decline)));
        assert_eq!(rx.try_recv().unwrap().action, AnswerAction::Decline);
        assert!(!w.answer("a", Answer::closed(AnswerAction::Decline)));
        let mut rx = w.register("b".into());
        w.clear();
        assert!(rx.try_recv().is_err());
    }
}
