//! The models an agent offers, and which agent and model do the Hub's small jobs (commit
//! messages and their grouping, chat titles). Models belong to an agent, so the node reports the ones it saw in
//! `session/new` ([`DaemonEvent::Models`]), the Hub keeps them per (node, agent) like the slash
//! commands, and Settings offers them next to a free-text field.
//!
//! | Method | Path             | Body / query              | Response |
//! |--------|------------------|---------------------------|----------|
//! | GET    | `/agent-models`  | `?harness&node_id`        | `AgentModels` |
//!
//! [`DaemonEvent::Models`]: crate::rpc::DaemonEvent::Models

use crate::{
    ids::NodeId,
    model::{Effort, HarnessKind},
};
use serde::{Deserialize, Serialize};

pub mod routes {
    /// `GET ?harness=&node_id=`: what the agent offered on that node, else on whichever reported last.
    pub const AGENT_MODELS: &str = "/agent-models";
}

/// Longest model id the Hub accepts as a choice.
pub const MODEL_MAX: usize = 200;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct AgentModel {
    /// What is sent to the agent to choose it (`session/set_config_option` value or `modelId`).
    pub id: String,
    pub name: String,
    pub description: Option<String>,
}

/// What the agent offered, the last time a node reported it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct AgentModels {
    pub harness: HarnessKind,
    /// The node that reported it; `None`: nothing is known yet.
    pub node_id: Option<NodeId>,
    pub models: Vec<AgentModel>,
    #[specta(type = specta_typescript::Number)]
    pub updated_at: i64,
}

/// Which agent, model and effort do the Hub's small jobs: commit messages (and splitting changes into commits) and naming chats.
/// `harness: None` is automatic: the agent of the branch's latest chat (else the first one the
/// node has) and the quickest model it offers. `model` is only for a chosen agent; `None` is that
/// agent's quickest model. `effort` goes with any agent (the nearest step it has, as for chats);
/// `None` is its least effort.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct HelperAgent {
    pub harness: Option<HarnessKind>,
    pub model: Option<String>,
    pub effort: Option<Effort>,
}

/// Whether a model entry is a synthetic "default" placeholder rather than a concrete model.
fn is_default_model(id: &str, name: &str) -> bool {
    let id = id.trim();
    let name = name.trim();
    if id.eq_ignore_ascii_case("default") || name.eq_ignore_ascii_case("default") {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    lower.starts_with("default (") || lower.starts_with("default(")
}

/// Trimmed model name; empty or literal `"default"` becomes `None`. `Err` says what is wrong.
pub fn clean_model(raw: Option<String>) -> Result<Option<String>, String> {
    let model = raw
        .map(|m| m.trim().to_owned())
        .filter(|m| !m.is_empty() && !m.eq_ignore_ascii_case("default"));
    match &model {
        Some(m) if m.chars().count() > MODEL_MAX || m.chars().any(char::is_control) => {
            Err("that model name is not valid".to_owned())
        }
        _ => Ok(model),
    }
}

impl HelperAgent {
    /// Trimmed, and without a model when no agent is chosen. `Err` says what is wrong.
    pub fn cleaned(self) -> Result<Self, String> {
        let model = clean_model(self.model.filter(|_| self.harness.is_some()))?;
        Ok(Self {
            harness: self.harness,
            model,
            effort: self.effort,
        })
    }
}

/// The models in a `session/new` answer: the config option of category `model`, else the older
/// `models` list. In the agent's order, without repeats.
pub fn parse_session(session: &serde_json::Value) -> Vec<AgentModel> {
    let mut out: Vec<AgentModel> = Vec::new();
    let mut add = |id: Option<&str>, name: Option<&str>, description: Option<&str>| {
        let Some(id) = id.map(str::trim).filter(|i| !i.is_empty()) else {
            return;
        };
        let label = name.map(str::trim).filter(|n| !n.is_empty()).unwrap_or(id);
        if is_default_model(id, label) {
            return;
        }
        if out.iter().any(|m| m.id == id) {
            return;
        }
        out.push(AgentModel {
            id: id.to_owned(),
            name: label.to_owned(),
            description: description
                .map(str::trim)
                .filter(|d| !d.is_empty())
                .map(str::to_owned),
        });
    };
    let option = session["configOptions"]
        .as_array()
        .and_then(|o| o.iter().find(|o| o["category"] == "model"));
    if let Some(values) = option.and_then(|o| o["options"].as_array()) {
        for v in values {
            // Either values or named groups of them.
            match v["options"].as_array() {
                Some(group) => group.iter().for_each(|v| {
                    add(
                        v["value"].as_str(),
                        v["name"].as_str(),
                        v["description"].as_str(),
                    )
                }),
                None => add(
                    v["value"].as_str(),
                    v["name"].as_str(),
                    v["description"].as_str(),
                ),
            }
        }
    } else if let Some(all) = session["models"]["availableModels"].as_array() {
        for m in all {
            add(
                m["modelId"].as_str(),
                m["name"].as_str(),
                m["description"].as_str(),
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_the_model_option_with_groups() {
        let s = json!({"configOptions": [
            {"id": "mode", "category": "mode", "options": [{"value": "x", "name": "X"}]},
            {"id": "model", "category": "model", "currentValue": "a", "options": [
                {"value": "a", "name": "Alpha", "description": " the big one "},
                {"group": "g", "name": "More", "options": [{"value": "b", "name": ""}, {"value": "a", "name": "Again"}]},
                {"value": "", "name": "nothing"},
            ]},
        ], "models": {"availableModels": [{"modelId": "legacy", "name": "L"}]}});
        let got = parse_session(&s);
        let ids: Vec<_> = got
            .iter()
            .map(|m| (m.id.as_str(), m.name.as_str()))
            .collect();
        assert_eq!(ids, [("a", "Alpha"), ("b", "b")]);
        assert_eq!(got[0].description.as_deref(), Some("the big one"));
    }

    #[test]
    fn falls_back_to_the_older_list() {
        let s = json!({"models": {"currentModelId": "m1", "availableModels": [
            {"modelId": "m1", "name": "One"}, {"modelId": "m2", "name": "Two", "description": null}]}});
        let ids: Vec<_> = parse_session(&s).into_iter().map(|m| m.id).collect();
        assert_eq!(ids, ["m1", "m2"]);
        assert!(parse_session(&json!({})).is_empty());
    }

    #[test]
    fn skips_default_placeholder_models() {
        let s = json!({"configOptions": [
            {"id": "model", "category": "model", "currentValue": "default", "options": [
                {"value": "default", "name": "Default (Opus)"},
                {"value": "auto", "name": "Default"},
                {"value": "claude-sonnet-4-6", "name": "Sonnet 4.6"},
                {"value": "claude-opus-4-6", "name": "Opus 4.6"},
            ]}
        ]});
        let ids: Vec<_> = parse_session(&s).into_iter().map(|m| m.id).collect();
        assert_eq!(ids, ["claude-sonnet-4-6", "claude-opus-4-6"]);
        assert_eq!(clean_model(Some("default".into())).unwrap(), None);
        assert_eq!(clean_model(Some("  DEFAULT ".into())).unwrap(), None);
    }

    #[test]
    fn a_model_needs_an_agent_and_a_sane_name() {
        let g = |h, m: &str| HelperAgent {
            harness: h,
            model: Some(m.into()),
            effort: None,
        };
        let c = g(Some(HarnessKind::Codex), "  gpt-5-mini ")
            .cleaned()
            .unwrap();
        assert_eq!(c.model.as_deref(), Some("gpt-5-mini"));
        assert_eq!(
            g(None, "gpt-5-mini").cleaned().unwrap(),
            HelperAgent::default()
        );
        assert_eq!(
            g(Some(HarnessKind::Codex), "  ").cleaned().unwrap().model,
            None
        );
        assert!(g(Some(HarnessKind::Codex), "a\nb").cleaned().is_err());
        // Effort goes with any agent, automatic included.
        let e = HelperAgent {
            effort: Some(Effort::High),
            ..g(None, "x")
        };
        assert_eq!(e.cleaned().unwrap().effort, Some(Effort::High));
        assert!(
            g(Some(HarnessKind::Codex), &"x".repeat(MODEL_MAX + 1))
                .cleaned()
                .is_err()
        );
    }
}
