//! Slash commands for the Turnout TUI composer: built-in Turnout & TUI commands plus the
//! active agent's own slash commands (`GET /api/v1/agent-commands`).

use turnout_protocol::commands::{AgentCommand, split_command};
use turnout_protocol::model::{Effort, HarnessKind, PermissionMode, StepKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandSource {
    Turnout,
    Agent,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlashCommand {
    pub name: String,
    pub description: String,
    pub hint: Option<String>,
    pub source: CommandSource,
}

struct BuiltinDef {
    name: &'static str,
    description: &'static str,
    hint: Option<&'static str>,
    yields_to_agent: bool,
}

const BUILTINS: &[BuiltinDef] = &[
    BuiltinDef {
        name: "plan",
        description: "Start a read-only Plan step",
        hint: Some("[prompt]"),
        yields_to_agent: false,
    },
    BuiltinDef {
        name: "build",
        description: "Start a Build step (implements a plan)",
        hint: Some("[prompt]"),
        yields_to_agent: false,
    },
    BuiltinDef {
        name: "review",
        description: "Start a Review step (checks changes)",
        hint: Some("[prompt]"),
        yields_to_agent: false,
    },
    BuiltinDef {
        name: "orchestrator",
        description: "Start an Orchestrator step (delegates to subagents)",
        hint: Some("[prompt]"),
        yields_to_agent: false,
    },
    BuiltinDef {
        name: "clear",
        description: "Start a fresh agent session (chat stays visible)",
        hint: Some("[next prompt]"),
        yields_to_agent: false,
    },
    BuiltinDef {
        name: "stop",
        description: "Stop the running agent",
        hint: None,
        yields_to_agent: false,
    },
    BuiltinDef {
        name: "agent",
        description: "Switch agent harness (or open picker)",
        hint: Some("[claude|codex|...]"),
        yields_to_agent: false,
    },
    BuiltinDef {
        name: "model",
        description: "Set explicit model or reset to default",
        hint: Some("[model-id|default]"),
        yields_to_agent: false,
    },
    BuiltinDef {
        name: "effort",
        description: "Set reasoning effort level",
        hint: Some("[low|medium|high|xhigh|max|default]"),
        yields_to_agent: true,
    },
    BuiltinDef {
        name: "permission",
        description: "Set permission mode (auto, ask, bypass)",
        hint: Some("[auto|ask|bypass]"),
        yields_to_agent: false,
    },
    BuiltinDef {
        name: "branch",
        description: "Switch branch or open branch switcher",
        hint: Some("[branch]"),
        yields_to_agent: false,
    },
    BuiltinDef {
        name: "node",
        description: "Pick target node for this chat",
        hint: Some("[node]"),
        yields_to_agent: false,
    },
    BuiltinDef {
        name: "projects",
        description: "Switch project",
        hint: None,
        yields_to_agent: false,
    },
    BuiltinDef {
        name: "branches",
        description: "Switch branch",
        hint: None,
        yields_to_agent: false,
    },
    BuiltinDef {
        name: "chats",
        description: "Switch chat",
        hint: None,
        yields_to_agent: false,
    },
    BuiltinDef {
        name: "new",
        description: "Create a new chat on an existing or new branch",
        hint: Some("[branch]"),
        yields_to_agent: false,
    },
    BuiltinDef {
        name: "commit",
        description: "Inspect uncommitted diff and commit",
        hint: None,
        yields_to_agent: false,
    },
    BuiltinDef {
        name: "diff",
        description: "View uncommitted diff for current branch",
        hint: None,
        yields_to_agent: false,
    },
    BuiltinDef {
        name: "sidebar",
        description: "Toggle the left project/branch/chat sidebar",
        hint: None,
        yields_to_agent: false,
    },
    BuiltinDef {
        name: "tools",
        description: "Expand or collapse all tool calls (Ctrl+O)",
        hint: None,
        yields_to_agent: false,
    },
    BuiltinDef {
        name: "reconnect",
        description: "Reconnect to the Hub and refresh state",
        hint: None,
        yields_to_agent: false,
    },
    BuiltinDef {
        name: "login",
        description: "Sign in to the Hub",
        hint: None,
        yields_to_agent: false,
    },
    BuiltinDef {
        name: "help",
        description: "Show keybindings and slash commands",
        hint: None,
        yields_to_agent: false,
    },
    BuiltinDef {
        name: "quit",
        description: "Exit Turnout TUI",
        hint: None,
        yields_to_agent: false,
    },
];

/// Combined list of Turnout built-in commands followed by the agent's own commands.
pub fn command_list(agent_cmds: &[AgentCommand]) -> Vec<SlashCommand> {
    let agent_names: std::collections::HashSet<&str> =
        agent_cmds.iter().map(|c| c.name.as_str()).collect();
    let mut out = Vec::new();
    let mut taken = std::collections::HashSet::new();

    for b in BUILTINS {
        if b.yields_to_agent && agent_names.contains(b.name) {
            continue;
        }
        taken.insert(b.name.to_owned());
        out.push(SlashCommand {
            name: b.name.to_owned(),
            description: b.description.to_owned(),
            hint: b.hint.map(str::to_owned),
            source: CommandSource::Turnout,
        });
    }

    for c in agent_cmds {
        if !taken.contains(&c.name) {
            out.push(SlashCommand {
                name: c.name.clone(),
                description: c.description.clone(),
                hint: c.hint.clone(),
                source: CommandSource::Agent,
            });
        }
    }
    out
}

/// If the composer currently holds an incomplete `/prefix` (no whitespace yet), return `Some(prefix)`.
pub fn autocomplete_query(input: &str) -> Option<&str> {
    let rest = input.strip_prefix('/')?;
    if rest.contains(char::is_whitespace) || rest.contains('/') || rest.starts_with('.') {
        return None;
    }
    Some(rest)
}

/// Rank commands matching `query`: prefix matches first, then substring matches, then description matches (3+ chars).
pub fn filter_commands(list: &[SlashCommand], query: &str) -> Vec<SlashCommand> {
    let q = query.to_ascii_lowercase();
    if q.is_empty() {
        return list.to_vec();
    }
    let mut ranked: Vec<(u8, usize, &SlashCommand)> = list
        .iter()
        .enumerate()
        .filter_map(|(idx, cmd)| {
            let n = cmd.name.to_ascii_lowercase();
            let rank = if n.starts_with(&q) {
                0
            } else if n.contains(&q) {
                1
            } else if q.len() >= 3 && cmd.description.to_ascii_lowercase().contains(&q) {
                2
            } else {
                return None;
            };
            Some((rank, idx, cmd))
        })
        .collect();
    ranked.sort_by_key(|(rank, idx, _)| (*rank, *idx));
    ranked.into_iter().map(|(_, _, c)| c.clone()).collect()
}

/// Parsed intent of a submitted composer line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParsedSlash {
    Step { step: StepKind, prompt: String },
    Clear { rest: String },
    Stop,
    Agent { arg: String },
    Model { arg: String },
    Effort { arg: String },
    Permission { arg: String },
    Branch { arg: String },
    Node { arg: String },
    Projects,
    Branches,
    Chats,
    NewChat { branch: Option<String> },
    Commit,
    Diff,
    ToggleSidebar,
    ToggleTools,
    Reconnect,
    Login,
    Help,
    Quit,
}

/// Parse a submitted message to see if it invokes a Turnout/TUI slash command.
/// Returns `None` for plain text OR for an agent-native slash command (which is sent as prompt text).
pub fn parse_builtin(input: &str, available: &[SlashCommand]) -> Option<ParsedSlash> {
    let (name, args) = split_command(input.trim())?;
    let name_lc = name.to_ascii_lowercase();
    // Respect `yields_to_agent`: e.g. if the agent owns `/effort`, forward it to the agent.
    if name_lc == "effort"
        && !available
            .iter()
            .any(|c| c.source == CommandSource::Turnout && c.name == "effort")
    {
        return None;
    }
    let args = args.trim().to_owned();
    let parsed = match name_lc.as_str() {
        "plan" => ParsedSlash::Step {
            step: StepKind::Plan,
            prompt: args,
        },
        "build" => ParsedSlash::Step {
            step: StepKind::Build,
            prompt: args,
        },
        "review" => ParsedSlash::Step {
            step: StepKind::Review,
            prompt: args,
        },
        "orchestrator" => ParsedSlash::Step {
            step: StepKind::Orchestrator,
            prompt: args,
        },
        "clear" => ParsedSlash::Clear { rest: args },
        "stop" | "cancel" => ParsedSlash::Stop,
        "agent" | "harness" => ParsedSlash::Agent { arg: args },
        "model" => ParsedSlash::Model { arg: args },
        "effort" => ParsedSlash::Effort { arg: args },
        "permission" | "perm" => ParsedSlash::Permission { arg: args },
        "branch" => ParsedSlash::Branch { arg: args },
        "node" => ParsedSlash::Node { arg: args },
        "projects" | "project" => ParsedSlash::Projects,
        "branches" => ParsedSlash::Branches,
        "chats" | "chat" => ParsedSlash::Chats,
        "new" => ParsedSlash::NewChat {
            branch: (!args.is_empty()).then_some(args),
        },
        "commit" => ParsedSlash::Commit,
        "diff" | "status" => ParsedSlash::Diff,
        "sidebar" => ParsedSlash::ToggleSidebar,
        "tools" => ParsedSlash::ToggleTools,
        "reconnect" | "refresh" => ParsedSlash::Reconnect,
        "login" => ParsedSlash::Login,
        "help" | "?" => ParsedSlash::Help,
        "quit" | "exit" | "q" => ParsedSlash::Quit,
        _ => return None,
    };
    Some(parsed)
}

pub fn harness_label(h: HarnessKind) -> &'static str {
    match h {
        HarnessKind::ClaudeCode => "Claude Code",
        HarnessKind::Codex => "Codex",
        HarnessKind::Antigravity => "Antigravity",
        HarnessKind::Opencode => "OpenCode",
        HarnessKind::Kimi => "Kimi Code",
        HarnessKind::Copilot => "GitHub Copilot",
        HarnessKind::Grok => "Grok Build",
        HarnessKind::Qwen => "Qwen Code",
    }
}

fn plain_key(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Fuzzy match a harness name (`claude`, `claude_code`, `Claude Code`, `codex`, `open`...).
pub fn pick_harness(word: &str) -> Option<HarnessKind> {
    let w = plain_key(word);
    if w.is_empty() {
        return None;
    }
    if let Some(&h) = HarnessKind::ALL
        .iter()
        .find(|&&h| plain_key(h.as_str()) == w || plain_key(harness_label(h)) == w)
    {
        return Some(h);
    }
    let starts: Vec<HarnessKind> = HarnessKind::ALL
        .iter()
        .copied()
        .filter(|&h| {
            plain_key(h.as_str()).starts_with(&w) || plain_key(harness_label(h)).starts_with(&w)
        })
        .collect();
    (starts.len() == 1).then(|| starts[0])
}

/// Parse an effort level (`low`..`max`), or `Some(None)` for `default`/`auto`. `None` = invalid.
pub fn pick_effort(word: &str) -> Option<Option<Effort>> {
    let w = plain_key(word);
    if matches!(w.as_str(), "default" | "auto" | "none" | "reset") {
        return Some(None);
    }
    Effort::ALL
        .iter()
        .copied()
        .find(|e| plain_key(e.as_str()) == w)
        .map(Some)
}

pub fn pick_permission(word: &str) -> Option<PermissionMode> {
    match plain_key(word).as_str() {
        "auto" => Some(PermissionMode::Auto),
        "ask" => Some(PermissionMode::Ask),
        "bypass" | "full" | "fullaccess" => Some(PermissionMode::Bypass),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autocomplete_query_distinguishes_commands_and_paths() {
        assert_eq!(autocomplete_query("/"), Some(""));
        assert_eq!(autocomplete_query("/pl"), Some("pl"));
        assert_eq!(autocomplete_query("/plan do it"), None);
        assert_eq!(autocomplete_query("/usr/bin"), None);
        assert_eq!(autocomplete_query("hello"), None);
    }

    #[test]
    fn agent_commands_merge_and_effort_yields() {
        let agent = vec![
            AgentCommand {
                name: "compact".into(),
                description: "Free context".into(),
                hint: Some("<focus>".into()),
            },
            AgentCommand {
                name: "effort".into(),
                description: "Agent effort".into(),
                hint: None,
            },
            AgentCommand {
                name: "clear".into(),
                description: "Agent clear".into(),
                hint: None,
            },
        ];
        let list = command_list(&agent);
        // Builtin `/clear` wins over agent's `/clear`.
        let clear = list.iter().find(|c| c.name == "clear").unwrap();
        assert_eq!(clear.source, CommandSource::Turnout);
        // `/effort` yields to agent's own `/effort`.
        let effort = list.iter().find(|c| c.name == "effort").unwrap();
        assert_eq!(effort.source, CommandSource::Agent);
        assert_eq!(parse_builtin("/effort high", &list), None);
        // `/compact` is available from agent and passes through as prompt text.
        assert!(list.iter().any(|c| c.name == "compact"));
        assert_eq!(parse_builtin("/compact keep tests", &list), None);
    }

    #[test]
    fn filters_and_parses_builtins() {
        let list = command_list(&[]);
        let filtered = filter_commands(&list, "co");
        assert!(filtered.iter().any(|c| c.name == "commit"));
        assert_eq!(
            parse_builtin("/plan design auth", &list),
            Some(ParsedSlash::Step {
                step: StepKind::Plan,
                prompt: "design auth".into()
            })
        );
        assert_eq!(
            parse_builtin("/agent claude", &list),
            Some(ParsedSlash::Agent {
                arg: "claude".into()
            })
        );
        assert_eq!(parse_builtin("/quit", &list), Some(ParsedSlash::Quit));
        assert_eq!(pick_harness("claude"), Some(HarnessKind::ClaudeCode));
        assert_eq!(pick_harness("OpenCode"), Some(HarnessKind::Opencode));
        assert_eq!(pick_effort("high"), Some(Some(Effort::High)));
        assert_eq!(pick_effort("default"), Some(None));
        assert_eq!(pick_permission("bypass"), Some(PermissionMode::Bypass));
    }
}
