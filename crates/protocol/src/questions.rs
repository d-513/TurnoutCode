//! What an agent asks the user, and what the user answers ([`SessionPayload::Question`] /
//! [`SessionPayload::Answer`]). The fields are those of an ACP form elicitation
//! (`elicitation/create`, which is MCP's): flat, one value each.
//!
//! [`SessionPayload::Question`]: crate::model::SessionPayload::Question
//! [`SessionPayload::Answer`]: crate::model::SessionPayload::Answer

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// One thing to fill in.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct QuestionField {
    /// Its key in [`Answer::values`].
    pub id: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub required: bool,
    pub input: FieldInput,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FieldInput {
    /// One of `options`, or with `multiple` any number of them.
    Choice {
        options: Vec<ChoiceOption>,
        multiple: bool,
        default: Vec<String>,
        /// Key of the user's own words, instead of a pick or along with it ("Other").
        other: Option<String>,
    },
    Text {
        /// `email`, `uri`, `date` or `date-time`.
        format: Option<String>,
        default: Option<String>,
    },
    Number {
        integer: bool,
        minimum: Option<f64>,
        maximum: Option<f64>,
        default: Option<f64>,
    },
    Boolean {
        default: Option<bool>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct ChoiceOption {
    pub value: String,
    pub label: String,
    pub description: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum AnswerAction {
    /// With `values`.
    Accept,
    /// The user would rather not say.
    Decline,
    /// Nobody answered: the question was withdrawn or can't be answered any more.
    Cancel,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct Answer {
    pub action: AnswerAction,
    /// By [`QuestionField::id`]; fields left empty are missing.
    #[serde(default)]
    pub values: BTreeMap<String, AnswerValue>,
}

impl Answer {
    pub fn closed(action: AnswerAction) -> Self {
        Self {
            action,
            values: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
#[serde(untagged)]
pub enum AnswerValue {
    Bool(bool),
    Number(f64),
    Text(String),
    /// A choice with `multiple`.
    Many(Vec<String>),
}

/// What the user answered, as words for an agent: one line per field that has a value.
pub fn describe(fields: &[QuestionField], answer: &Answer) -> String {
    match answer.action {
        AnswerAction::Decline => return "The user didn't answer.".into(),
        AnswerAction::Cancel => return "No answer.".into(),
        AnswerAction::Accept => {}
    }
    let mut lines = Vec::new();
    for f in fields {
        let v = answer.values.get(&f.id);
        let label = |value: &str| match &f.input {
            FieldInput::Choice { options, .. } => options
                .iter()
                .find(|o| o.value == value)
                .map_or(value, |o| o.label.as_str())
                .to_owned(),
            _ => value.to_owned(),
        };
        let mut parts: Vec<String> = match v {
            Some(AnswerValue::Bool(b)) => vec![if *b { "yes" } else { "no" }.to_owned()],
            Some(AnswerValue::Number(n)) => vec![n.to_string()],
            Some(AnswerValue::Text(t)) => vec![label(t.trim())],
            Some(AnswerValue::Many(all)) => all.iter().map(|v| label(v)).collect(),
            None => vec![],
        };
        if let FieldInput::Choice { other: Some(o), .. } = &f.input
            && let Some(AnswerValue::Text(t)) = answer.values.get(o)
        {
            parts.push(t.trim().to_owned());
        }
        parts.retain(|p| !p.is_empty());
        if parts.is_empty() {
            continue;
        }
        let text = parts.join(", ");
        let name = f
            .description
            .as_deref()
            .or(f.title.as_deref())
            .unwrap_or(&f.id);
        lines.push(format!("{}: {text}", name.trim()));
    }
    if lines.is_empty() {
        "The user answered without filling anything in.".into()
    } else {
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_in_words() {
        let fields = vec![
            QuestionField {
                id: "db".into(),
                title: Some("Database".into()),
                description: None,
                required: false,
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
            },
            QuestionField {
                id: "n".into(),
                title: None,
                description: Some("How many?".into()),
                required: false,
                input: FieldInput::Number {
                    integer: true,
                    minimum: None,
                    maximum: None,
                    default: None,
                },
            },
            QuestionField {
                id: "skip".into(),
                title: Some("Other".into()),
                description: None,
                required: false,
                input: FieldInput::Text {
                    format: None,
                    default: None,
                },
            },
        ];
        let mut a = Answer::closed(AnswerAction::Accept);
        a.values.insert("db".into(), AnswerValue::Text("pg".into()));
        a.values.insert("n".into(), AnswerValue::Number(3.0));
        a.values
            .insert("skip".into(), AnswerValue::Text("  ".into()));
        assert_eq!(describe(&fields, &a), "Database: Postgres\nHow many?: 3");
        a.values
            .insert("db_other".into(), AnswerValue::Text("with pgvector".into()));
        assert!(describe(&fields, &a).starts_with("Database: Postgres, with pgvector\n"));
        assert_eq!(
            describe(&fields, &Answer::closed(AnswerAction::Decline)),
            "The user didn't answer."
        );
        let back: Answer =
            serde_json::from_value(serde_json::json!({"action": "accept", "values": {"a": ["x"], "b": true, "c": 1.5, "d": "t"}}))
                .unwrap();
        assert_eq!(back.values["a"], AnswerValue::Many(vec!["x".into()]));
        assert_eq!(back.values["b"], AnswerValue::Bool(true));
        assert_eq!(back.values["c"], AnswerValue::Number(1.5));
    }
}
