# Artifacts: a place for plans, reports and explanations

Plan, 14 December 2026. **Built 15 December 2026** as decided afterwards: a synced folder alone (`.artifacts` next to the branch folders), no history of
its own, one per project; the Artifacts tab, plans in `plans/`, the whiteboard (Excalidraw) and attachments. See AGENTS.md §5 "Artifacts" for how it works.

## Short version
Agents write a lot that isn't code: plans, research, explanations, review results, screenshots. Today it dies in the chat or litters the branch
as `PLAN.md`. Give each project **one shared document folder, outside the code**, that every chat on every node sees as ordinary files, with
history, and shown properly in Turnout.

You asked: orphan branch, or a second folder through the file sync? **Both, for different halves of the job.** Files travel like uncommitted
work does today; the history is an orphan branch that only the Hub writes. Neither alone works:

| | Orphan branch alone | Synced folder alone | Both |
|---|---|---|---|
| History, compare, go back | Yes | No | Yes |
| Two chats on two nodes write at once | No: a branch is on one node at a time | Yes | Yes |
| Agents need to commit, push, resolve | Yes, and they'd forget | No | No |
| Can be shared on GitHub | Yes | No | Yes, if you want |
| Survives deleting a branch or node | Yes | Yes | Yes |

## How it works
**For an agent** it is a folder, `$TURNOUT_DOCS`, next to the code and never inside it, so nothing is committed by accident:
```text
plans/login-rework.md
notes/why-sqlite.md
reports/2026-12-14-load-test.html     + images next to it
```
It reads and writes files. No tool needed, so it works with every agent. Two small MCP tools help: `show_artifact(path)` puts a document in
front of you in the chat, and `artifacts(query)` finds older ones.

**On the way**: the node watches the folder and sends changed files to the Hub, which merges per file and sends them to the other nodes.
- Different files, or different parts of a text file: merged without asking.
- The same lines: the newer version stays, the other becomes `name (from <chat>).md`, and both chats are told. Nothing is ever lost, and no
  agent has to resolve a conflict in prose.
- The Hub records every accepted change as a commit on `refs/turnout/docs`, naming chat and branch. One writer, so that history never conflicts.

**What Turnout remembers about each document**: the chat and message it came from, the branch, when, and its role: *plan*, *report*, *note*.
The path is the identity; renames are followed.

**Trust**: sandboxes may write documents only in projects they have a chat in, as with branches now. Size limits: 5 MB per file, 500 MB per
project. No secrets: the folder goes to every node that works on the project.

## What you see
- **In the chat**: a document is a stop on the track with its title and first lines. Clicking opens it **beside the conversation** (full screen
  on a phone). Select text there and *Quote* it into your message: this is how you comment on a plan.
- **Documents**, a page per project: newest first, filter by role, branch or chat, search, versions with differences.
- **Kinds**: Markdown (tables, maths, Mermaid), images, HTML. HTML is untrusted: it runs in a sandboxed frame on its own address without
  access to Turnout's login or the network.
- **Editing**: you edit in the same editor as code, without holding any branch.
- **Pins and documents are different things.** A pin points at a message in this chat. A document outlives it. *Save as document* on a message turns
  one into the other.

## Into the repository, or out to others
- *Add to the code*: copies a document into the branch (`docs/…`), as a normal uncommitted change.
- *Publish with the repo* (off by default): also pushes the history to origin as branch `turnout/docs`, so colleagues see it. Only for private repos
  without a warning.

## Why not simply `docs/` in the branch?
Then a plan exists only on its branch, shows up in every pull request, disappears with the branch, and two branches have two truths. Documentation
*about the code as it is* still belongs in the repo. Artifacts are the working papers *around* it.

## Order
| # | Step | Size |
|---|---|---|
| 1 | Hub store + history, folder on nodes, sync, limits | 3–4 days |
| 2 | Document beside the chat, Documents page, Markdown and images | 3 days |
| 3 | Plans as documents (needed by [Modes.md](Modes.md)) | 1–2 days |
| 4 | HTML in its own frame, versions, quote from a document | 2–3 days |
| 5 | Publish with the repo | 1 day |

## For you to decide
1. One folder per project (my choice), or also a global one across projects?
2. Should agents be told to always write plans and reports there, or only when you ask? I'd say always for plans, otherwise when it is longer than
   a screen.
