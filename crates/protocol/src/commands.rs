//! Slash commands. An ACP agent tells the client what it can be asked with `/name args`
//! (`session/update` `available_commands_update`: its own commands, skills, prompts of its MCP
//! servers); the user invokes one by sending a message that begins with it. The node reports the
//! latest list ([`DaemonEvent::Commands`]), the Hub keeps it per (node, agent) so the message bar
//! can show it before a session exists, and Turnout's own commands (`/clear`, ...) live in the UI
//! (`apps/web/src/lib/commands.ts`) except what needs the Hub: [`routes::BLOCK_CLEAR`].
//!
//! | Method | Path                          | Body / query                        | Response |
//! |--------|-------------------------------|-------------------------------------|----------|
//! | GET    | `/agent-commands`             | `?harness&node_id&block_id`         | `AgentCommands` |
//! | POST   | `/blocks/{block_id}/clear`    | –                                   | `SessionEvent` (the `cleared` marker) |
//!
//! [`DaemonEvent::Commands`]: crate::rpc::DaemonEvent::Commands

use crate::{ids::NodeId, model::HarnessKind};
use serde::{Deserialize, Serialize};

pub mod routes {
    /// `GET ?harness=&node_id=&block_id=`: what the agent offers on that node (or the chat's node,
    /// else the node that reported last).
    pub const AGENT_COMMANDS: &str = "/agent-commands";
    /// `POST`: Turnout's `/clear`: the agent starts over with the next message.
    pub const BLOCK_CLEAR: &str = "/blocks/{block_id}/clear";
}

/// Longest description kept: skills carry their whole "when to use me".
const DESCRIPTION_MAX: usize = 400;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct AgentCommand {
    /// Without the slash; never contains whitespace.
    pub name: String,
    pub description: String,
    /// What it takes after the name (`<optional custom summarization instructions>`), if anything.
    pub hint: Option<String>,
}

/// What the agent offered, the last time a node reported it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct AgentCommands {
    pub harness: HarnessKind,
    /// The node that reported it; `None`: nothing is known yet.
    pub node_id: Option<NodeId>,
    pub commands: Vec<AgentCommand>,
    #[specta(type = specta_typescript::Number)]
    pub updated_at: i64,
}

/// The commands in an `available_commands_update` (ACP v1 and v2 shapes), in the agent's order.
/// Entries that are not plain commands (`type` other than `command`), have no usable name or repeat
/// one are left out.
pub fn parse_available(update: &serde_json::Value) -> Vec<AgentCommand> {
    let mut out: Vec<AgentCommand> = Vec::new();
    let Some(list) = update["availableCommands"].as_array() else {
        return out;
    };
    for c in list {
        if c["type"].as_str().is_some_and(|t| t != "command") {
            continue;
        }
        let name = c["name"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .trim_start_matches('/');
        if name.is_empty()
            || name.contains(char::is_whitespace)
            || out.iter().any(|o| o.name == name)
        {
            continue;
        }
        let hint = c["input"]["hint"]
            .as_str()
            .map(str::trim)
            .filter(|h| !h.is_empty())
            .map(str::to_owned);
        out.push(AgentCommand {
            name: name.to_owned(),
            description: shorten(c["description"].as_str().unwrap_or_default().trim()),
            hint,
        });
    }
    out
}

fn shorten(s: &str) -> String {
    match s.char_indices().nth(DESCRIPTION_MAX) {
        Some((i, _)) => format!("{}…", s[..i].trim_end()),
        None => s.to_owned(),
    }
}

/// `/name args` at the start of a message: the name and the rest. `None`: not a command (a path
/// such as `/usr/bin` has a second slash in its first word and is none either).
pub fn split_command(text: &str) -> Option<(&str, &str)> {
    let rest = text.strip_prefix('/')?;
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let (name, args) = rest.split_at(end);
    let plain = !name.is_empty() && !name.contains('/') && !name.starts_with('.');
    plain.then_some((name, args.trim_start()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_what_agents_send() {
        let u = json!({"sessionUpdate": "available_commands_update", "availableCommands": [
            {"name": "compact", "description": "Free up context", "input": {"hint": "<what to keep>"}},
            {"name": "/init", "description": "guided setup", "input": null},
            {"name": "compact", "description": "again"},
            {"name": "two words", "description": "x"},
            {"type": "skill", "name": "later", "description": "x"},
            {"type": "command", "name": "v2", "description": "x", "input": {"type": "text", "hint": ""}},
        ]});
        let got = parse_available(&u);
        let names: Vec<_> = got.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["compact", "init", "v2"]);
        assert_eq!(got[0].hint.as_deref(), Some("<what to keep>"));
        assert_eq!(got[1].hint, None);
        assert_eq!(got[2].hint, None);
    }

    #[test]
    fn long_descriptions_are_cut() {
        let u = json!({"availableCommands": [{"name": "a", "description": "é".repeat(1000)}]});
        let d = &parse_available(&u)[0].description;
        assert_eq!(d.chars().count(), DESCRIPTION_MAX + 1);
        assert!(d.ends_with('…'));
    }

    #[test]
    fn commands_are_told_from_paths() {
        assert_eq!(
            split_command("/compact keep the plan"),
            Some(("compact", "keep the plan"))
        );
        assert_eq!(split_command("/clear"), Some(("clear", "")));
        assert_eq!(
            split_command("/mcp:srv:cmd a\nb"),
            Some(("mcp:srv:cmd", "a\nb"))
        );
        assert_eq!(split_command("/usr/bin/env x"), None);
        assert_eq!(split_command("/"), None);
        assert_eq!(split_command("see /clear"), None);
    }
}
