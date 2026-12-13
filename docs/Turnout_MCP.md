# Turnout MCP: tools that let agents use Turnout

Plan, 13 December 2026. Nothing here is built. Code references are to commit `8f17be3`; line numbers drift, function names less so.
"Tested" means I started the real adapter on this machine with a throwaway home directory and a dummy MCP server, without sending a prompt.

## Short version
Agents in Turnout chats get a small set of Turnout tools. They can look at branches and chats, start helper chats on their own branches,
read and merge the results, ask you something, and switch model or branch.

- **How it connects.** Each node runs one small local web endpoint. Turnout hands its address and a one-chat password to the agent when the
  chat starts. Claude, Antigravity and opencode connected this way in a test. Codex and Gemini say they support it, but need a login to prove it.
- **Subagents are ordinary chats.** Each gets its own branch and shows up on the timeline. It can be another agent, on another node.
- **Parents don't sit and wait.** The parent finishes its turn. Turnout wakes it when the helpers are done. This avoids tool timeouts and
  branch deadlocks, and it survives restarts.
- **Moving a chat to another branch is not a live switch.** An agent's folder is fixed when it starts. Turnout starts a continuation chat on
  the other branch, with a summary. Your conversation goes on there.
- **You stay in charge.** Pushing, and merging into the default branch, always need your click. That check sits in the Hub, because `auto` and
  `bypass` chats approve their own requests today.
- **Sandboxed agents stay in sandboxes.** Today's scheduler could place such a helper on your computer. That must be fixed first.
- **An honest limit.** An agent running directly on your computer runs as you. For it, these rules are guardrails, not a wall. For sandboxes they can
  be a real wall, after two existing holes are closed (see "Holes to close first").

Smallest useful step: read-only tools plus "start a helper chat, get woken up, read its result". About 1.5 to 2 weeks.

## What exists today
| Fact | Where | Consequence |
|---|---|---|
| Profile MCP servers are already passed in ACP `session/new` | `daemon/src/runner/acp.rs`: `mcp_servers_from_profile` (185), `run_session` (620, 703) | Attaching ours means adding one more entry per chat |
| The working directory is fixed in `session/new` | `acp.rs:703` | No live move between worktrees |
| `auto` and `bypass` answer every permission request with "allow" | `acp.rs`: `auto_choice` (295) | Agent-side approval can't protect a push or merge |
| A chat is `completed` after **every** turn, and its agent stays alive idle | end of `run_session` | "Helper done" means "its turn ended". It can be prompted again |
| Writing to a completed chat resumes it | `hub/src/scheduler/ops.rs`: `prompt` (442) | Wake-ups need no new mechanism |
| One branch lives on one node at a time; same node runs in parallel | `scheduler/engine.rs`: `try_grant` | A helper on the parent's branch but another node would queue forever |
| Merging is refused while a chat runs on **either** branch | `scheduler/merge.rs`: `merge_blocker` (113) | A working parent can't merge a helper into its own branch through the Hub |
| No model is stored or set anywhere | `Block`, `AcpStart` | Model choice is new work |
| The only chat link is "B waits for A" (`block_dependencies`) | `migrations/hub/0001_init.sql` | "A started B" needs its own column |

## 1. How the agent connects
### Options
| Option | For | Against |
|---|---|---|
| **A. HTTP on `127.0.0.1` in `turnoutd`** | No extra program. The same pattern as the Git proxy (`runner/git_proxy.rs`). The daemon already knows every chat | HTTP is optional in ACP. Any local process can reach the port, so it needs a password |
| B. `turnoutd mcp` over stdio | ACP requires every agent to support stdio | `turnoutd` has no subcommands today. When the desktop app runs the daemon inside itself, a `turnoutd` binary may not be there. It still has to call the daemon and hold a password |
| C. MCP over the ACP connection | No port, no password; the connection itself says which chat it is | The [spec](https://agentclientprotocol.com/rfds/mcp-over-acp) is a draft. Only two adapters offer it. The Rust crate has it behind `unstable_mcp_over_acp` |

**Choose A.** Keep the tool code separate from the transport, so B (a thin stdio-to-HTTP bridge) and C can be added without touching tools.
Build B only if an agent without HTTP appears. Revisit C when it leaves draft.

### What each adapter supports
| Agent (version) | stdio | HTTP | Over ACP | Extra folders | Load / resume | Model and mode switch |
|---|---|---|---|---|---|---|
| Claude (`claude-agent-acp` 0.117.1) | **tested** | **tested** | advertised | yes | both | **tested**: `model`, `effort`, `mode` |
| Antigravity (`agy acp` 1.5.30) | **tested** | **tested** | no | yes | both | **tested**: `model`, `thought_level`, `mode` |
| opencode (2.5.1) | **tested** | **tested** | no | yes | both | **tested**: `model`, `mode` |
| Codex (`codex-acp` 2.14.1) | in README | advertised | advertised | yes | both | in its source: `model`, effort, `mode` |
| Gemini (`gemini-cli` 0.73.0) | required by ACP | advertised | no | not advertised | load only | in its source, not tried |

- "Tested" for MCP: the agent connected during `session/new`, sent our `Authorization` header or variable, and listed the tools. For switching:
  `session/set_config_option` was accepted **between** turns. ACP allows it [during a turn](https://agentclientprotocol.com/protocol/session-config-options) too; I did not test that.
- Codex and Gemini refuse `session/new` without a login. Verify both before shipping. An agent can also advertise something and
  [ignore it](https://forum.cursor.com/t/acp-agent-silently-ignores-mcpservers-in-session-new/153623), as Cursor users report.
- All three tested clients first tried MCP `2026-07-28` (stateless, `server/discover`) and then fell back to `2025-11-25` (`initialize`). **Support both.**
  `rmcp` 3.13 is the likely Rust library. I could not confirm which versions its server side speaks.

### Tool calls must be short
Codex stops a tool call after [60 s by default](https://learn.chatgpt.com/docs/extend/mcp.md). Claude expects an HTTP server to start answering within 60 s and moves
calls over two minutes [to the background](https://code.claude.com/docs/en/mcp). Limits for agy, opencode and Gemini are unknown.
**Rule: every tool answers within 45 s.** Longer work returns `pending` and an id.

### Which chat is calling
1. When an ACP session starts (`AcpManager::start`), the daemon creates a random token for that chat. It dies with the session, including on agent switch.
2. The token travels only in the HTTP header. With the three tested agents it showed up neither on a command line nor in a file in the test home.
   Never log it. `child_env.rs` already keeps `TURNOUT_*` variables away from agents; don't put it there.
3. The daemon turns the token into a chat id. **No tool takes "my chat id" as an argument.**
4. The daemon forwards the call as a new `DaemonRequest::AgentTool { block_id, call_id, tool, args }`. The Hub checks that this node holds the
   lease hold of that chat **now**. `owns_block` is too loose: it also accepts chats that finished on the node.
5. The endpoint binds to `127.0.0.1` and refuses unexpected `Origin` and `Host` headers, as [MCP requires](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http) (a web page must not reach it).

**Sandboxes** work the same: the guest's own `turnoutd` serves the endpoint inside the guest, so no network hole to the host is needed.
But agent and daemon are both root there, so the agent can read any token and even the node's identity. The sandbox node is therefore the real boundary, not
the token. The Hub must treat everything from a sandbox node as if the agent had sent it, and apply limits per node as well as per chat.

### Without the Hub
Local tools keep working: own chat, own uncommitted files, ports. Everything else answers at once: "Turnout's Hub is not reachable. Nothing was started."
Nothing is queued, because a helper that starts hours later would surprise you. Starting helpers offline is not planned.

## 2. Tools
Names are short; clients show them as `turnout` + name. Classes:
**R** read, free. **W** changes Turnout, limited, shown in the chat. **C** you confirm in Turnout, always. Local = answered by the node.

| Tool | Arguments | What it does | Uses today → missing | Class |
|---|---|---|---|---|
| `status` | – | This chat, branch, node, sandbox or not, limits left, its helpers, preview address and ports | `ports::port_env`, `proxy.rs` → assembling it | R |
| `list_branches` | `limit?` | Branches: parent, ahead/behind, uncommitted file count, which chat works there | `api/projects.rs::graph` | R |
| `list_chats` | `branch?`, `mine?` | Title, agent, state, branch | `db::blocks` | R |
| `read_chat` | `chat`, `last?` | Last answer, diff summary, state. No tool output by default | `db::events::recent`, the parts of `handoff_context` | R |
| `show_changes` | `branch`, `path?` | Commits and uncommitted diff of a branch | `code.rs` (never returns env file contents), `compare_branches` | R |
| `create_branch` | `name`, `from?` | Branch without a chat | `CreateBranchRequest` is in the contract; its Hub handler was not there yet | W |
| `start_chat` | `task`, `title`, `branch?`, `agent?`, `model?`, `where?`: `same` \| `sandbox`, `after?`: helpers | Starts a helper on a **new** branch from the caller's branch | `create_block` → `spawned_by`, limits, placement rule, model | W |
| `message_chat` | `chat`, `text` | Writes to own helper, or to the parent | `Scheduler::prompt` → "from" label | W |
| `wait_for` | `chats`, `all?` | Answers at once if done. Else waits up to 45 s, then: "end your turn, I'll wake you" | → wake-up records | W |
| `stop_chat` | `chat` | Stops own helper and everything below it | `cancel` → cascade | W |
| `take_work` | `chat` | Commits and syncs what the helper left, and returns the `turnout/<branch>` ref. The caller merges it with plain `git merge` | `CommitBranch`, `commit_leftovers` → public entry, record the merge | W |
| `request_merge` | `from`, `into`, `note?` | Preview, then a merge card for you. No card if neither is the default branch and both belong to this chat's family | `compare_branches`, `merge_branches` | C |
| `request_push` | `branch`, `open_pr?` | Card: push to origin, optionally with a pull request | `api/projects.rs::push`, `pr_action` | C |
| `ask_user` | `question`, `options?` | Question card. The answer arrives as your next message | Cards exist for permissions → free text, answer after the turn ended | W |
| `set_model` | `model?`, `effort?` | From the next turn on. Unknown name → list of valid ones | ACP `session/set_config_option` → daemon command, storage | W |
| `switch_agent` | `agent` | At turn end: same chat, other agent, with summary | `handoff` → wait for turn end, else it kills the caller mid-call | C |
| `continue_on` | `branch`, `summary` | At turn end: continuation chat on that branch (section 3) | `handoff_context`, `create_block` → link, turn-end action | W, C for the default branch |
| `report_progress` | `text`, `done?`, `total?` | One status line on the chat, replaced each time | → small field; no chat spam | W |

That is 18 tools. Phase 1 ships 8. Every tool description costs context in every chat, so keep each under about 60 words and don't grow the list without use.

Notes:
- **When to use `start_chat`.** Claude, Codex and Antigravity have subagents of their own, and those are cheaper for quick lookups. The description must say:
  use Turnout helpers for work that needs its own branch, another agent or a sandbox, or that you should be able to follow.
- **Uncommitted work does not come along.** A new branch starts at the branch tip the Hub knows. `start_chat` first syncs the parent branch
  (`sync_branch`), then answers: "3 files are not committed, the helper won't see them".
- **Mode.** The only change worth offering is to `plan`. Anything that loosens permissions is yours alone, so there is no `set_mode`.

### Not exposed
- Force unlock, removing or draining nodes, deleting projects or branches, discarding uncommitted work.
- Agent logins, config files, MCP servers, Hub settings, join tokens. Not even their names.
- Changing permissions, or answering approvals: not its own, not a helper's.
- Creating or destroying sandboxes (until phase 4, with a card). `where: sandbox` only uses an existing one.
- Other projects. Terminals or files of other chats: it has its own shell.
- A general "call the Turnout API" tool. That would undo all of the above.

## 3. Moving a chat to another branch
| Option | Works? | Problem |
|---|---|---|
| Tell the agent to `cd` | Technically | Turnout still thinks the chat is on the old branch: wrong diff, no lease on the new one, two nodes may edit it. Agents may ask about or refuse outside folders |
| Extra folders (`additionalDirectories`) | 4 of 5 agents, but only at session start, load or resume | Same lease problem. Good for **reading** a second checkout; not needed, as `show_changes` does it |
| `session/load` or `resume` with another folder | Allowed by ACP (both take `cwd`) | Whether agents find the old session under a new folder is **unconfirmed**. Old file paths stay in their memory. Not between nodes: the session files are local |
| Change the branch of the same chat, new session with summary | Yes | One chat would own two branches. Lease, diff and timeline all assume one |
| **Continuation chat on the other branch, with summary** | Yes, mostly existing code | A new session loses detail that isn't in the summary |

**Choose the last.** `continue_on` notes the wish and returns "finish your turn". At turn end the Hub creates the new chat with `continued_from`, the agent's own
summary and the existing handoff context (last 12 turns, diff summary). Same agent, model and permissions. The old chat is settled. The UI follows to the new
one and shows both as one conversation. Uncommitted work stays on the old branch, and the tool says so. Later, try `resume` first for agents where a test proves it.

## 4. Helpers: how waiting works
1. The parent calls `start_chat` one or more times. Each helper gets `<parent-branch>-<short-title>`, its own worktree and its own lease.
2. The parent may keep working. When it needs results, it calls `wait_for` and ends its turn. The Hub stores who waits for whom.
3. Its turn ends, so its lease hold is released. The UI shows "Waiting for 2 helpers" instead of "Done".
4. When the helpers finish, fail or need you, the Hub sends **one** message through `Scheduler::prompt`: per helper the state, the last answer (cut to about
   2,000 characters), the diff summary and the branch. Marked as coming from Turnout, not from you.
5. The parent calls `take_work` and merges in its own worktree. It knows the goal, so it is also the best one to resolve conflicts.

**Deadlocks**
- *Parent holds its branch, helper needs it:* can't happen, because helpers never work on the parent's branch. `start_chat` refuses a branch that another chat is using.
- *Circular waiting:* only parents may wait for helpers. `after` may name only siblings that already exist. Neither can form a circle.
- *Never use `block_dependencies` for "started by".* There, the helper would stay `blocked` until the parent completes.
- *Slots:* a waiting parent doesn't count as running, so helpers of helpers can't starve.

**Data** (next free migration number; another change may take `0006`)
- `blocks`: `spawned_by`, `root_block_id`, `depth`, `continued_from`, `sandbox_only`, `model`, `effort`.
- `chat_waits(parent, child, created_at, delivered_at)`. Delivered in one transaction, so a wake-up is sent once.
- `agent_actions(id, block_id, call_id, tool, args_json, outcome, state, created_at)`, unique on `(block_id, call_id)`. It is the audit log, stops a retried call
  from starting two helpers, and holds turn-end actions and open cards.
- `SessionPayload::UserPrompt` gets an optional `from_block`. New `Block` fields change the node protocol, so Hub, daemon and desktop must be upgraded together, as before.

**Restart and stop**
- *Hub restarts:* waits and open cards are in the database; `tick` delivers what is due.
- *Node restarts:* its working chats become `failed` (`take_interrupted`). A waiting parent is told. A parent that had ended its turn is not affected, but comes
  back with a new session. So a wake-up must carry the parent's goal and recent turns; today a resumed chat gets only the new message.
- *Node offline:* after 10 minutes the parent is told "helper unreachable", once. The helper is not restarted elsewhere.
- *You stop a parent:* its helpers stop too, deepest first. Stop then means the whole family, and the dialog names them. `cancel` has no cascade today.
- *A parent fails by itself:* helpers finish their turn, nobody is woken, and the chat shows it.

## 5. Safety
### Holes to close first
Found while reading. They exist without this feature, but helpers would make them matter.
1. **A sandbox chat's helper could land on your computer.** With no fixed node, `pick_node` takes the first online node with that agent, sandbox or not
   (`engine.rs:116`). Removing a sandbox clears the node of its chats and queues them again (`ops.rs:959`), so fixing the node once isn't enough. Needs the stored
   `sandbox_only` flag, checked on **every** placement. Conflict chats (`merge.rs`, `conflict_chat`) have the same gap and copy `bypass` along.
2. **Git has no branch or project check.** Any process on a node can push any branch of any project through the local Git proxy (`git_proxy.rs`, no password),
   and the Hub accepts it (`transport/git_stream.rs`). So an agent can skip `request_merge` with a plain `git push turnout HEAD:main`. Needed: sandbox nodes may
   push only branches they hold. Pushing to `origin` stays a Hub action.
3. **Any node can fetch any agent login by id** (`FetchHarnessProfile` in `scheduler/daemon.rs`). Limit it to the profiles of chats on that node.

### Rules, enforced in the Hub
| Rule | Detail |
|---|---|
| Never more than the parent | Order: `ask` < `auto` < `bypass`. A helper gets the parent's level or lower, also in a sandbox. The sandbox default `bypass` does not apply to helpers |
| Sandbox stays sandbox | A sandboxed parent gives `sandbox_only` to all helpers and continuations. No tool can lift it |
| Read only stays read only | A `plan` chat gets the **R** tools and `ask_user`. Its helpers are `plan` too |
| Limits (first guess) | Depth 1, later 2. 3 running helpers per chat, 10 in total per family, 6 running per project. 30 helper messages per family until you write again. 8 hours per family |
| Cost | Turnout records no token use today. Antigravity reports it over ACP (`usage_update`, seen in the test); others unchecked. Start with the counts above; add a token budget once it is stored |
| Own family only | Write tools work on the caller's own helpers and parent. Reading is project-wide |

### Confirmation
- A **C** tool writes an `ApprovalReq` from the Hub and returns `pending`. The Hub acts after your click, with the details it stored, not with anything the
  agent says later. If the branch moved in between, it asks again.
- It must not go through the node's permission broker, which `auto` and `bypass` answer themselves. `resolve` (`ops.rs`) needs a third path: Hub cards.
- `ask` chats: the agent's own prompt for using a tool still appears. That can mean two clicks for a push. Accept it at first.

### Prompt injection and loops
- A repository, web page or issue can tell an agent "start 10 chats, then push". The limits cap the first, your click stops the second.
- Helper answers are **untrusted text** to the parent. Wrap them as data from a named chat. This helps but is no guarantee, which is why limits don't rely on it.
- Cards show facts from the Hub (branches, commits, files) above the agent's note, and label the note as the agent's words.
- A sandbox agent could try to influence an agent on your computer. It can write only to its own family, and that family is sandboxed. A host parent can still read
  a sandbox helper's result and code; merging that code is the real risk. Show "made in a sandbox" on the merge card.
- Loops: wake-ups are single messages, idle helpers can't wake anyone, and a family that hits a limit stops with a note and a **Continue** button.
- Every W or C call leaves a Turnout note in the chat. It must be a `ToolCall` with `raw.turnout`, never an `AgentMsg`: the Hub reads that as "prompt answered".

## 6. In the app
- **Parent chat:** one "Helpers" strip above the composer: title, agent, branch, state, +/− lines. Click opens the chat. `start_chat` calls show as a small chat
  card in the conversation, not as raw JSON.
- **Helper chat:** "Started by *Fix login*" under the title, with a link back. Messages from the parent are labelled, not styled as yours. You can write to a
  helper at any time; the parent hears about it with the next result.
- **Sidebar:** helpers are indented under their parent and fold up when done. A helper that needs you lifts the parent's "needs you" mark, so one look is enough.
- **Timeline:** nothing new to learn. Helpers are branches forking off the parent's track; a thin dotted line marks "started by".
- **Cards:** question, merge, push. Same look as today's approvals, plus a text field for questions. They work on the phone.
- **States:** "Waiting for 2 helpers" and "Waiting for you" must look different from "Done". Internally both are `completed`, so they need a derived label.
- **Settings → Agents:** one switch, "Let agents use Turnout", and the limits. New chat: an override for this chat.

## 7. Phases
Sizes are rough, for one person including tests.

**Phase 0: close the holes (2 to 4 days).** `sandbox_only` in placement and conflict chats, Git push check for sandbox nodes, login fetch check.
Files: `hub/src/scheduler/{engine,ops,merge,daemon}.rs`, `hub/src/transport/{mod,git_stream}.rs`, a migration.
*Done when:* a chat from a removed sandbox stays queued although the host is free, and a sandbox can't push `main` while it doesn't hold it.

**Phase 1: look, delegate, get woken (7 to 10 days).** Tools: `status`, `list_branches`, `list_chats`, `read_chat`, `show_changes`, `start_chat`, `wait_for`, `stop_chat`.
Helpers run on the same node with the same agent, depth 1. Includes the endpoint, tokens, audit notes, limits, stop cascade, "Started by" and a simple helper list.
Files: new `daemon/src/runner/mcp.rs`; `runner/{acp,mod}.rs`; `protocol/src/{rpc,model,api}.rs`; new `hub/src/scheduler/agent_tools.rs`; `scheduler/{ops,daemon,mod}.rs`;
`db/blocks.rs`; a migration; web `features/blocks/BlockView.tsx`, `components/Layout.tsx`; `AGENTS.md`.
*Acceptance test*, with a scripted ACP agent that also speaks MCP, then once by hand with real Claude:
1. A chat on `feature` starts two helpers, waits, and ends its turn. Both run at the same time on their own branches.
2. The Hub is restarted while they work. Both finish. The parent is woken exactly once, with both results.
3. With three helpers running, a fourth is refused with a clear message. The token of chat A can't stop a helper of chat B.
4. A sandboxed chat does the same, and no helper ever appears on the host.
5. Stopping the parent stops both helpers.

**Phase 2: results and you (6 to 8 days).** `take_work`, `message_chat`, `request_merge`, `request_push`, `ask_user`, `report_progress`, `create_branch`. Hub cards.
Files: `scheduler/{merge,ops,agent_tools}.rs`, `api/{projects,blocks}.rs`, web `EventStream.tsx`, `MergeDialog.tsx`.
*Done when:* a helper's uncommitted work ends up merged in the parent's branch, and `request_push` from a `bypass` chat waits for a click. (A host agent with
your Git login can still run `git push` itself, see decision 5.)

**Phase 3: switch (5 to 7 days).** `set_model`, `switch_agent`, `continue_on`; agent and model choice for helpers; model picker in the composer, which is useful by itself.
Files: `runner/acp.rs`, `rpc.rs`, `scheduler/ops.rs`, web `ChatComposer.tsx`, `BlockView.tsx`.
*Done when:* the next turn runs on the chosen model with Claude, Codex, Antigravity and opencode, and a chat continues on another branch knowing its goal.

**Phase 4: further away (5 to 8 days, only if phases 1 to 3 get used).** `where: sandbox` from a host chat, creating a sandbox with a card, depth 2, token budgets,
stdio bridge or MCP over ACP if needed. Sandboxes currently contain only the Claude agent, so other agents there depend on `docs/Environments.md`.

## 8. Not confirmed
- Codex and Gemini really connecting to an HTTP server from `session/new` (no login here).
- Actual tool **calls** and their time limits in agy, opencode and Gemini. The test ended at listing tools.
- Changing the model in the middle of a turn. Resuming a session from another folder.
- Which MCP versions the `rmcp` server supports. Test it first in phase 1; it decides between using it and writing a small handler.
- Whether MCP's own question feature (elicitation) reaches Turnout through the adapters. Claude, agy and opencode advertise it. `ask_user` doesn't depend on it.

## 9. Decisions for you
1. **On by default?** *Recommended: on for new chats, with the limits above and one switch in Settings.* Off by default means nobody finds it.
2. **May helpers start without asking you?** *Recommended: yes, within the limits. In `ask` chats, the agent's normal prompt applies.* A click per helper defeats the purpose.
3. **May a parent merge its own helpers without a click?** *Recommended: yes, into its own branch. Never into the default branch, never to origin.*
4. **Does moving to another branch create a continuation chat?** *Recommended: yes.* The alternative, one chat spanning branches, touches leases, diffs and the timeline.
5. **How strict on your own computer?** An agent there can get around the rules, since it runs as you. *Recommended: accept that, say so in Settings, and use sandboxes
   when it matters.* Real separation would need a separate system user per agent.
6. **Does Stop on a parent stop its helpers?** *Recommended: yes, always; the dialog lists them.* Otherwise hidden work keeps costing money.
