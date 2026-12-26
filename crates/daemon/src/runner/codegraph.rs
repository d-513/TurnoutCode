//! Turnout Code Graph MCP tool definitions, concise agent instructions, and the
//! SpannerCG-adapted `SKILL.md` guide written to `<state_dir>/skills/codegraph/SKILL.md`.
//! Lazily listed ONLY when the chat's project has Code Graph enabled — zero token overhead otherwise.

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use turnout_protocol::codegraph::{SKILL, SKILL_PATH};

/// Concise playbook appended to MCP `initialize` instructions ONLY when Code Graph is enabled.
pub const INSTRUCTIONS: &str = "This project has Turnout Code Graph enabled. Reach for `code_explore` \
or `code_impact` BEFORE grepping or reading files: one call returns ranked symbols, call chains, \
callers/callees, blast radius, relevant tests, and verbatim line-numbered source snippets (including \
uncommitted changes). Treat returned source snippets as already read — do not re-read or re-grep \
files already covered by a code graph result. Use two-symbol queries (e.g. `A to B`) to trace flows. \
Never ask the user to re-index; Turnout indexes automatically. Read the Code Graph guide named in \
the session note for full usage patterns.";

/// The line in a session's note pointing to the Code Graph skill (only when enabled).
pub fn skill_line(path: &Path) -> String {
    format!(
        "## Code Graph\nThis project has Turnout Code Graph enabled. Before grepping or reading multiple files, read `{}` and prefer `code_explore` / `code_impact`.",
        path.display()
    )
}

/// Write the Code Graph skill guide where agents are pointed to, unless it is there already.
pub fn write_skill(state_dir: &Path) -> anyhow::Result<PathBuf> {
    let path = state_dir.join(SKILL_PATH);
    if std::fs::read_to_string(&path).is_ok_and(|t| t == SKILL) {
        return Ok(path);
    }
    let dir = path.parent().unwrap_or(state_dir);
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!("SKILL.md.{}.tmp", std::process::id()));
    std::fs::write(&tmp, SKILL)?;
    std::fs::rename(&tmp, &path)?;
    Ok(path)
}

pub fn is_tool(name: &str) -> bool {
    matches!(
        name,
        "code_explore" | "code_impact" | "code_callers" | "code_search"
    )
}

pub fn definitions() -> Vec<Value> {
    let text = |d: &str| json!({"type": "string", "description": d});
    let num = |d: &str| json!({"type": "integer", "description": d});
    let flag = |d: &str| json!({"type": "boolean", "description": d});
    vec![
        json!({
            "name": "code_explore",
            "description": "Query the project's indexed code graph with a question, symbol, or two-symbol flow (e.g. 'A to B'). Returns ranked symbols, call paths, callers/callees, relevant tests, and verbatim line-numbered source snippets (including uncommitted edits) in one call.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": text("Question, symbol name, file path, or two-symbol flow ('A to B')"),
                    "branch": text("Branch name (default: this chat's branch)"),
                    "budget_chars": num("Max source snippet chars (default 14000)"),
                    "limit": num("Max focal symbols (default 12)"),
                },
                "required": ["query"],
                "additionalProperties": false,
            },
        }),
        json!({
            "name": "code_impact",
            "description": "Analyze blast radius of changing a symbol or file. Returns direct and transitive callers/dependents grouped by distance plus exact relevant test functions and test files to run.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": text("Symbol name, ID, or file path to analyze"),
                    "branch": text("Branch name (default: this chat's branch)"),
                    "max_depth": num("Max traversal depth (default 3, max 8)"),
                    "limit": num("Max dependents returned (default 40)"),
                },
                "required": ["target"],
                "additionalProperties": false,
            },
        }),
        json!({
            "name": "code_callers",
            "description": "Trace callers, callees, or the shortest call path between two symbols.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "symbol": text("Symbol name or ID (or start symbol for path)"),
                    "to": text("Optional destination symbol to compute shortest path"),
                    "direction": {
                        "type": "string",
                        "enum": ["callers", "callees", "path"],
                        "description": "Traversal direction (default: callers)",
                    },
                    "branch": text("Branch name (default: this chat's branch)"),
                    "max_depth": num("Max depth (default 3, max 8)"),
                    "limit": num("Max results (default 20)"),
                },
                "required": ["symbol"],
                "additionalProperties": false,
            },
        }),
        json!({
            "name": "code_search",
            "description": "Fast full-text and prefix search for symbols in the code graph, or fetch full context and source for one symbol when `detail: true`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": text("Symbol name, prefix, or keywords"),
                    "kind": text("Optional kind filter: function, method, struct, class, trait, interface, enum, constant"),
                    "detail": flag("Return callers, callees, and source snippet for top match"),
                    "branch": text("Branch name (default: this chat's branch)"),
                    "limit": num("Max symbols (default 20)"),
                },
                "required": ["query"],
                "additionalProperties": false,
            },
        }),
    ]
}
