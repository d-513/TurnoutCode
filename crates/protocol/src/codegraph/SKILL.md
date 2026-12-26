---
name: codegraph
description: >-
  Answer "how does X work", locate code, trace call paths, and check blast
  radius using Turnout's Code Graph MCP tools (`code_explore`, `code_impact`,
  `code_callers`, `code_search`) when enabled for this project.
---

# Using Turnout Code Graph

Reach for `code_explore` or `code_impact` **before** running `grep`, `find`, or reading many source files whenever this project has Code Graph enabled.

## Querying the graph

1. **Understand a feature, bug, or architecture** — call `code_explore` with a natural-language question or the relevant symbol/file names. One call returns verbatim line-numbered source grouped by file (safe to edit from directly), call paths between symbols, callers/callees, and relevant tests — including live uncommitted edits on your branch.
2. **Trace a flow from A to B** — pass both endpoint symbol names in a single `code_explore` query (for example, `submit_payment write_ledger_entry`) instead of reconstructing the path by hand, or use `code_callers` with `direction: "path"` and `to`.
3. **Check blast radius before changing a symbol or file** — call `code_impact` with the symbol or file path to see direct and transitive callers plus the exact test functions and test files that cover it.
4. **Look up a symbol quickly** — call `code_search` (add `detail: true` to include callers, callees, and source).

## Handling tool output

- **Treat returned source as already read** — do not re-read the same files or re-verify graph results with grep. Reach for raw file read/grep only for unindexed files (configs, docs, generated files) or details omitted from the response.
- **Uncommitted files are already included** — symbols and snippets marked `uncommitted` reflect the current branch's working tree.
- **Never ask the user to re-index** — if a branch or file is missing or incomplete, fall back quietly to your built-in file tools.
