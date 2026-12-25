//! Turnout Code Graph MCP tool definitions and concise agent instructions (modeled after SpannerCG).
//! Lazily listed ONLY when the chat's project has Code Graph enabled — zero token overhead otherwise.

use serde_json::{Value, json};

/// Concise playbook appended to MCP `initialize` instructions ONLY when Code Graph is enabled.
pub const INSTRUCTIONS: &str = "This project has Turnout Code Graph enabled. Reach for `code_explore` \
or `code_impact` BEFORE grepping or reading many files: one call returns ranked symbols, call chains, \
callers/callees, blast radius, relevant tests, and verbatim line-numbered source snippets (including \
uncommitted changes). Pass `project` to query another enabled Turnout project, or call `code_repos`.";

pub fn is_tool(name: &str) -> bool {
    matches!(
        name,
        "code_explore" | "code_impact" | "code_callers" | "code_search" | "code_repos"
    )
}

pub fn definitions() -> Vec<Value> {
    let text = |d: &str| json!({"type": "string", "description": d});
    let num = |d: &str| json!({"type": "integer", "description": d});
    let flag = |d: &str| json!({"type": "boolean", "description": d});
    vec![
        json!({
            "name": "code_explore",
            "description": "Query the project's indexed code graph with a natural-language question, symbol, or file path. Returns ranked symbols, call paths, callers/callees, relevant tests, and line-numbered source snippets (including uncommitted edits) in one call.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": text("Natural-language question, symbol name, or file path"),
                    "branch": text("Branch name (default: this chat's branch)"),
                    "project": text("Optional other enabled project name/ID to query"),
                    "cross_project": flag("Search across all enabled cross-project repositories"),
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
                    "project": text("Optional other enabled project name/ID"),
                    "max_depth": num("Max traversal depth (default 3, max 8)"),
                    "limit": num("Max dependents returned (default 40)"),
                },
                "required": ["target"],
                "additionalProperties": false,
            },
        }),
        json!({
            "name": "code_callers",
            "description": "Trace callers, callees, or the shortest call path between two symbols (includes compiler-verified SCIP edges when imported).",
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
                    "project": text("Optional other enabled project name/ID"),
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
                    "project": text("Optional other enabled project name/ID"),
                    "cross_project": flag("Search across all enabled cross-project repositories"),
                    "limit": num("Max symbols (default 20)"),
                },
                "required": ["query"],
                "additionalProperties": false,
            },
        }),
        json!({
            "name": "code_repos",
            "description": "List Turnout projects with Code Graph enabled so you can query them by name via the `project` parameter.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false,
            },
        }),
    ]
}
