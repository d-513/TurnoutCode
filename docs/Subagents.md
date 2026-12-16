# Subagents: agents that start and talk to other agents

Research and proposal, 16 December 2026. Built so far: showing and stopping the harnesses' native subagents (see "What Turnout does today" and UI → "Native subagents"); everything else here is a proposal. It replaces the subagent parts of `docs/Turnout_MCP.md` (§2 `start_chat`…`take_work`,
§4, §6), which were written before ACP shipped subagent sessions and before the adapters shipped mid-turn steering.
**[unverified]** marks claims I could not check against a source or the code.

## TL;DR

1. **Two kinds of subagent, kept apart.** *Native* ones (Claude's Agent/Task, Codex's `spawn_agent`) stay inside their harness: cheap, same model, for lookups.
   Turnout only **shows** them (ACP `subagent_update`, now in v1) and can stop them. *Turnout helpers* are real chats: any agent, any node, their own branch.
2. **Helpers are chats with a parent.** One Hub table (`helpers`) and a mailbox. No new kind of chat; everything chats can do (move, rewind, check, reconcile) still works.
3. **Shapes worth building, in order:** a read-only *second opinion* from another harness; a *clean-context reviewer* (Tasks already do this); *fan-out on separate
   branches* with a check that decides. Not: peers editing one branch together. That is the pattern that fails in every writeup below.
4. **Never block in a tool call.** `spawn` returns at once; `wait` holds ≤ 45 s, then the parent ends its turn and is woken with the results.
5. **Messages go into running turns** through the adapters' `_session/steering` (Claude, Codex) between tool calls; else they wait for the turn end, as user messages do now.
6. **Hard limits in the Hub:** depth 1 (2 opt-in), ≤ 3 running per parent, ≤ 8 per family, a cap on agent-started turns until the user writes again, permissions never above
   the parent, `sandbox_only` inherited, merges into the default branch and pushes stay the user's.
7. **Smallest useful step** (≈ 1 week): show native subagents; `spawn` + `wait` + `read` + `stop` + automatic report to the parent; same-node, depth 1.

## What ACP gives us

| Fact | Source |
|---|---|
| **Subagent sessions are in ACP v1.** RFD "Subagent sessions" went Preview 13 Nov, Completed 20 Nov 2026. In our crate (`agent-client-protocol-schema` 1.24.0, used by `agent-client-protocol` 5.8) `ClientCapabilities.subagents`, `SessionUpdate::SubagentUpdate`, `SessionMessage(Chunk)` and `ToolCallContent::Session` are **not** feature-gated | [rfds/updates](https://agentclientprotocol.com/rfds/updates), [protocol/v1/subagents](https://agentclientprotocol.com/protocol/v1/subagents), `~/.cargo/registry/.../agent-client-protocol-schema-1.24.0/src/v1/client.rs` |
| Opt-in: client sends `subagents: {}` at `initialize`; the agent then announces each child with `subagent_update` on its parent (title, description, `state`: `running`/`requires_action`/`idle`+`stopReason`/`unknown`, `cwd`, `additionalDirectories`, `capabilities.cancel`). Any depth, one parent each. Child events arrive on the same connection | same |
| `idle` is **not** terminal: a child is reusable. There is no "done" in the protocol | same |
| **The client cannot prompt a child.** Only `session/cancel` (if `capabilities.cancel`) and answering the child's permission/elicitation requests. `prompt`, `load`, `resume`, `close`, `set_mode`, `set_config_option` on a child are refused | same |
| Inter-session messages (`session_message`, sender/recipient session + message ids) are *reported* by the agent, who delivers them itself; the client only sees both views | [prompt-turn#session-directed-messages](https://agentclientprotocol.com/protocol/v1/prompt-turn) |
| Tool calls can reference a child: content `{type:"session", sessionId}` | `src/v1/tool_call.rs` `SessionReference` |
| **Agent-to-agent across harnesses is not in ACP.** Children are always the same agent process; no RFD lets one agent address another agent's session | RFD index; nothing found **[unverified that none is in draft]** |
| `session/fork` (RFD Draft since Nov 2025) and session cursors (Draft, Nov 2026) are `unstable_*` features of the crate. Turnout already uses fork at a cursor in `runner/memory.rs` | `Cargo.toml` of the schema crate |
| **Mid-turn steering:** `_session/steering {sessionId, prompt}` → `injected` \| `startedNewTurn` \| `promptRequired`; advertised as `InitializeResponse._meta.steering.supported`. Shipped by claude-agent-acp (v1) and codex-acp. Claude takes it "at its next tool boundary" (priority `next`), or `later` while a permission/question is open. Standardisation: ACP PR #1261 **[unverified, PR not found]**. In ACP v2 (Preview) a plain `session/prompt` during a turn steers, per codex-acp | `claude-agent-acp/src/v1/steering.ts`, `src/steering-priority.ts`; [codex-acp docs/steering.md](https://github.com/agentclientprotocol/codex-acp/blob/main/docs/steering.md) |
| claude-agent-acp exposes Agent/Task subagents, forked skills and `SendMessage` resumes as child sessions; `isolation: "worktree"` children report their `cwd`; per-child cancel via `Query.stopTask`; background children outlive the parent's turn and keep sending updates after the prompt response; replayed on load | [docs/subagent-sessions.md](https://github.com/agentclientprotocol/claude-agent-acp/blob/main/docs/subagent-sessions.md) |
| codex-acp does the same for Codex threads (`spawnAgent`, `sendInput`, `followupTask`), reading Codex's rollout for messages; cancel only while the child's turn is interruptible | [codex-acp docs/subagent-sessions.md](https://github.com/agentclientprotocol/codex-acp/blob/main/docs/subagent-sessions.md) |
| opencode and Antigravity: subagents over ACP **[unverified]** | – |

**What Turnout does today:** it advertises `subagents` (`runner/acp.rs::init_params`) and shows each child as a nested entry (see UI → Native subagents). Checked
against the adapters' sources: both send `subagent_update` before any child traffic, with the parent's `title`/`description` (Codex: `description` is the role, never the
task), `capabilities.cancel` while the child can be stopped and `state` (`running`, `requires_action`, `idle` + `stopReason`, with the SDK's error text on failure).
Messages are whole `session_message`s, no chunks. For Claude the Agent/Task call is not shown at all: its prompt is the parent→child message (id = the launch's tool use
id), the foreground child's answer the child→parent one. Background children outlive the parent's turn and keep sending. A child that is still working when Claude
Code starts a new conversation (`/clear`) is `unknown` and can no longer be stopped. `runner/stream.rs::raw_message` still drops raw SDK messages with a `parent_tool_use_id`.
It does not use `_session/steering`: a message written during a turn waits at the Hub (`blocks.delivered_seq`).

## Frontier: what works, what doesn't

**Proven (with evidence):**
- *Parallel read-only work, one writer.* Anthropic's research system: Opus lead + Sonnet subagents beat single Opus by 90.2 % on their research eval; tokens explain ~80 %
  of variance; ~15× chat tokens; "poor fit" for "most coding tasks" with shared context and dependencies. Lessons: brief each subagent with objective, output format,
  tools, boundaries; scale effort by rule (they once spawned 50 for a simple query); write outputs to files and pass references, not text through the lead.
  ([Anthropic](https://www.anthropic.com/engineering/multi-agent-research-system))
- *Clean-context reviewer + coder.* Cognition (Apr 2026, follow-up to [Don't Build Multi-Agents](https://cognition.ai/blog/dont-build-multi-agents)): "writes stay
  single-threaded"; Devin Review finds ~2 bugs/PR, ~58 % severe; the reviewer works best **without** the coder's context; the coder must filter findings against the
  user's instructions or they loop. ([Cognition](https://cognition.com/blog/multi-agents-working))
- *Cross-model "smart friend".* Same post: Claude ⇄ GPT consultation "produced real gains in the trickiest scenarios"; giving the friend a **fork of the full context** is
  the 80/20; fails when the primary is the weaker model (it doesn't know when to ask). Amp's Oracle (GPT as advisor to a Claude main agent) is the same pattern
  ([Amp](https://ampcode.com/news/oracle)).
- *Manager/worker with a verifier.* Cursor's long-running runs: flat peers with locks stalled and avoided hard work; planners → workers (who don't talk to each other) → a
  judge, with periodic fresh starts, worked; an integrator role was a bottleneck, workers resolved their own conflicts ([Cursor](https://cursor.com/blog/scaling-agents)).
  Anthropic's C compiler: 16 parallel Claudes, ~2,000 sessions, tests + GCC as oracle, lock files in git ([Anthropic](https://www.anthropic.com/engineering/building-c-compiler)).
  Cognition's caveat: these succeed because success is mechanically checkable; most software isn't.
- *Map-reduce-and-manage* is live in Devin (manager Devin, child Devins via an internal MCP). Problems they had to fix: over-prescriptive managers, children assuming shared
  state, **no default upward communication from children** (Cognition, above).

**What the harnesses ship (Dec 2026):** Claude Code: subagents (background by default, forks of the conversation, `isolation: worktree`, nesting to depth 3, ≥ 20
concurrent, `SendMessage` resumes, `SubagentHandback`) ([docs](https://code.claude.com/docs/en/sub-agents)); *agent teams*, still experimental: lead + teammates, file
mailboxes, shared task list with file-lock claiming, idle notification carries the final answer, no nested teams, teammates inherit the lead's permission mode, 3–5
teammates advised, "start with research and review" ([docs](https://code.claude.com/docs/en/agent-teams)); *cross-session messaging*: delivered **between tool calls**
during a turn, starts a turn when idle, never counts as user consent, loops throttled (dedupe, ≤ 50 queued, pause "keeps answering other sessions") but slow loops can run
thousands of rounds ([docs](https://code.claude.com/docs/en/cross-session-messaging)). Codex: subagents on by default, spawned only when asked, inherit sandbox and approvals
(can't be loosened per agent), `agents.max_concurrent_threads_per_session`, results returned as summaries ([docs](https://learn.chatgpt.com/docs/agent-configuration/subagents)).
OpenAI Agents SDK separates *handoffs* (control moves) from *agents as tools* (control stays) ([docs](https://openai.github.io/openai-agents-python/handoffs/)).
Amp replaced compaction with *handoff* to a new thread with a generated brief ([Amp](https://ampcode.com/news/ask-to-handoff)).

**Unproven or hype:** parallel writers on shared code (conflicting implicit decisions: Cognition, Claude's own docs "avoid file conflicts"); free-form agent networks
("mostly a distraction"); peer-to-peer debate beyond research/review; A2A for coding agents (v1.0 in 2026, 150+ orgs, enterprise task delegation between vendors, no coding-agent
evidence; [LF](https://www.linuxfoundation.org/press/a2a-protocol-surpasses-150-organizations-lands-in-major-cloud-platforms-and-sees-enterprise-production-use-in-first-year)).
Failure taxonomy to design against: MAST, 14 modes in 3 groups: specification/design, inter-agent misalignment (ignored input, withheld information, derailment),
verification (premature termination, no or wrong checks) ([arXiv 2503.13657](https://arxiv.org/abs/2503.13657)).

**Consequences for Turnout:** one writer per branch; helpers that write get their own branch and a check; communication upward is automatic, not optional; briefs are
explicit; an advisor of another vendor is the most distinctive thing Turnout can offer, because no harness can do it alone and Turnout owns the transcript.

## Design for Turnout

### What exists to build on

| Piece | Where | Used for |
|---|---|---|
| Per-chat MCP server with a token per chat | `daemon/src/runner/tools.rs` (`status`, `open_branch`, `close_branch`, `switch_branch`, `move_to_node`, `ask`, `verdict`, `show`) | the new tools, routed as `DaemonRequest`s |
| Chats on any node, placement, sandbox rules | `scheduler/engine.rs::pick_node`, `blocks.sandbox_only` | placing helpers |
| Hidden reviewer chats, `reviewer_for` (another installed, logged-in agent) | `scheduler/tasks.rs`, `reviews` table | model for `role: reviewer`, picking "another agent" |
| Read-only by permission (plan mode, refused edits, folder reset) | `acp.rs::refusal`, `runner/readonly.rs` | advisors on the parent's branch |
| Catch-up transcripts, budgeted, pins in full | `scheduler/transcript.rs`, `DaemonRequest::CatchUp` | `context: fork` for any harness |
| Branch from current tip with a copy of uncommitted work | `scheduler/moves.rs::branch_off` | helper branches |
| Merging, conflicts → Reconcile step, keep up to date | `scheduler/merge.rs`, `reconciles`, `branch_follows` | bringing results back |
| Messages recorded at the Hub, delivered with `StartBlock` | `scheduler/conversation.rs` (`delivered_seq`, `turn`) | mailbox delivery at turn end |
| Artifacts folder shared by all chats of a project | `artifacts.rs`, `$TURNOUT_ARTIFACTS` | reports by reference (Anthropic's "filesystem outputs") |

### Tool surface (added to `tools.rs`; descriptions ≤ 60 words each)

| Tool | Args | Returns / does |
|---|---|---|
| `spawn` | `task` (the brief), `title`, `agent?` (`claude_code`\|`codex`\|`opencode`\|…\|`other` = another vendor than mine), `model?`, `effort?`, `role`: `worker`\|`advisor`\|`reviewer`, `branch?`: `new` (default for worker) \| `mine` (advisor/reviewer, read-only), `uncommitted?`: bool (copy mine along), `context`: `brief`\|`fork`, `node?`: `same`\|`sandbox`\|name, `step?` | `{chat, branch, node, state}` at once. Refusals say which limit |
| `wait` | `chats?` (default: all my helpers), `any?` | Results of finished ones immediately; else waits ≤ 45 s, then "End your turn; you will be woken when they report." |
| `message` | `to`: chat \| `parent` \| `helpers` \| `family`, `text` | `delivered` (steered into a running turn) \| `started` (woke an idle chat) \| `queued` |
| `read` | `chat`, `full?` | State, report (or last answer, ≤ 2,000 chars), diff stat, branch, artifacts it wrote. `full` = transcript via `transcript.rs` budget |
| `stop` | `chat` | Stops it and its helpers. Own family only |
| `report` | `text`, `artifacts?` | Helpers only: the result for the parent (like Claude's `SubagentHandback`). Without it, the last agent message of the turn is the report |
| `collect` | `chat` | Commits the helper's leftovers (`HubRequest::CommitBranch`), returns `turnout/<branch>` + diff stat; the parent then `git merge`s in its own folder (it knows the goal, so it resolves conflicts best; Cursor's finding). Or the user uses Bring together |

`status` gains the family: parent, helpers with state, limits left. Not exposed: changing a helper's permissions, answering its approvals or `ask`/credential
requests, merging into the default branch, pushing, deleting branches.

**When to use which (goes into the `spawn` description):** native subagents for quick lookups in this harness; `spawn` for another vendor, another node or
sandbox, its own branch, or work the user should be able to follow and steer.

### Data model (one migration)

```sql
CREATE TABLE helpers (            -- a chat started by another chat
  block_id   TEXT PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
  parent     TEXT NOT NULL REFERENCES blocks(id) ON DELETE CASCADE,
  root       TEXT NOT NULL,       -- family id = the user's chat at the top
  depth      INTEGER NOT NULL,
  role       TEXT NOT NULL,       -- worker | advisor | reviewer
  shared     INTEGER NOT NULL,    -- 1 = works read-only on the parent's branch
  spawn_call TEXT NOT NULL,       -- (parent, MCP call id) unique: a retried call starts one helper
  reported_at INTEGER, collected_at INTEGER,
  UNIQUE (parent, spawn_call));
CREATE TABLE mailbox (            -- agent-to-agent and Turnout's reports; user messages stay session events
  id TEXT PRIMARY KEY, root TEXT NOT NULL, from_block TEXT, to_block TEXT NOT NULL,
  kind TEXT NOT NULL,             -- message | report | notice
  text TEXT NOT NULL, created_at INTEGER NOT NULL,
  delivered_at INTEGER, delivered_as TEXT);   -- steered | turn | dropped
CREATE TABLE helper_waits (parent TEXT, child TEXT, any_of INTEGER, created_at INTEGER, fired_at INTEGER,
  PRIMARY KEY (parent, child));
CREATE TABLE families (root TEXT PRIMARY KEY, agent_turns INTEGER NOT NULL DEFAULT 0, paused TEXT,
  limits TEXT);                   -- JSON overrides of the defaults below
```

`SessionPayload::AgentMessage { from: BlockId, to: BlockId, text, kind }`, recorded in **both** chats (ACP's two views); a new `turn` like a `UserPrompt`, but
`model::in_order` and `transcript.rs` label it as another chat's words. `Block.parent` / `Block.helpers` (counts by state) for the UI. Hidden reviewers (`reviews`) can
later become `helpers` rows with `role = reviewer`; not needed for step 1.

### Messaging semantics

- **Mailbox at the Hub, ordered per sender→recipient, delivered once** (`delivered_at` set in the transaction that records the event). Hub restarts lose nothing.
- **Recipient idle:** the message starts a turn (same path as `Scheduler::prompt`, with `from`).
- **Recipient working:** if its adapter advertised `_meta.steering.supported`, the node sends `_session/steering` (`HubRequest::Steer`, new): Claude/Codex take it at the
  next tool boundary, never cancelling an open permission or question. `startedNewTurn` / `promptRequired` → fall back to turn-end delivery. Agents without steering
  (opencode, agy **[unverified]**) get it at turn end, as user messages do today.
- **Reports go up automatically** when a helper's turn ends (Cognition: children don't report on their own): `kind: report` with state, report text (≤ 2,000 chars),
  diff stat, branch; the full text stays in the helper's chat (`read`). A parent that is working gets a one-line notice steered in; the report waits for its next turn,
  so a busy parent isn't flooded. Several reports that are due together are one message.
- **Broadcast** (`family`, `helpers`) fans out to each recipient; no reply-all. Siblings may message each other only within one family.
- **Trust:** an agent's message is data from a named chat, never the user. It cannot answer approvals, questions or credential requests, and cannot change permissions (as
  Claude Code's cross-session rule). The user can write to any helper; the parent is told with its next report.

### Lifecycle

`spawn` → queued (lease) → running → **reported** (turn ended; `idle` is not terminal, a message wakes it) → `needs you` / `failed` / `stopped`. `wait` records
`helper_waits`; when all (or any) fire, the parent gets **one** wake-up. Parent stopped by the user → helpers stopped, deepest first (the dialog names them). Parent
fails → helpers finish their turn, nobody is woken. Parent moves node → helpers stay. Node of a helper offline 10 min → parent told once. Helper idle and collected →
settled; its branch goes through normal clean-up. Rewind of the parent message that spawned a helper: stop that helper, keep its branch **[decision needed]**.

### Context passing

- `context: brief` (default): only the `task`, written by the parent. The description demands objective, output, boundaries, files (Anthropic's lesson). Plus
  `AGENT_NOTE`, the repo's instructions and the plan artifact if one is named.
- `context: fork`: the helper's first catch-up is the parent's transcript up to now (`transcript.rs`, budgeted, pins in full) + the brief. Works across harnesses because
  the Hub owns the conversation. Use for advisors (Cognition's 80/20); never for reviewers (clean context finds more).
- Results by reference: big outputs go to artifacts (`reports/<title>.md`), the report names the path.

### Isolation and merging

- **worker:** new branch `<parent-branch>-<slug>` from the parent's tip, optionally with its uncommitted work (`branch_off`). One writer per branch, always.
- **advisor / reviewer:** the parent's branch, read-only by permission (`readonly.rs`, Review step, plan mode); may run while the parent works, in the same folder.
- Back: `collect` + `git merge` by the parent, or Bring together by the user; conflicts become a Reconcile step as today. Long workers can follow the parent's branch
  (`branch_follows`). Merging into the default branch and pushing stay user actions (existing `merge_blocker` and push paths).

### Guardrails (Hub-enforced; defaults, changeable in Settings → Agents)

| Risk | Rule |
|---|---|
| Runaway spawning | depth 1 (2 opt-in); ≤ 3 running helpers per chat, ≤ 8 helpers per family alive; ≤ 6 running agent chats per project; refusals tell the agent not to retry |
| Echo loops, ping-pong | ≤ 20 agent-started turns per family since the user last wrote, then the family **pauses** (Needs you, "Continue"); identical message to the same chat within 60 s dropped; ≤ 50 queued per recipient |
| Deadlock | Only parents wait on helpers; workers never share the parent's branch; a waiting parent holds no lease. No cycles possible |
| Cascading failure | A failed helper reports `failed` + its last note; the parent decides. No automatic respawn |
| Privilege | Access never above the parent (`ask < auto < full`); `sandbox_only` inherited; a sandboxed family can't message outside itself |
| Cost | Turn and wall-clock caps per family first; tokens once stored (`usage_update` / `unstable_end_turn_token_usage` exist **[which adapters send them: unverified]**) |
| Prompt injection | Helper text is labelled data; limits don't depend on the model obeying |

### UI

- Parent chat: a **Helpers** line above the composer (title, agent logo, state shape, branch, ±lines); `spawn` and reports shown as compact entries on the track, not JSON.
- Helper chat: "Started by *X*" under the title; messages from agents labelled with the sender, not styled as the user's.
- Sidebar: helpers indented under their parent, folded when settled; a helper's Needs you lifts the parent's.
- Timeline: helper branches fork off the parent's lane; nothing new to learn.
- **Native subagents** (built): `stream.rs` keeps child events with their child session id; the chat shows each child as a collapsible nested track with its state and a
  Stop (`session/cancel` on the child). Not resumable, not promptable (ACP forbids it). Catch-up transcripts carry one line per child with its result, no traffic.
  Not built: the launching tool call is not linked to the child (the adapters hide it); `unknown` children after `/clear` show "State unknown".
- Family controls: Stop all, Pause/Continue, limits left.

### Phases

1. **See and delegate** (≈ 1 week): native subagent display; `spawn` (same node, role worker/advisor, `brief`), `wait`, `read`, `stop`, automatic reports, limits,
   stop cascade, `helpers` + `helper_waits`. Acceptance: Claude spawns a Codex advisor and a Claude worker, ends its turn, Hub restarts, parent woken once with both.
2. **Talk** (≈ 1 week): `mailbox`, `message`, steering delivery, `report`, family pause. Acceptance: a message reaches a working Codex chat before its turn ends.
3. **Bring back** (≈ 4 days): `collect`, `context: fork`, other nodes and sandboxes, reviewer as a helper.

## Open questions

- Does `_session/steering` land mid-turn reliably with both adapters at the same versions we run? Does opencode or agy have an equivalent? (Test with a scripted turn.)
- Should user messages also steer running turns? Today they wait so they can be edited (`delivered_seq`); steering would trade that away.
- Rewinding a parent message that spawned helpers: stop, keep, or ask?
- Do agents pick `spawn` sensibly with ≤ 60-word descriptions? Anthropic cut task time 40 % by rewriting tool descriptions; plan an eval of ~20 prompts.
- Should Tasks, Try N× and hidden reviewers be rebuilt on `helpers`? Less code, but they work now.
- Token accounting per family needs usage from every adapter; none is stored today.
- A2A as an outward interface (other systems delegating into Turnout): no demand yet.

## Sources

- ACP: [subagents](https://agentclientprotocol.com/protocol/v1/subagents) · [prompt turn](https://agentclientprotocol.com/protocol/v1/prompt-turn) ·
  [RFD updates](https://agentclientprotocol.com/rfds/updates) · [v2 prompt RFD](https://agentclientprotocol.com/rfds/v2/prompt) · crate source
  `~/.cargo/registry/src/*/agent-client-protocol-schema-1.24.0/src/v1/{client,tool_call}.rs`
- Adapters: [claude-agent-acp](https://github.com/agentclientprotocol/claude-agent-acp) (`docs/subagent-sessions.md`, `src/v1/steering.ts`, commit 4443eb4) ·
  [codex-acp](https://github.com/agentclientprotocol/codex-acp) (`docs/subagent-sessions.md`, `docs/steering.md`, commit 1e3de7b)
- Claude Code: [subagents](https://code.claude.com/docs/en/sub-agents) · [agent teams](https://code.claude.com/docs/en/agent-teams) ·
  [cross-session messaging](https://code.claude.com/docs/en/cross-session-messaging)
- Codex: [subagents](https://learn.chatgpt.com/docs/agent-configuration/subagents)
- Anthropic: [multi-agent research system](https://www.anthropic.com/engineering/multi-agent-research-system) ·
  [C compiler with parallel Claudes](https://www.anthropic.com/engineering/building-c-compiler)
- Cognition: [Don't build multi-agents](https://cognition.ai/blog/dont-build-multi-agents) · [Multi-agents: what's actually working](https://cognition.com/blog/multi-agents-working)
- Cursor: [Scaling long-running autonomous coding](https://cursor.com/blog/scaling-agents)
- Amp: [Oracle](https://ampcode.com/news/oracle) · [Handoff](https://ampcode.com/news/ask-to-handoff)
- OpenAI Agents SDK: [handoffs](https://openai.github.io/openai-agents-python/handoffs/)
- A2A: [Linux Foundation, 2026](https://www.linuxfoundation.org/press/a2a-protocol-surpasses-150-organizations-lands-in-major-cloud-platforms-and-sees-enterprise-production-use-in-first-year)
- MAST: [Why do multi-agent LLM systems fail?](https://arxiv.org/abs/2503.13657)
- Not consulted directly: Devin's manager docs, OpenHands delegation, LangGraph, Cursor background agents, Zed's agent panel UI (only through the ACP spec it implements).
