# A plain chat, with steps when you want them

Plan, 15 December 2026, rewritten after your answers to the version of 14 December. Built 15 December 2026: questions (1), the check after a turn (2), the commit button (3, without "split into commits"), steps instead of
kinds with Plan, Build and Review on `plans/*.md` (4). Decided: Build keeps the access the user set; plans always go to `plans/`. Also built: tasks with rounds and a limit (5), the reviewer (6), Bring together and keep up to date with Reconcile as a step (7), Try N× (8).
Also built: reviewers read-only by permission, task rounds on the timeline, "Split into N commits".
Changed 18 December 2026: **a step is data, not pasted text** (see "Steps as data" below).

## Short version
**The plain chat is the default and stays exactly as it is**: you write, the agent answers and changes code, with the access you chose. No kind to
pick, nothing to set up. Most messages are like that.

**Steps are extras you add to a single message** when you want more: *Plan*, *Build*, *Review*, *Commit*, *Reconcile*. A step is a prepared
instruction, a rule for when it is done, and a result Turnout understands. When it is over, the chat is a plain chat again.

- **Plan may ask you questions** and waits for the answers. It changes no code and ends with a plan.
- **Build runs through.** It doesn't stop to ask; what it would have asked becomes a list in the plan.
- **Plans are artifacts** (`plans/*.md`, being built): Plan writes one, Build carries it out and ticks it off, Review judges against it.
- **A task is a Build with a goal, a check and a limit.** Turnout keeps the agent at it until the check passes or it needs you.

## Decided (15 December 2026)
- The plain chat is the default. Steps are layered on it, never instead of it.
- The word is **step**.
- Plan can ask and wait. Build goes through.
- The reviewer is another agent than the worker when one is logged in.
- A task commits after each green round, on its own branch.

## What the kinds really do today
| Kind | In the code |
|---|---|
| `chat` | Nothing special |
| `task` | Nothing special. The same as a chat, with another word in the header |
| `plan` | Sets `plan_mode`, which puts the agent into its own plan mode. Afterwards: "Approve and continue" (sends one fixed sentence) or "Split into branch steps", which collects `- [ ]` lines from *every* agent message of the chat |
| `merge` | The only one with real logic: stays on its branch, ends waiting for you, and approving finishes the merge |

You choose it when creating the chat and can't change it, which is exactly the wrong moment. And an agent can't ask you anything: Claude's own
question tool is switched off, because Turnout doesn't tell it that it can show questions (see Plan below).

## The plain chat
Nothing changes for it, and it is what you get when you choose nothing:
- One composer, no kind selector. The access (Auto, Full, Ask), the agent and the effort stay where they are.
- The agent may ask in its answer, as today; your reply is the answer. A real question card (below) is open to every message, not only to Plan.
- On the track, a plain message is a plain message. Steps are labelled stretches in between, so a long chat reads as
  *talk → Plan → talk → Build → Review → talk*.

**In the composer** a step is one quiet choice left of the text, normally empty: *Plan · Build · Review · …* (or type `/plan`). It applies to this
message only and is gone after sending. Commit and Reconcile also have their own buttons where they belong (below). What the step works from is one line
above the text; the text itself stays the user's own words (see "Steps as data").

## Steps
| Step | Told to the agent | Reads | Asks you | Done when | Then |
|---|---|---|---|---|---|
| **Plan** | Look, ask what you need, write a plan; change no code | the conversation, attached files | Yes, and waits | a plan in `plans/` | you read, edit, comment; *Build this* |
| **Build** | Carry out the plan, tick off its points | the plan | No | all points ticked, the check passes | *Review*, or done |
| **Review** | Judge the changes against goal and plan; change nothing | diff, plan, check output | No | a verdict: *good*, or a list of problems | problems go back to Build |
| **Commit** | – (see below) | uncommitted changes | – | committed | – |
| **Reconcile** | Finish the merge, keep both intentions | both sides, conflicts | Only when both sides can't be kept | merge complete, no markers, checks pass | merged |

Each is a short brief plus a little logic in the Hub, not a framework. The brief is not put into your message: the Hub writes it from the step and
its inputs, and the message shows it closed ("What the agent was told"). Own steps (`.turnout/steps/*.md` in the repo: instruction, what it reads, when it
is done) would be more briefs in the same place; not built.

### Steps as data (built 18 December 2026)
The first version put a canned paragraph into the text box, which felt pasted. Now:
- **Inputs, not prose.** A step carries `StepInput {plan, base, problems}`. Plan: the text is the goal (or, with no text, what the chat has been about).
  Build: which plan (default the newest one the chat wrote, else the branch's; any plan in `plans/`; or none = what was agreed), shown with its progress
  "3/7 done"; the text is optional extra direction, an empty Build sends. Review: against which plan, since which branch (default where the branch started).
  **Fix**: a Build whose input is the problems of a review, sent word for word.
- **One place for the briefs**: Hub `scheduler/steps.rs`. It checks the input (the plan goes along as an attachment), writes the brief and records it as
  its own event right after the message (`StepBrief`); the agent gets brief, then your words. Task rounds, reviewers and merges write their own text and
  get no brief.
- **Steps lead into each other.** When a step's turn is over its result is on the track: a plan (title, points, Open) with *Build this plan*; a build
  ("3 of 7 points done", under Turnout's check) with *Review*; a review's problems with *Fix these*. The empty message bar offers the same move as one quiet line; one
  click chooses the step with its inputs filled, typing leaves it be.

### Plans are artifacts (being built)
This round adds one synced artifacts folder per project, which agents are told about in their prompt, an Artifacts tab, plans as their own type
(`plans/*.md`, with progress from their checklist and a *Build this* button), and a file picker in the composer that attaches a file from disk or
from the artifacts. The steps use exactly that:
- **Plan** writes `plans/<short-name>.md`: goal, decisions, open questions, and the work as `- [ ]` points.
- **Build** works from a plan chosen on the step's line (the Hub attaches it). *Build this* on a plan is the composer with Build chosen and that plan,
  in this chat or a new one.
- **Progress** is the plan's checklist, so the Artifacts tab and the chat show the same "7 of 9".
- **Split into branches** works on the plan's points instead of on every message: choose points, each becomes a chat on its own branch, or all in one.

### Plan: asks, and waits
The agent's own plan mode is switched on for the step (read-only) and off again after it. Questions reach you in the first of three ways that the
agent supports:

| Way | Agents | How |
|---|---|---|
| **The agent's own question tool, over ACP** | Claude Code: its `AskUserQuestion` reaches a client as an ACP form elicitation (`elicitation/create`). Others: check what their adapter sends | Turnout says at `initialize` that it shows forms and links (`elicitation.form`, `.url`), so claude-agent-acp turns the tool on (checked in 0.117.1). opencode asks the same way. MCP servers' own questions arrive the same way. **Built** |
| **Turnout's `ask` tool** | Agents without their own way (Codex, Antigravity: `runner/questions.rs::asks_by_itself`) | `ask(questions)`: each with options, one or several to pick, or free text. The tool call returns the answers. **Built** |
| **Plain text** | Everyone | A Plan turn that ends with questions and no plan is shown as *Needs you*; your reply is the answer |

**In the chat** a question is a `Gate`, like an approval: the questions with their options as buttons, *Other* for your own words, one *Answer*
for all of them. The chat shows *Needs you*, on the phone too. While it is open you can still write a normal message instead; that cancels the
question and the agent gets your message.

**Waiting.** An ACP question waits as long as a permission card does today. A tool call may be given up by the agent after its own time limit,
so `ask` returns after ten minutes with "no answer yet, end your turn", the Gate stays, and your later answer goes out as the next message.

Claude's *plan ready* (`ExitPlanMode`) brings its plan along. In a Plan step Turnout saves that as the plan in `plans/` and answers it itself with
"keep planning", so the step ends with the plan instead of a card that starts coding.

### Build: runs through
Build is for when you aren't watching. Nothing in it waits for you:
- **Approvals.** A chat on *Ask* is raised to *Auto* for the step, which the step says when it starts. What must stay guarded is guarded by what
  the agent can reach (credentials with *ask*, protected branches), not by stopping the work.
- **Questions.** The `ask` tool isn't offered and an ACP question is answered by Turnout: "decide yourself and write the decision under *Decisions*
  in the plan". You read them afterwards in one place.
- **Credentials with *ask*** ([Credentials.md](Credentials.md)): the request goes to you as a card, but the agent isn't held. It goes on with what
  it can, and the result says "waiting for: Cloudflare production".
- **The agent stops early** (turn over, points left, no error): Turnout says "continue with the open points", up to the limit.

## Task, made useful
A task is a Build step that doesn't stop at "I'm done":
```text
Goal      Login with passkeys
Done when ✓ make test passes                    ← Turnout runs it
          ✓ a reviewer agrees                   ← another agent, optional
Limit     3 rounds · then ask me
```
1. A task works on its own branch, made for it.
2. The agent works. When its turn ends, **Turnout itself** runs `check_cmd`. Agents say "all tests pass" too easily for their word to count.
3. Red: the output goes back, next round. Green: Turnout commits the round (decided), then the reviewer starts, if you want one. Each round is a
   commit, so going back to one is ordinary Git.
4. **The reviewer** is a fresh session of *another* agent if one is logged in (decided), else of the same one. It sees goal, plan, diff and check
   output but not the conversation, so it can't be talked into anything. It runs read-only on the same folder while the worker is idle, and answers
   through a Turnout tool: `verdict(ok, problems[])`.
5. Problems go back to the worker word for word. The same problem twice, or the limit: **Needs you**, with what is still open.
6. Done: a short report as an artifact next to the plan, and the branch is ready to merge.

Check always if the repo has one; reviewer when you ask, because it roughly doubles the cost.

**Parallel attempts** fit here: *Try 3×* starts the same step on three new branches, possibly with three agents. The reviewer compares, you keep one,
the others' branches are deleted. (Several chats on one branch at the same time is another thing: they share a folder on one node, fine for
questions and separate corners of the code, bad for competing attempts.)

## Commit: a button, not a step you have to talk to
Nobody should need a conversation to commit. The button is wherever uncommitted work is shown: composer, timeline, code page. It opens one line
with a suggested message and the files.
- The message comes from a small fast model over the diff (about a second), in the style of the last 20 commits. You can just type your own.
- *Commit*, *Commit and push*. If the changes are clearly several things: *Split into 3 commits*, which is a real step for the agent.
- Not while the agent is mid-turn; the button then says "after this turn" and waits.

The code page already has a plain version (your message, commit everything). The suggestion and the other places are new.

## Reconcile on the timeline
Drag a branch's end onto another, or choose *Bring together…* with one or several branches:
1. Preview: what comes in, which files conflict. Clean → one click, no agent.
2. Conflicts → a Reconcile step in a chat on the branch that receives: an existing one, or a new one. The folder is already in the middle of the
   real merge (unfinished merges travel with the branch since this round), so any agent or you can finish it, and the chat goes on talking afterwards.
3. Several branches: one after the other, in the order with the fewest conflicts; it stops at the first one that needs you.
4. The line on the timeline is drawn open while it is unfinished and closes when merged.

Also as a setting per branch: *keep up to date with main*, which does this by itself when the branch is idle, and only bothers you about conflicts.

## What changes in the code
- Remove `BlockKind`, `plan_mode` as a property of the chat, `RunHere`, `ExplodeToGraph`, and the kind pill in the composer. Add `steps` (chat,
  step, state, round, limit, plan and report artifacts), and `goal`, `check`, `reviewer` on a Build step.
- `merge` logic moves from the chat to the Reconcile step, so a plain chat can reconcile and then go on talking.
- Questions: advertise `elicitation.form`, turn `elicitation/create` into a question event and its answer (like `ApprovalReq`/`ApprovalRes`),
  add `ask` to the tool server. In a Build step the node answers them itself.
- `check_cmd` is really run by the node, with output and exit code stored. Today only prompts mention it.

## Order
| # | Step | Size |
|---|---|---|
| 1 | Questions: ACP forms, `ask`, the Gate (useful in plain chats too). **Built** | 2 days |
| 2 | Run `check_cmd` after a turn and show the result | 1–2 days |
| 3 | Commit button with suggested message everywhere | 2 days |
| 4 | Steps instead of kinds; Plan and Build on `plans/*.md` | 3–4 days |
| 5 | Goal, rounds, limit, commit per round | 2 days |
| 6 | Reviewer | 2–3 days |
| 7 | Bring together, keep up to date | 2–3 days |
| 8 | Try 3× | 2 days |

1 to 3 are useful alone and change nothing about the plain chat. 4 is the big change and should come before anything else is built on kinds.

## For you to decide
1. Build raises *Ask* to *Auto* for its duration. Fine, or should a chat on *Ask* refuse Build instead? I'd raise it and say so on the step: a Build
   that stops for every command isn't one.
2. Should Plan always write its plan into the artifacts, even for a three-line plan? I'd say yes: then Build, Review and progress always have one
   place to look.
