# AGENTS.md — Turnout Code V1

> **RULE FOR ALL AGENTS: You MUST update this `AGENTS.md` whenever you add or modify a core
> module, API route, wire/RPC message, DB schema/migration, env var, or build/Makefile command,
> so future agents can browse the architecture without re-reading the code.** Keep entries
> short; link to files rather than duplicating them.

> **NO BACKWARD COMPATIBILITY, NO CRUTCHES.** Turnout is in development and has one user. Change things and break things:
> rename, remove and reshape APIs, RPC messages, DB schema, config and UI freely. Never add fallbacks for older versions,
> version/revision checks, shims, legacy aliases, deprecated fields or "just in case" features nobody asked for, and delete
> the ones you find in code you touch. Hub, daemons, desktop and web are always built and restarted together. **If a change
> breaks the local dev database or state in `.dev/`, fix or reset it yourself** (`make db`, `make db-reset`): the user must
> never have to do that by hand.

> **FIX WHAT YOU FIND BROKEN.** A failing, flaky or hanging test, a warning or a broken command is yours to fix the moment you
> see it, even if your change did not cause it ("it fails on `main` too", "not due to my run" and "pre-existing" are not
> reasons to leave it). Find the cause and fix it in the same piece of work; never skip, ignore, `#[ignore]` or filter it out.
> Only if a fix truly needs the user (credentials, hardware, a product decision) say so plainly, with what you found.

> **OFFLINE FIRST: THE HUB IS NEVER A GATE.** Like Bitwarden: when the Hub can't be reached, the app still opens and shows
> what is on this computer (projects, branch folders, files, git, artifacts, cached chats), degraded and honest about it. The
> desktop app bundles its own UI and never loads it from the Hub; no blocking "can't reach the Hub" screens, anywhere.
> Every feature must say what it does offline. The user asked for this explicitly; an earlier build ignored it.

Authoritative product spec: [`docs/V1_Blueprint.md`](docs/V1_Blueprint.md). If this file and the
blueprint disagree on *product behavior*, the blueprint wins; for *implementation layout*
this file wins.

---

## 1. What Turnout Code V1 is

A **single-user, self-hosted coding-agent control plane** that decouples **state** (chats,
diffs, dirty files, branch graph, PRs) from **compute** (local PC, servers, Incus, Proxmox,
Firecracker). You can switch branches, CLI agents (Claude Code, Codex, Antigravity, OpenCode, Kimi Code,
GitHub Copilot, Grok Build, Qwen Code, Cursor via ACP), machines, and devices (desktop ↔ mobile PWA) without losing state.

```
 Desktop (Tauri v2) ─┐                                   ┌─ turnoutd (laptop: runner+executor)
 Mobile PWA ─────────┼─ HTTP/JSON + WS ─▶  Hub  ◀─ iroh QUIC (outbound from nodes) ─┼─ turnoutd (LAN box: route to Incus/Proxmox)
 Browser / CLI ──────┘   /api/v1          (axum,         ALPN turnout/rpc/1         └─ turnoutd (child VM: runner, sandboxed)
                                           sqlx SQLite,
                                           bare Git, BLAKE3 vault, GitHub sync, scheduler)
```

* **Hub** (`crates/hub`, bin `turnout-hub`): owns SQLite state, bare Git mirrors
  (`<data_dir>/repos/<project-id>.git`), the BLAKE3 CAS vault (`<data_dir>/vault`), GitHub
  sync (octocrab), DAG + branch-lease scheduler, HTTP/WS API + reverse proxy, and drives the
  API sandbox backends (Incus, Proxmox) itself.
* **Node daemon** (`crates/daemon`, bin `turnoutd`): `runner` role (workspaces, Git/CAS
  sync, ACP harnesses, PTYs, tunnels), `executor` role (runs sandboxes itself: Firecracker), and
  may be a **route** the Hub reaches Incus/Proxmox through. Always dials **out** to the Hub over iroh.
* **Block**: the one unit of work, a chat; steps (`plan | build | review | reconcile`) are per message.
* **Two-layer sync**: committed history via Git over iroh (`turnout` remote); dirty working
  tree via BLAKE3 CAS manifests (`seq`, `base_commit`, `files`, `deleted`, `env_files`).
* **Scheduler**: Layer 1 DAG (`block_dependencies`), Layer 2 `(project, branch)` leases with
  `lease_epoch` fencing tokens, FIFO `lease_queue`, offline reconciliation/quarantine.

Out of scope for V1: multi-user/RBAC, extension system, push notifications.

## 2. Tech stack

| Area | Choice (pinned in root `Cargo.toml` `[workspace.dependencies]`) |
|---|---|
| Language | Rust 2024 edition, rust-version 1.95 |
| Transport | `iroh` 1.x (QUIC, `EndpointId`), `postcard` framing |
| API | `axum` 0.8 (+ws), `tower-http` 0.6, `specta` 2.0.0-rc.29 + `specta-typescript`/`specta-serde` 0.0.16 → `apps/web/src/bindings.ts` |
| DB | `sqlx` 0.8 SQLite (WAL, FK on), migrations in `migrations/` (sqlx-cli 0.8.6 on host) |
| Agents | `agent-client-protocol` 5.x with `process` feature (replaces stale `agent-client-protocol-tokio` 0.11, which pins ACP 0.11) |
| GitHub | `octocrab` 0.55 |
| Git/CAS | system `git` via `tokio::process`, `blake3`, `notify` |
| PTY | `portable-pty` 0.9 |
| Sandboxes | Hub: Incus REST and Proxmox API over `reqwest` 0.13 (Unix socket or HTTPS, optionally forwarded through a node); daemon: Firecracker+Jailer (CLI) |
| HTTP clients | `reqwest` 0.13 (iroh's) with `rustls-no-provider`: make clients with `tls::http()` (hub, daemon; installs iroh's ring provider), or reqwest panics |
| Desktop | Tauri **v2** (`tauri = "2"`; crates.io latest is a v3 alpha — do not upgrade) |
| Web | React 19, TypeScript 7, Vite 8, Tailwind CSS 4 (`@tailwindcss/vite`), `@xterm/xterm` 6, vitest; pnpm 11 |

## 3. Repository layout

```text
TurnoutCode/
├── AGENTS.md / CLAUDE.md      # this file (CLAUDE.md just imports it)
├── flake.nix / flake.lock     # Linux dev shell: GTK/WebKit libs for the desktop app
├── Makefile                   # all build/run/test commands (make help)
├── Cargo.toml / Cargo.lock    # Rust workspace; desktop excluded from default-members
├── .env.example / .env        # dev config + credentials (.env gitignored)
├── PRODUCT.md                 # who it is for, what matters, what is fixed: read before design work
├── DESIGN.md                  # how it looks and why (light + dark); `.impeccable/design.json` is its machine-readable half
├── docs/V1_Blueprint.md       # product spec
├── brand/                     # the logo: mark.svg is the source, `make icons` makes every icon file from it (README.md)
├── docs/Environments.md       # PROPOSAL (not built): dependencies, dotfiles, Nix; what `.turnout.toml` does today
├── docs/Turnout_MCP.md        # older PLAN: subagents, merge/push cards. Built since: the tool server, `status`, `open_branch`, `close_branch`, `switch_branch`, `move_to_node`
├── docs/{Git,Artifacts,Credentials,Modes}.md  # plans, mostly built now: each says at the top what is built
├── migrations/
│   ├── hub/0001_init.sql            # blueprint §9 schema verbatim (minus PRAGMAs)
│   ├── hub/0002_foundation_aux.sql  # join_tokens, api_sessions, workspaces, github_sync_state, harness_profile_bindings, indexes
│   ├── hub/0003_lease_holds.sql     # lease_holds: per-block lease holds; branch_leases.active_count = holds + branch_locks
│   ├── hub/0004_hub_settings.sql    # hub_settings key/value overrides (preview_domain, github_poll_secs, default_branch)
│   ├── hub/0005_branch_merges.sql   # merge history (drives merged curves) + pending conflict-resolution merges
│   ├── hub/0006_branches.sql        # project_branches (parent, created_at); merge_requests: kind, auto_finish, theirs, paths, retries
│   ├── hub/0008_effort_and_moves.sql # blocks.effort (and pending_move, dropped again by 0010)
│   ├── hub/0007_sandbox_only.sql    # blocks.sandbox_only: chat may only be placed in sandboxes
│   ├── hub/0009_branch_locks.sql    # branch_locks: a branch open for a chat that stays on another one
│   ├── hub/0010_conversation.sql    # blocks.agent/delivered_seq/seq_floor/work, session_events.turn, pins
│   ├── hub/0011_edit_sessions.sql   # edit_sessions: the user edits a branch by hand
│   ├── hub/0013_manifest_modes.sql  # cas_snapshots: file modes and the unfinished operation
│   ├── hub/0012_deleted_branches.sql # deleted_branches, folder_removals; trigger: only the newest snapshot of a branch is kept
│   ├── hub/0014_attachments.sql     # user_prompt payloads get `attachments`
│   ├── hub/0015_artifacts.sql       # artifacts (current files per project) + artifact_versions
│   ├── hub/0016_forges.sql          # git hosts (GitHub, GitLab, Gitea/Forgejo) and pull requests
│   ├── hub/0017_checks.sql          # branch_checks: last finished check per branch + running_since
│   ├── hub/0018_commit.sql          # pending_commits: "commit after this turn"
│   ├── hub/0019_credentials.sql     # credentials (sealed values, names only), credential_projects, credential_grants
│   ├── hub/0021_collab.sql          # project_bring_in: rebase or merge when bringing in origin's commits
│   ├── hub/0022_steps.sql           # first message of old plan/merge chats gets that step; drops blocks.kind and plan_mode
│   ├── hub/0023_undo.sql            # undo_points (old tips + snapshot, 30 days), message_states (tip + snapshot when a message was sent)
│   ├── hub/0024_tasks.sql           # tasks (JSON per chat), trials (Try N×), reviews (hidden reviewer chats)
│   ├── hub/0025_reconcile.sql       # reconciles (Reconcile steps: one per receiving branch, queue, approve; replaces merge_requests), branch_follows
│   ├── hub/0026_credential_removals.sql # credentials taken back while a chat's node was offline; resent each tick once it is back
│   ├── hub/0033_agent_chats.sql     # agent_chats (who started a chat), agent_families (agent-started turn count, paused), agent_waits, held_reports
│   ├── hub/0034_plans.sql           # index session_events(block_id, event_type, seq): finding a chat's latest task list
│   ├── hub/0035_node_executors.sql  # nodes recorded before 0032: `providers` → empty `executors` in capabilities_json
│   ├── hub/0039_agent_commands.sql  # agent_commands (node, harness, commands_json): what each agent offers as `/commands`
│   ├── hub/0038_archive.sql         # archived_branches (project, branch, archived_at, tip); blocks 'merged' -> 'completed' (the status is gone)
│   ├── hub/0036_one_shot_agents.sql # agent_chats.persistent (old rows 1), made_branch (a one-shot's branch until deleted), told_kept
│   ├── hub/0027_observed_merges.sql # branch_merges.block_id + unique (head, base, head_commit); seen_heads (where branches were at the last look)
│   ├── hub/0028_voice.sql           # voice_settings: the Hub's one cloud transcription provider, model, language, sealed key
│   ├── hub/0032_sandbox_backends.sql # sandbox_backends (Incus/Proxmox configured on the Hub, sealed secrets), nodes.sandbox_backend
│   ├── hub/0031_no_gemini.sql       # the Gemini CLI agent is gone: its chats go to Claude Code, its bindings and login are dropped (Google's agent is Antigravity, which keeps its files under `~/.gemini/`)
│   ├── daemon/0003_artifacts.sql    # what each node last had of the artifacts from the Hub
│   ├── daemon/0005_offline_view.sql # cached_session_events.turn, user prompts kept too (seq no longer unique): chats readable offline
│   ├── daemon/0002_agent_memory.sql # what each agent's session was given
│   └── daemon/0001_local_cache.sql  # <state_dir>/local_cache.db: meta, cached_*, local_leases, local_workspaces, outbox
├── crates/
│   ├── protocol/   # turnout-protocol — SHARED CONTRACTS (see §5)
│   │   ├── src/{ids,model,cas,config,ports,api,events,rpc,framing,agent_setup,link}.rs
│   │   ├── src/sync.rs                   # what is not synced to the Hub yet (BranchSync, SyncProgress, SyncMode)
│   │   ├── src/{artifacts,questions,media}.rs  # artifact kinds/paths/agent note; questions agents ask (fields, answers); files agents show
│   │   ├── src/commands.rs               # `/commands`: AgentCommand(s), parse_available (ACP update), split_command, routes
│   │   ├── src/voice.rs                  # voice providers (OpenAI, xAI, OpenRouter): endpoints, models, settings DTOs
│   │   └── examples/export_bindings.rs   # `make bindings`
│   ├── cas/        # turnout-cas — store (BlobStore, `<root>/<hex[0..2]>/<hex>`), walker (git status -z),
│   │                 snapshot (worktree -> CasManifest), hydrate (manifest -> worktree), unfinished (merges in progress); tests/{roundtrip,unfinished}.rs
│   ├── hub/        # turnout-hub (lib + bin)
│   │   ├── src/{main,lib,config,state,error,auth,crypto,ws,proxy,settings,code,edit,gc,live,branches,voice}.rs   # voice = transcription through the Hub; edit = writing files without a node; gc = unused blobs; settings = effective HubConfig + hub_settings overrides; code = code browser (commit + uncommitted overlay)
│   │   ├── src/api/{mod,projects,blocks,nodes,harness,settings,access,code}.rs   # axum handlers (router in mod.rs)
│   │   ├── src/db/{mod,projects,blocks,nodes,leases,events,sessions,join_tokens,harness,prs,workspaces,settings,merges,branches,deleted,edits,pins}.rs
│   │   ├── src/scheduler/{mod,engine,ops,daemon,merge,moves,conversation,transcript,edit,cleanup,agents,tidy}.rs   # DAG+lease passes / user ops / DaemonHandler / branch merges / moving chats / messages + rewind / what an agent missed / editing by hand / deleting branches / chats started by chats / one-shot subagents' branches
│   │   ├── src/transport/{mod,git_stream,vault}.rs          # iroh accept loop, NodeRegistry, Git + blob streams
│   │   ├── src/git/{mod,browse,refs,ssh}.rs                 # RepoStore (bare mirrors); browse = tree/blob/log/diff reads; refs = tips, ahead/behind, fetching, origin; ssh = the Hub's SSH key for Git
│   │   ├── src/forge/{mod,origin,http,github,gitlab,gitea,hosts,sync,actions}.rs   # git hosts: PR/MR + CI sync and actions (reqwest)
│   │   ├── src/{artifacts}.rs + api/artifacts.rs + db/artifacts.rs   # artifacts store, conflicts, view tokens
│   │   ├── src/scheduler/questions.rs                      # questions of agents, answers
│   │   ├── src/sandboxes/{mod,route,incus,proxmox,guest}.rs + api/sandboxes.rs + db/sandboxes.rs + scheduler/sandboxes.rs   # sandbox backends (see §5 Sandboxes)
│   ├── hub-tests/  # turnout-hub-tests: the Hub's integration tests, ONE binary `tests/hub/main.rs` (a package of their own so the Hub's unit tests don't wait for the daemon)
│   │   └── tests/hub/{core,integration,editing,unfinished,cleanup,check,history,artifacts,observe,sandbox}_tests.rs   # API/scheduler; iroh/git/proxy; the others: a real Hub and real nodes in one process (`real/mod.rs`)
│   ├── daemon/     # turnout-daemon (lib `turnout_daemon` + bin `turnoutd`)
│   │   └── src/{main,lib,config,identity,enroll,local_cache,hub_client,link,ipc,capabilities,node,agent_config,child_env}.rs,
│   │       runner/{mod,workspace,git,acp,cas_sync,cleanup,edit,git_proxy,memory,open,reconcile,profile,publish,pty,readonly,stream,switch,tools,tunnels}.rs,
│   │       executor/{mod,firecracker,forward,uds}.rs   # sandboxes run on this computer; forward = pipes for routes
│   ├── cli/        # turnout-cli (bin `turnout`) — src/{main,args,client,output}.rs
│   └── desktop/    # turnout-desktop — Tauri v2, src/{main,daemon,connect,links,titlebar,scale}.rs; bundles apps/web/dist (`frontendDist`); frameless window: tauri.conf.json, macOS: tauri.macos.conf.json
└── apps/web/       # React PWA + desktop UI (Vite); public/{sw.js,manifest.webmanifest,icon*.svg}
    └── src/{main.tsx,App.tsx,index.css,bindings.ts(generated)}, api/{client,ws,hub,offline,snapshot}.ts,
        components/{Layout,Popover,Toasts,WindowChrome,icons,status,ui}.tsx, features/{auth,projects,graph,blocks,code,nodes,settings}/,
        components/form/ (all inputs), components/AgentLogo.tsx, features/settings/SettingsView.tsx + agents/ (`#/settings/<agents|local|hub>`), lib/{clipboard,format,live,math,router,timeline,tauri}.ts, lib/graph/ (timeline layout),
        store/{app,reducer,settled,store}.ts, test/, types/
```

**Web UI conventions** ([`DESIGN.md`](DESIGN.md) has the look and the reasons; read it before UI work). **DESIGN.md is a loose guide, not a law:**
when the user asks for something it disagrees with, do what they asked and update DESIGN.md (and `.impeccable/design.json`) to match. Never ask
whether to break it or point out the clash. Tokens live in `apps/web/src/index.css`:
light values in `@theme`, dark ones in the `prefers-color-scheme` block (`bg/surface/raised/overlay`, `fg/muted/faint`, `ghost` for lines only, `line`,
signals `warn·err·ok`, branches `--rail-0…5`); primitives in `components/ui.tsx`. Use tokens, never raw Tailwind palette colours. The interface is ink:
colour only says "needs you / uncommitted", "failed", "passed" or which branch. Projects carry a letter logo made from their name (`ProjectLogo`; keep it). No status dots, pills, other initials, icon tiles, side stripes or boxed lists;
text buttons and tabs carry no icon (the sidebar and phone navigation do). Check every change in light **and** dark. `index.html`, `lib/tauri.ts::setPageBackdrop`, `TerminalPane.tsx`,
and the page for previews in `hub/src/proxy.rs` repeat the page colours as hex.
User-facing copy says **chat / session / branch / node**, never "block" or "machine" (identifiers, API types and
`#/blocks/…` routes keep the protocol names). The project page is a **timeline you scroll through time**.
**Timeline** (`lib/graph/`, pure, tested): `branches.ts` (state of a branch; `isDeleted` = only its chats are left), `model.ts` (events in order, forks,
rows for parallel chats, tracks; independent of zoom), `scale.ts` (log-compressed time, `placeAt`/`xOf` = anchoring), `layout.ts` (pixels at one zoom,
`hitTest`, `neighbour`, `placeIn`; a chat that moved sits on its new branch from the move, the old one drawn until then, nothing joins them: its read-out
says where it came from; `forkCrosses`/`mergeCrosses` = lines a curve passes over, `Rails` draws those over 2 as quiet hairlines), `peek.ts` (`placePeek`, `hitMerge`),
`overview.ts` (`stripLines`: the strip under the timeline; past `STRIP_ROWS` tracks they share neutral rows), `ruler.ts`. **No dashed or dotted lines** anywhere on it (uncommitted = amber, solid). Layout depends on data + zoom only, **never on pointer or scroll position**: hovering may change ink and
fill reserved places, nothing else. Drawing in `features/graph/`: `BranchGraph` (composition, keys), `useTimeline` (scroll, drag, zoom; localStorage
`turnout.timeline.zoom.<project>`), `Rails` (one SVG; pass plain values to `Rail`, never the layout: React's dev build diffs props), `ChatSheet`,
`BranchLabel` (what fits is calculated, most important first), `Ruler`, `TimelineBar` (the branch under the pointer or a hint, overview, zoom; Show all stays
whole while the model grows, `useTimeline` `whole`). **Read-out** (`Peek.tsx`): the one way the canvas says what a thing is, never a `title`: chats (also marks),
commits, gatherings, merge stops (`hitMerge`), and any element with `data-peek` (branch ends, the "+", signs on names); shared badges write `data-peek`
instead of `title` inside `PeekHints` (`components/ui.tsx::useHint`). Pointer first, then keyboard focus (`:focus-visible` only), then the arrow-key
chat; above the thing if there is room, from its left edge, kept in view; ends with what a click or Enter does; on sheets it waits 450 ms. On touch a tap on
a commit lists it first. What goes on ends at Now; its actions
are in the column behind it: the "+" opens a menu (`BranchActions.next`: New chat `C`, New branch from here `B`, Commit, Merge into). **Commits**
(`lib/graph/commits.ts`): `useLaneCommits` (`CommitMarks.tsx`) loads `POST …/graph/commits` for the shown lanes whose tip moved; the model takes them
(`ModelOptions.commits`; a line starts no later than its oldest one, and the timeline starts no later than the default branch's oldest loaded commit, so
old history is where it was made, not piled up at the left), the layout gives such a lane a `band` below its rail (row-1 chats move below it)
and `layout.commits` (square stops hanging off the rail by a hairline, gathered with a count when closer than `COMMIT_GAP`, never overlapping; a merge
commit of a branch with its own curve sits where that curve arrives) + `commitMerges` (merge commits whose other parent is on another line, leaving that
line `forkW` before they arrive; none where a merged branch has its own curve). One opens `#/projects/:id/code?branch=&commit=`, a gathering lists
them. **Message bar** on the timeline: `FloatingComposer.tsx` (pure `placeFloating`), outside the canvas, so it takes no room; above the "+" if it
fits, follows it while scrolling, Esc closes and gives the focus back to the "+"; the draft stays (`drafts.ts`). **Clean-up** (`CleanUpDialog.tsx`, pure part `cleanup.ts`): one branch or many, only folders or whole branches; polls usage
while sizes are missing; `force` only for branches whose losses the user accepted. A deleted branch with kept chats is a quiet line called "deleted"
without actions. A merged branch is an ordinary line with a curve into the receiver (`layout.merges`, `Rails` group `merge-edge`; its read-out says "merged into X"), no
read-only chats; archived branches have no line (see Merging). **Unfinished merges**: `UnfinishedNote.tsx`, prompt in `finishMerge.ts`.
Everything a branch can do lives in `branchActions.tsx::useBranchActions`, shared by timeline and `BranchPanel.tsx`
(virtualised): add new branch actions there. Uncommitted work is always shown with `components/status.tsx::Uncommitted`; amber means
uncommitted or needs you and is never a rail colour. `BringTogether.tsx` is the merge dialog; `Reconcile.tsx` holds the shared Reconcile options. `?branch=` on the project and new-chat
routes selects a branch. **Message bars** (both are one family): a bar is the text, then one row of controls: attach and Step on the left, `blocks/RunSettings.tsx` (agent, effort, access and, for a new chat, node: one quiet button that says the agent and whatever differs from the usual, opening one panel; `runSummary` is pure) and mic and Send/Start on the right; nothing appears or disappears in the row, and the button drops its facts before it wraps the row. A new chat's branch (and "from" base, Uncommitted, last commit) is a line above the text. `PromptArea` grows with `components/form/text.tsx::useAutoGrow` (`fitHeight`): it sets the height itself, so it must never be a `flex-1`/`min-h-0` item (that clipped it and showed a scrollbar in a short box), and it scrolls only when the text is taller than `maxHeight`; it refits when the width changes. `Popover` layers stack (`layers`): a picker opened inside a panel is part of it, Escape closes the top one. Chats start through one component, `ChatComposer.tsx` (`chatRequest` builds the body; choices remembered in
localStorage `turnout.composer.v1`; the node defaults to this computer, `lib/localNode.ts`): inline on a branch, or on the **New chat** page (`NewChatView.tsx`, `#/projects/:id/new`, shortcut `C`).
**Pixels** (DESIGN.md "The Pixel Rule"): lines are `border`/`outline`, never `ring-*`, an inset box-shadow or a 1px box; place things by layout, not
`transform`; SVG lines go through `lib/pixels.ts` (`usePixelRatio`, `lineAt`, `strokeWidth`, `snap`).
**Type and shape**: Atkinson Hyperlegible Next / Mono, bundled via `@fontsource-variable` (no web fonts from elsewhere); radii 3–12px from the tokens,
`rounded-full` only for switches. Nothing spins: `Spinner` is a small shunting bar.
**Chat** (`features/blocks/EventStream.tsx`): one track (`.track` in `index.css`), no bubbles or cards; each `<li>` sets `--gap`, `Mark` puts a stop on
the line, `Gate` is anything waiting for the user. Agent text is `Markdown.tsx` (react-markdown + GFM, no raw HTML, images become links); prompts are
shown as typed. `lib/timeline.ts`: items carry `id`, `ids` (a pin goes to the first) and `rev`, `buildTimeline(events, previous)` reuses unchanged ones;
`toolOutput` turns a tool call's raw ACP payload into readable text. `EventStream::layout` marks a message `aside` (more tool calls or subagents follow in its turn: drawn in `muted`; the answer is ink) and a tool call `wentOn` (a failure is open by default only while nothing followed it); the last call, while it runs, takes `ending`/`since` (open end of the track + `Elapsed`, from `lib/format.ts::elapsed`) in place of the "Working" row. **Tool calls** (`blocks/ToolCall.tsx`, pure `lib/tools.ts`): one closed line each
(`describeTool`: verb + target + facts, from ACP `kind`, title, `diff` content, `locations`, `exitCode`), runs of finished calls folded by
`EventStream::fold` (`foldable`, `summarize`); edits are real diffs (`diffLines`/`editRows` → `CodeRows`, painted by `code/highlight.ts::paint`),
reads show the file (`readContent`), commands their output (`ansi`); the running call has `.shimmer` + `Spinner`. Code in replies is coloured by
`highlight.ts` too. `Composer.tsx` owns Send, Stop, Start, Retry, the agent settings (`RunSettings`) and why a chat waits
(`waitReason`): nothing of that goes in the header. `MessageActions.tsx` is the only place for what a message can do, `Pins.tsx`, `Revise.tsx` (edit,
delete), `SelectionQuote.tsx`, `drafts.ts` (text and quotes per chat). Quotes are sent as `> ` lines (`withQuotes`, `splitMessage`). Maths: `lib/math.ts`
finds it, `MathMarkdown.tsx` (KaTeX) is loaded when needed. Copy only with `lib/clipboard.ts::copyText`. `store/app.ts::loadEvents(id, fresh)` pages, and
reloads after a reconnect.
**Status of a chat** is a shape, not a dot (`components/status.tsx::StatusMark`): moving bar = working, amber square = needs you, open square = not
started, cross = failed, dash = done or stopped. Always called "Needs you". Nodes say their state in words.
**Forms**: every input comes from `components/form` (`index.ts` lists them; looks are the "Form controls" block in `index.css`). Put one
control in a `Field` (or `FieldRow` on settings pages), which wires id, hint, error and invalid state. `Select` wraps `Picker`. No raw
`<input>/<select>/<textarea>/<details>` or `window.confirm/prompt/alert` elsewhere: `src/test/rawControls.test.ts` fails on them.
**Agent settings** (`features/settings/agents/`, `#/settings/agents/<agent>[/compare]`): `SetupTab`, `CompareTab` (entries × nodes; only
files and MCP servers count as "worth a look"), `McpDialog`. Pure and tested: `mcp.ts::parseMcp` (any agent's JSON/TOML/CLI → Turnout's
shape, mirrors `agent_setup.rs::canonical_mcp`), `compare.ts`. Never save a value containing `•••`. Show agents with `AgentLogo`.
**Nodes page** (`features/nodes/`, `nodeTree.ts::groupNodes(nodes, backends)`): a computer is a runner, an executor host and/or a route.
*Runners* = computers where chats run directly. *Sandbox backends* = Incus/Proxmox the Hub drives ("Reached directly" / "Reached via <node>",
status in words), then executor hosts (`hosts`) with their Firecracker backends nested; each sandbox is drawn inside its backend
(`Node.sandbox_backend`), the rest under "Sandboxes without a backend". Routes link both ways ("Forwards for X"). `BackendDialog.tsx` adds /
changes / deletes API backends; its pure half is `backendForm.ts` (draft, `draftErrors`, `createBody`/`updateBody`: secrets write-only, empty =
keep, `null` = remove, `•••` refused). Route pickers list only online non-sandbox computers (`routeNodes`); forwarding the Incus socket shows a
root warning. `ProvisionModal` makes a sandbox on a backend (`POST /sandbox-backends/{id}/provision`). Chats only run on runners and sandboxes.
**Artifacts tab** (`features/artifacts/`, `#/projects/:id/artifacts[/path]`): `ArtifactsView` (folders + Recent with kind filters), `FolderTree`/`FileList`
(Material file icons from `code/FileIcon.tsx`; plans keep their own glyph), `Viewer`/`Documents.tsx` (a viewer per `ArtifactKind`: Markdown + plans with
tickable steps, HTML in a sandboxed frame through a view URL, whiteboard, Mermaid, media, CSV, text), `ArtifactPane` (the same beside a chat, `?artifact=`),
`ArtifactPicker`, `data.ts` (cache, `writeArtifact` with `base`). **Whiteboard** (`artifacts/whiteboard/`): Excalidraw 0.18, loaded lazily; fonts self-hosted
under `/excalidraw/fonts/` (Vite plugin); Mermaid → whiteboard via `@excalidraw/mermaid-to-excalidraw`; `lib/diagram.ts` expands the short form agents write.
Attachments in the composer: `blocks/{Attachments.tsx,attach.ts}` (disk upload → `uploads/`, or from the artifacts), `?attach=`.
**Questions**: `blocks/Question.tsx` (a `Gate`), pure `answers.ts`; `timeline.ts::waitingForUser`.
**Chats that started chats** (UI; contract `Block.started_by {chat, detached, persistent}`, `BranchGraph.cleaned_up`, `Block.family_paused`, `SessionPayload::AgentMessage`, `HubSettings.agent_limits`): pure `lib/family.ts`
(`buildFamily`, `descendants`, `shownBelow`, `spentBelow`, `summarise`/`subagentWords`/`stateWords`, `needsYouInFamily`, `foldedInto`, `nest`; a subagent = `started_by` set and not `detached`, a detached chat is a
chat of its own; `oneShot` = a subagent that is not `persistent` (missing = one-shot), `spent` = a one-shot that is completed/stopped/failed). **A spent one-shot gets out of the way**: not in the
sidebar (unless it is the open chat), not in the Subagents list (only behind its "Finished (N)" line), nothing on the timeline; its report in the parent's chat is where it is opened from.
Persistent subagents stay like any chat. `store/chats.ts` (`useProjectChats` = lane blocks ∪ `graph.cleaned_up` ∪ loaded details, `useFamily`, `useChat`) is where the sidebar and chat page get the
chats; `store/reducer.ts::upsertBlockInGraph` puts a spent one-shot whose branch has no lane into `cleaned_up`, never a new lane. Chat page: `blocks/ChatFamily.tsx` = `StartedChats`
(the "Subagents" section between the conversation and the composer, closed until opened, gone when nothing below is in view: its line says in words what needs you (amber) and what runs; rows of
all depths, needs you first then running, running rows shimmer, mono agent logo only when it differs from the parent's, branch only when it differs) and `StartedBy` ("Subagent of <chat>",
", reports back when it is done" / ", reported back" for one-shots, "Started by <chat>" for detached chats); `BlockView` shows a Continue gate (`continueFamily`, `POST /blocks/{id}/family/continue`)
while `family_paused`. `blocks/AgentMessage.tsx` draws `agent_message` items (timeline kind `agent_message`), never the raised user box, marks are the other chat's agent logo in ink (`mono`):
what this chat wrote ("Wrote to <chat>") and reports ("<chat> reported back", a failed sender says so) are one closed line like a tool call (`EventStream` treats sent ones as the agent's work,
`lineLike` runs have no gaps); a message another chat wrote here is shown ("From <chat>", `steered` a quiet note), long ones closed; notices are a plain line.
Native subagents (`Subagent.tsx`) open into a smaller, muted track whose result is ink; the description hides on phones.
Sidebar (`Layout.tsx::ProjectContents`): subagents in view (`shownBelow`) are folded under their parent (toggle with the count of those, opens by itself when one of them is the open chat),
indented by depth, one line when on the parent's branch, and their Needs you lifts to the parent's row; settled follows the top-level chat. Timeline (`lib/graph/model.ts`): one-shots on the
parent's branch are folded into the parent's `ModelChat.subs` (no sheet, no loop; the sheet says "N subagents, M running" from 560px, else the count, and lifts Needs you); a one-shot on another
branch is a compact mark (`ModelChat.compact`/`sub`, solid while it works) with no settle button; spent one-shots and `cleaned_up` chats are not drawn; persistent subagents have sheets.
Layout still depends on data + zoom only. Settings → Hub has the four limits (`SettingsView.tsx::LIMITS`, saved together in `PATCH /settings`).
**Markdown tables** (`Markdown.tsx::WideTable`, `.md-cell` in `index.css`): cells are as wide as their text up to 18rem (inline-block, so `---:` aligns them); a wider table scrolls sideways, its
cut edge is a line and a quiet button under it says "N more columns to the right" and goes there.
**Media** (what agents show): `blocks/Media.tsx` (`MediaFiles`: thumbnail, click to enlarge, audio/video, or one line that opens the artifact / Code page / page;
`ChatImage` + `MediaScope`: Markdown images that point into the artifacts), pure `shownFiles.ts`; bytes fetched with the login into object URLs.
**Voice** (`features/voice/`, Settings → Voice `#/settings/voice`): `MicButton` is the whole hook-in for a message bar (`field` ref, `value`, `onValue`; in
`Composer.tsx` and `ChatComposer.tsx`): click to toggle, hold ≥ 400 ms to talk (also `Ctrl+Shift+Space` in the field), Escape drops it; presses are decided on release
(pointer capture: letting go off the button or a cancelled touch counts; a release while the microphone is still being asked for keeps recording; `onClick` is keyboard only); recording = ink-filled
mic, time, a level line and a quiet "…" (fixed slot) while text is on its way, transcribing = `Spinner`; Escape (also while finishing) drops whatever is not in yet.
`useDictation.ts` (state, inserts at the cursor or at the end), pure `select.ts` (`chooseEngine`:
device mode `hub` = Hub's cloud → local model → browser Web Speech; `cloud`/`local` never fall back; `insertText`) and `audio.ts` (16 kHz, WAV, streaming `Downsampler`), tested.
**Semi-live** (`prefs.live`, Settings → Voice "Insert while I talk", default on; off = one transcription at stop): `capture.ts` streams 16 kHz PCM to `live.ts::LiveDictation`, which feeds
`segmenter.ts::Segmenter` (energy VAD on 20 ms frames, background = minimum tracker capped at 0.015, threshold `max(0.012, 3 × background)` with hysteresis; a piece ends after 600 ms
of quiet, keeps 240 ms around its speech, or at 25 s is cut at the quietest 100 ms of its last 8 s; pieces with < 160 ms of speech and pure silence are never sent). Each piece goes
to the engine at once (cloud: 3 in flight, local Whisper: 1, queued again in `whisper.worker.ts`) with the end of what was said before as `prompt` (only OpenAI takes it, through
the Hub; transformers.js 4.x ignores `prompt_ids`, so local pieces have no context); `Sequencer` releases answers in spoken order (waiting ones in one insertion), `hallucination.ts`
drops stock phrases ("Thanks for watching", "[BLANK_AUDIO]", loops, the echoed prompt, and "Thank you"/"you" when the speech was short or quiet), `fitCase` capitalises after a sentence
end. The browser's Web Speech runs with interim results: its guess sits in the field and is replaced by the final text (`useDictation::guess`; Escape takes a guess back). `useDictation`
owns the value/cursor between renders (`ours`), since text goes in several times a second. Tests: `segmenter/live/hallucination/audio.test.ts` on synthetic PCM (`synthetic.ts`),
`MicButton.test.tsx`. `prefs.ts` = this device's choice (localStorage `turnout.voice.v1`), `hub.ts` = the Hub's settings (loaded once). `capture.ts` records PCM with Web Audio
(not MediaRecorder: containers differ per engine). Local = Whisper (`models.ts`: tiny/base/small, 8-bit ONNX from Hugging Face, kept in Cache Storage
`transformers-cache`; the service worker must never delete it) in `whisper.worker.ts` via `@huggingface/transformers` on onnxruntime-web's CPU WebAssembly,
served by us at `/voice/ort/` (`vite.config.ts::ortWasm`), never a CDN. Needs a secure context (https or localhost). Apple Speech (macOS 26) would be another
`Engine` in `select.ts` backed by a Tauri command; not built.
**Syntax colouring** (`features/code/highlight.ts`, tested in `features/__tests__/highlight.test.ts`): regex tables per extension (comments, strings, numbers, words, plus per-language `extra` patterns: tags, keys, headings, preprocessor); chat code blocks and diffs use it too. A new language is one `Lang` + its extensions in `BY_EXT`.
**Code page** (`features/code/`, `#/projects/:id/code?branch=&view=&version=&commit=&path=`; the address is the active tab): `Workbench.tsx` is the page;
`commit=` opens a `commit` tab (`CommitPane.tsx`: message + `PatchList`);
the side bar is only `Explorer` (file icons: `FileIcon.tsx`, `iconTheme.ts`, Material Icon Theme via the Vite plugin `apps/web/fileIcons.ts`); `Changes.tsx` is a tab (commit, conflicts, diffs; Ctrl+Shift+G); `FilePane` picks what a tab shows. `workspace.ts` (one `Workspace` per project + branch,
outside React, localStorage `turnout.code.v1:<project>:<branch>`) owns tabs, drafts and the edit session: first change → `openEdit`, autosave 1 s, keepalive
20 s, closed after 30 s idle, on leaving or with Done; 404/409 on save → new session, then refused. All writes go through `Workspace.edit` / `run`. Pure and
tested: `buffers.ts` (tabs, text against the Hub's hash, conflicts), `tree.ts`, `conflicts.ts`. Code font JetBrains Mono (`--font-code`), syntax colours from VS Code Light/Dark Modern. `editor/` is everything CodeMirror and
must only be imported lazily (types are fine); colours are `--syntax-*` in `index.css`, sizes in `code.css` (a character is exactly 8px, 10px while typing on
phones). Reloads follow `branchRevs` in the app store. `Patch.tsx` shows unified diffs (also in Settings → Compare). Tests that mount the page call
`resetWorkspaces()`.
**Offline** (the rule at the top): `api/client.ts::through` is the **one** place that decides where an answer comes from. `api/hub.ts` knows where the
Hub is (`""` = this origin; the bundled desktop UI asks `hub_address`) and whether it answers (`hubLink`: `online|offline|unknown`, `seen` in
localStorage `turnout.hub.seen`; a request that never reached a server = offline; then `/health` is pinged 3 s → 30 s, `onHubBack` makes
`store/app.ts::reloadAll` reload what is open, no page reload). Every successful GET (and `graph/commits`, per lane) is kept in IndexedDB
`turnout-offline` (`api/snapshot.ts`; a chat's events are one list; cleared on sign-out). While offline GETs are answered by `api/offline.ts`:
on the desktop the daemon (`local_view`: files, diffs, commits and artifacts from the folders, which win; projects, timeline, chats and events =
the copy with this computer's folders and chats laid over it, `mergeGraph`/`mergeEvents`), else the copy; anything else fails with
`offlineError` (`HubError` code `offline`). Changes are never queued: controls that need the Hub are disabled with `NEEDS_HUB` (Send/Start in
the message bars, branch menus except looking, Commit, Merge, New project); drafts are kept in localStorage `turnout.drafts.v1`. The only
word about it is `components/Offline.tsx::OfflineNote` in the top bar ("Offline, showing what's on this computer. Hub last seen 12m ago." +
Try now); this computer's own node counts as online meanwhile, and "None online" is not said. The desktop app without a token and without a
Hub shows what this computer has; the sign-in page (Hub address field on the desktop) appears once the Hub answers. `public/sw.js` caches the
app shell (entry assets precached, the rest as loaded, network first) and never `/api`.
**Sidebar** (`components/Layout.tsx`): the same on every
page: Turnout mark and Projects on top, Nodes and Settings at the bottom, one project in between (switcher, Timeline, Code, New chat, chats, a collapsed
`Settled (N)`, `Archived (N)` for chats of archived branches). Outside a project it keeps the last one (`useShownProject`, localStorage `turnout.sidebar.project`). Other projects appear only as one amber
line when a chat there needs you (`WaitingElsewhere`; the shell loads every project's graph for it). Never swap the navigation per page; the phone's four
tabs don't change either. There is one top bar: `PageHeader` portals its actions into it. On the desktop that bar is also the title bar
(`WindowChrome.tsx`: `dragRegion()`, `useWindowButtons()`, `WindowControls`), so a new full-screen view needs `PageHeader` or `BareTitleBar`.
Tests use `pick(label, option)` from `test/fixtures.ts`.
Never name two modules alike except for case or extension (`Diff.tsx` + `diff.ts`): macOS loads the wrong one and the UI stays black
(`src/test/fileNames.test.ts`).
`lib/tauri.ts` = zero-dep desktop IPC bridge (`isTauri()`, `getLocalSettings`, `updateLocalSettings`,
`inspectLocalDir`, `pickFolder`; tests mock `window.__TAURI_INTERNALS__.invoke`). `#/settings` tabs: **Agents**, **Credentials**
(login, config files, MCP servers, variables and instructions per agent), **Voice**, **This computer** (desktop only,
Tauri IPC) and **Hub**. `CreateProjectModal` has a `New / Remote` vs `Local folder` source (desktop: picker + live inspection).
Settled = client-only flag per chat in
`store/settled.ts` (localStorage `turnout.settled.v1` + `useSettled()`; `clearSettled()` runs in test teardown);
BlockView header has Settle/Reopen. `requestNewChat(projectId)` navigates to the New chat page.

## 4. Build, run, test (always via `make`)

| Command | What it does |
|---|---|
| `make setup` | `env` + `doctor` + `install` + `db` (first run) |
| `make env` | create `.env` from `.env.example` with random secrets (no-op if present) |
| `make doctor` | verify cargo, rustc, git, sqlite3, node, pnpm, sqlx, `ld.lld` (Linux), cargo-nextest; warns if desktop libs are missing |
| `make doctor-desktop` | Linux: fail if the desktop's native libs are missing (prerequisite of `build-desktop` / `dev-desktop`) |
| `make db` / `make db-reset` | create + migrate `.dev/hub/hub.db` (needed by sqlx `query!` macros) |
| `make icons` | regenerate every logo/icon file (desktop, web, PWA) from `brand/mark.svg` |
| `make bindings` / `make check-bindings` | regenerate / verify `apps/web/src/bindings.ts` |
| `make build` | `cargo build` (default members) + `pnpm build` |
| `make app` | Hub + desktop app the way a user runs it, no Vite (Linux: inside `nix develop`) |
| `make build-desktop` | web build + release `turnout-desktop` (feature `custom-protocol`) + `turnoutd` (copied into sandboxes) |
| `make dev` | Hub on `:7878` + Vite on `:5173` (proxies `/api`, incl. WS) |
| `make dev-hub` / `dev-daemon` / `dev-web` / `dev-desktop` | run one component (`dev-desktop` shows the Vite UI, so it needs `make dev`) |
| `make cli ARGS="status"` | run the `turnout` CLI |
| `make test` | Rust tests with cargo-nextest (`make test-rust T=<filter>` for some; from nixpkgs if not installed) + `vitest run` |
| `make lint` | `cargo fmt --check` + `clippy --all-targets -D warnings` + `tsc` + bindings freshness |
| `make fmt` / `make clean` / `make clean-dev` | format / remove build artifacts / wipe `.dev/` |
| `make sqlx-prepare` | refresh `.sqlx/` offline cache (commit it) |

Smoke test: `make dev-hub` then `curl localhost:7878/api/v1/health` or `make cli ARGS=status`.
The Hub shuts down gracefully on SIGINT/SIGTERM (`lib::run`: HTTP drains ≤5s, then iroh endpoint + DB pool close).
Dev state lives in `.dev/` (gitignored): `.dev/hub/{hub.db,hub.key,hub.endpoint,hub.addrs,repos/,vault/}`,
`.dev/daemon/` (daemon `TURNOUT_HOME`), `.dev/code/` (daemon `TURNOUT_CODE_ROOT`).

**Desktop on Linux:** build and run inside `nix develop` (e.g. `nix develop -c make dev-desktop`). `flake.nix` supplies
GTK 3, WebKitGTK 4.1, libsoup 3 and the dlopen'ed tray library; a new native dependency goes there and in the
Makefile's `DESKTOP_LIBS`. It also puts Nix's *wrapped* `ld.lld` first on PATH: an unwrapped one (e.g. from the user's profile) gives the
binary no RUNPATH, and it dies with `libwayland-client.so.0: cannot open shared object file`. macOS needs no shell.
The microphone (dictation): the window allows `PermissionKind::Microphone` and turns on WebKitGTK's MediaStream (`main.rs::enable_microphone`); WebKit
captures through GStreamer, whose plugins the flake puts on `GST_PLUGIN_SYSTEM_PATH_1_0`. macOS: `crates/desktop/Info.plist` (`NSMicrophoneUsageDescription`).

**Build speed** (keep it; measured: cold `cargo build --all-targets` 58 s, an edit + test build 3–7 s): dev builds have line tables only;
dependencies are **unoptimized** and without debug info, except `blake3` (`Cargo.toml` profiles: optimizing them doubled a cold build and
the tests are no faster with it); nothing is stripped (`strip = "none"`: Nix's `strip` breaks macOS dylibs, and it saves a process per proc
macro). No aws-lc (its C build was a minute): reqwest uses rustls with iroh's ring provider. Don't add a dependency that pulls aws-lc, a
second version of a big crate (`cargo tree -d`) or a C build without need. New integration tests go into `crates/hub-tests/tests/hub/` as a
module, never a new file in `tests/` (each is a binary that compiles and links everything again). Linux links with lld
(`.cargo/config.toml`); macOS keeps the default linker (linking takes 0.2 s; lld can't read the macOS 27 SDK). Tests run with nextest, every
test in its own process and all binaries at once (`.config/nextest.toml`, which kills a test after 3 min; the tests with a real node need
their own process). Scripts in tests must run with BSD tools too (macOS `sed` has no `\|`: use `sed -E`). Cargo commands in the Makefile never use `-p`: features are unified per selection, so
`cargo run -p x` after `cargo build` compiles half the dependencies again. Name the target (`--bin`, `--example`), or `--workspace` with the
desktop app.

Tooling notes: tools come from the host (Nix-managed). If something is missing, use
`nix shell nixpkgs#<pkg>`; never install globally. `cargo tauri` (tauri-cli) is **not**
installed — desktop runs via `cargo run -p turnout-desktop`; bundling is out of Phase 2 scope.

## 5. Shared contracts (`crates/protocol`) — read before coding

| Module | Contract |
|---|---|
| `ids` | UUIDv7 newtypes `ProjectId, NodeId, BlockId, SessionEventId, HarnessProfileId, OpId` (serde = UUID string) |
| `model` | enums stored as snake_case TEXT (`as_str()` / `FromStr`): `IsolationTier, NodeStatus, BlockStatus, StepKind, PermissionMode, HarnessKind, SessionEventType, PrState, CiStatus, WorkspaceKind, VisualWeight`; row structs `Project, Node(+NodeCapabilities), BranchLease, CasSnapshotMeta, Block, BlockDependency, SessionEvent(+SessionPayload), GithubPr, HarnessProfileMeta, HarnessProfileSecret, Workspace`. All `*_at` = Unix **ms** (`now_ms()`). |
| `cas` | `BlobHash` (`"blake3:<64hex>"`), `CasManifest` (blueprint §4 JSON shape) |
| `config` | `RepoConfig` = `.turnout.toml` (`setup_cmd`, `check_cmd`, `include_ignored`) |
| `ports` | `port_offset(slot) = 10000 + slot*100`, `port_env(slot)` → `PORT, API_PORT, DB_PORT, TURNOUT_PORT_OFFSET` |
| `api` | `API_PREFIX=/api/v1`, `routes::*` path constants (axum `{param}` syntax), all request/response DTOs, `ApiError` + `error_codes`. **Route table is in the module doc of `api.rs`.** Phase 2 additions: `DELETE PROJECT`, `PROJECT_SYNC` (`ProjectSyncResponse`), `PROJECT_BRANCH_SYNC` (`GET /projects/{id}/branch-sync` -> `BranchSyncView[]`), `NODE_DRAIN`, `POST HARNESS_PROFILES` (`UpsertHarnessProfileRequest`, serde-only — not exported to TS), `BLOCK_TCP` (`/blocks/{block_id}/tcp/{port}` WS). `NodeStatus::Draining` = connected but no new placements. Settings additions: `DELETE HARNESS_PROFILE` (`/harness-profiles/{profile_id}`, bindings cascade), `GET`/`PATCH SETTINGS` (`/settings` → `HubSettings`, body `UpdateHubSettingsRequest`; persisted in `hub_settings`, read via `hub::settings`), `UpsertHarnessProfileRequest` + `HarnessProfileSecretInput` now exported to TS. `POST /projects` accepts a local path (`/abs/path` or `file://…`) as `origin_url`: must be an existing repo root (`git::inspect_local_repo`); its HEAD branch is the default when none is given. |
| `events` | `ServerEvent` (WS JSON, tagged by `type`) |
| `rpc` | iroh: `ALPN=b"turnout/rpc/1"`; every bi-stream starts with a `StreamHeader` (`Control, Git, BlobPut, BlobGet, Pty, Vnc, Tcp`); control channel `DaemonToHub`/`HubToDaemon` with `Hello/Welcome`, `req_id` request/response, `DaemonEvent`, `DaemonRequest`/`HubResponse`, `HubRequest`/`DaemonResponse`, `StartBlockSpec`, `RpcError` + `rpc_error_codes` (e.g. `stale_epoch`). `Json<T>` wraps serde_json/internally-tagged types inside postcard. |
| `framing` | `write_frame`/`read_frame`: u32 BE length + postcard, max 16 MiB |

Merging (`hub/src/scheduler/merge.rs`): `POST …/branches/merge/preview {heads, base}` → `BranchCompare[]` in the order they go (fewest conflicts first);
`POST …/branches/merge {heads[], base, message, reconcile: ReconcileWith{chat, harness, approve}}` merges one after the other in the Hub's mirror
(idle uncommitted work is committed first, `HubRequest::CommitBranch`; running chats and offline nodes block with a reason) and stops at the first
conflict, which becomes a Reconcile step (`StepKind::Reconcile` message) in a chat on the receiving branch, existing (`chat`) or new; the rest follow when
it is done (`MergeBranchesResponse.merged/stopped_at/remaining`). A step is a row in `reconciles` (`Block.reconciling`, `BranchLane.reconcile`); it is
finished when the other side is in the branch and no markers are left, which `settle()` checks at turn end, on Approve (only with `approve`: then the agent
doesn't commit), on the tick and after `code/commit`; then the chat goes on as a plain chat. Nothing merges through a branch mid-step (`merge_blocker`). Nor through a branch whose task is still going (working, checking,
reviewing), so keep up to date waits for it; round commits don't go through `merge_blocker`.
**Merged is not over, like in git**: a merge adds a curve into the receiver and nothing else. The branch keeps its line, its actions and its chats (there is no
`BlockStatus::Merged`; chats stay `completed` and can be written to, moved and continued); `BranchLane.merges` lists every merge of the branch into another (not "bring
the parent in" updates; one curve each, so merging again after new commits draws a second one), `merged_into` is only the last of them while the tip hasn't moved
(information: "merged into X", and nothing left to merge). **Archive** is the explicit way to put a branch away (`archived_branches`, `scheduler/archive.rs`, `db/archive.rs`):
`PUT /projects/{id}/branches/archive {branches, archived}` (all or nothing; CLI `turnout branches archive|unarchive`; `MergeBranchesRequest.archive` / the dialog's
"Archive … after merging", off by default, archives heads that merged or were up to date, never ones that stopped at a conflict). It hides the branch from the timeline
(`BranchLane.archived_at`; `splitBranches` drops it unless pinned), the pickers and the sidebar (chats under a collapsed `Archived (N)`) and lists it under the
branch panel's "Archived" filter; it keeps the ref, the history and the chats, and deleting stays `cleanup.rs`. Refused (`archivable`): the default branch, a branch with a
chat at work, a lease holder, a branch lock, a reconcile, an edit session or uncommitted work. It lasts while nothing happens there: any chat, commit or edit on it
(`Scheduler::usable` → `wake_branch`), a moved tip, a busy chat or dirty work un-archives it (`branches::graph` clears stale rows); `follow_bases` skips archived
branches. Agents archive through their tools `archive_branch {branch}` / `unarchive_branch {branch}` (`DaemonRequest::AgentTool` → `agents.rs` → `archive_for_agent`,
same rules, never the branch the caller is on, sandboxed chats only branches whose chats are all of their own family); `status` says which branches are archived.
Keep up to date: `PUT …/branches/follow {branch, base|null}` → `branch_follows`; `follow_bases` every 10 s brings a moved base into an idle branch (rebase
where Bring in would, else merge); conflicts → `BranchLane.follow.conflicts` (Needs you). Nothing reaches `origin` without `push`. UI: `BringTogether.tsx`
(dialog; virtualised lists, Add branches = search + tick boxes; every branch end can be dragged onto another lane, the Tip at Now and
`EndHandle` on branches that ended earlier, by mouse at once or by touch after a 400 ms hold, with the target named while dragging), `Reconcile.tsx` (`ReconcileOptions`, `AgentStarted`); an unfinished merge has no line of its own, the receiving branch's name says
"Reconciling" / "Merge needs you".
Branches (`hub/src/branches.rs`, `git/refs.rs`): the graph has a lane for every Hub branch and every `refs/remotes/origin/*`;
`POST …/graph/commits {branches, limit}` → `LaneCommits[]` (`branches::lane_commits`: first-parent line back to the parent's first-parent line, the
default branch its latest; `limit` default 80, max 1000, `more` when cut); the Hub's copy of an
origin-only branch is made on demand (`RepoStore::ensure_local`). `refresh` fetches on project open (background, ≤ every 30 s), `POST …/sync` and
the poll (also without a GitHub token); `changed` emits `BranchesChanged` (coalesced, 1 s): call it whenever branches or uncommitted work change.
Origin of a local-folder project = the folder's branches + those only its own remote has (folder wins); the folder is only ever read, except by
`push`. `POST /projects/{id}/branches` creates a branch without a chat; parents live in `project_branches`.
Branches made in a worktree (`daemon/src/runner/publish.rs`) are pushed to `refs/turnout/incoming/<node>/<branch>`; `branches::received` creates or
fast-forwards, never overwrites, never touches one held by another node. A worktree that an agent switched pushes only its
own branch; the other HEAD is kept in `refs/turnout/worktree/<branch>`, and `return_to_branch` switches back at the next session start if clean.
`POST …/branches/pull {branch, way, reconcile}` brings origin into a branch with the same code as merge (`scheduler/merge.rs::merge_or_resolve`).
Merges seen in Git (`hub/src/observe.rs`, `git/observe.rs`): `observe` compares every branch with `seen_heads` and records in `branch_merges` each
branch whose tip came into a moved one, through a merge commit or a fast-forward of a branch that existed before (agents' `git merge` in folders,
merges on origin, pushes from anywhere); never the default branch or the receiver's parent coming in, nor a tip that came along with them. A branch
that arrives after the merge that took it is caught too; the first look reads what is in the default branch. `block_id` = the chat that has the
branch open, else the one at work on it (none for origin's). Nothing happens to the branch or its chats (a merge is not an end, see Merging) (`insert` upserts
over a seen one). Runs in `changed`'s task before `BranchesChanged`, at the end of `received`, and at the start of `graph`. `BranchGraph.moves`
(`ChatMove`, from `Moved` events: user moves and agents' switches) lets the timeline put a chat on its new branch from the move
(`model.ts`: `ModelChat.came`, the old branch drawn until then).
Sandboxes are not trusted (agents are root there and can speak as their node), so the Hub enforces: `blocks.sandbox_only` chats are only placed in
sandboxes unless the user moves them (`pick_node`); Git access only to projects with a chat on that node, pushes only to branches it holds and its
own side refs (`transport/git_stream.rs::sandbox_may_push`; the default branch is a branch like any other); only credentials its chats may have (`credentials::allowed`). New node-facing requests need the
same thought.
Sync visibility and mode (`protocol/src/sync.rs`, Hub `scheduler/sync.rs` + `settings.rs`, daemon `runner/sync_state.rs` + `cas_sync.rs`, web `lib/sync.ts`, `components/SyncNote.tsx`): "sync" is node folder <-> Hub
(Git + CAS), never origin. The node tracks per held branch folder a `BranchSync` (files changed since the last snapshot the Hub took, `unpushed_commits`, `waiting` = changed but not looked at,
`recorded_offline`, `SyncProgress {phase snapshot|pushing|uploading|committing|done|failed, blobs, bytes, error}`, `synced_at`) and reports it as `DaemonEvent::Sync` (never queued, throttled to 5/s,
resent in full by `CasSync::report_all` on connect). The Hub keeps the latest in memory only (`Scheduler::sync_states`, accepted from the branch's lease holder only), serves
`GET /projects/{id}/branch-sync` (`BranchSyncView[]` with node name/online/last seen) and emits `ServerEvent::SyncChanged`. **Sync now** = the existing `POST …/code/refresh` (`Scheduler::sync_branch` ->
`HubRequest::Snapshot` -> `sync_now` + `publish_branches`); progress arrives as the events. UI: `branchActions` item "Sync now", `SyncNote` (lane label, BranchPanel row, chat header, Code status bar and Changes), Explorer arrow on
unsynced files that the Hub already lists (new files are not on the Hub, so they show only in the note's hover list), colours per DESIGN.md "Sync Rule". **Setting** `hub_settings.sync_mode`
(`SyncMode::Automatic` default | `Manual`, `HubSettings.sync_mode`, `PATCH /settings`, Settings -> Hub): a Hub setting so it works from every device and is one thing for all nodes; sent in `Welcome.sync_mode` and
`HubRequest::SetSyncMode` on change (`CasSync::set_mode`; back to automatic syncs every watched folder at once). In manual mode only the debounce loop of `CasSync::watch` (it `scan`s: lists what differs, snapshots to the local store only), the
ref watcher of `publish.rs` (offering branches/tags) and the post-turn sync/publish in `Runner` stop; nothing else changes, because every other caller is something Turnout needs: `Snapshot` (code/refresh, so opening the Code page syncs), `FlushAndRelease`/`MoveToNode`/`leave`,
`DeleteFolder`/cleanup, `CommitBranch`, `ResetBranch`, `EditBranch`/edit sessions, `follow` after a fast-forward, checks (`check.rs`), switch/open/rename (`switch.rs`, `open.rs`, `rename.rs`), `cancel`/`stop`. Artifacts sync is separate and stays automatic. Work that is unsynced when
a node goes offline stays listed (with "last synced"); a sync that cannot reach the Hub records locally (`recorded_offline`) and `reconcile_offline` brings it later. The file watcher ignores `Access` events (our own `git status` reading HEAD restarted the sync forever).
Test `hub-tests/tests/hub/editing_tests.rs::manual_sync_waits_for_the_button`; unit tests in `sync_state.rs` and `lib/sync.test.ts`.
Live text (streaming): `daemon/src/runner/stream.rs` (pure, tested) turns ACP updates into `LiveChunk`s (text, thoughts, tool input while it is being
written, tool output) and, once something is finished, session events. Chunks skip outbox and databases (`DaemonEvent::Live` → `hub/src/live.rs`, in
memory → `ServerEvent::Live`); a chunk names the text's length before it, so overlaps and gaps are noticed. `BlockDetail.live` is the text so far for
whoever opens the chat meanwhile; UI: `lib/live.ts`, `timeline.ts::withLive`. Claude's commands come letter by letter from its raw stream
(`emitRawSDKMessages`), other agents' as soon as they name them. A tool call with an empty title is still being written. A WebSocket client that falls
behind is disconnected and reloads.
Turnout's tools for agents (`daemon/src/runner/tools.rs`): an MCP server on 127.0.0.1 with a token per chat, added to every ACP session whose agent
supports HTTP servers and `session/resume`. `status`, `open_branch`, `close_branch`, `switch_branch`, `move_to_node` →
`DaemonRequest::{Overview, OpenBranch, SwitchBranch, MoveToNode}` → `scheduler/moves.rs::{overview, agent_open, agent_switch, agent_move}`, where the rules are. `archive_branch` / `unarchive_branch` go through `AgentTool` (see Merging: Archive). Every branch has its own folder; `switch_branch` moves a **working** chat to the
one of another branch (`runner/switch.rs`), the agent `cd`s there, and its process is resumed there from the next turn on (`acp.rs::Resume`). No merge
tools: agents open a branch and use plain git. If an agent uses plain `git switch` instead, `Runner::settle` moves the chat (and whoever worked in that folder)
when its turn ends and puts the folder back; what it does during a turn is its business. Uncommitted work passes through `refs/turnout/carried/`.
If another chat still works in that folder, the folder goes back to its branch at once (`settle`/`give_back`: `git checkout`, uncommitted files stay there)
and only the chat moves; both get a note. If it can't (unfinished merge, git refuses), it stays a stray: both are told, and whoever finishes last takes
everybody along with all that is in the folder. Entering a branch (`switch.rs::enter`) drops it from the chat's open branches. Tests `hub-tests/tests/hub/switch_tests.rs`.
A branch that leaves a node leaves a clean folder. Sessions are remembered per chat and resumed after a daemon restart.
Open branches (`runner/open.rs`, `branch_locks`): `open_branch` gives a working chat the folder of another branch (made if needed) while it stays on its
own, for merging, committing or pushing there. Meanwhile no other chat starts on that branch (they queue) and the Hub doesn't merge it; if somebody works
there it waits up to 20 s, then says who. `close_branch` and the end of the turn sync the folder and send `DaemonEvent::BranchClosed` (through the outbox).
A merge left unfinished keeps the lock, with a note in the chat, until the chat finishes it; "Force unlock" is the user's way out. A chat that is
stopped, fails or moves loses its locks (`release_all`). `StartBlockSpec.open_branches` tells a restarted daemon what is open.
Moving a chat (`hub/src/scheduler/moves.rs`, `BlockAction::Move(MoveChat)`; UI `features/blocks/MoveControls.tsx`): to another branch (existing or
new, optionally with a copy of the uncommitted changes) and/or node, also mid-turn. `HubRequest::StopBlock` ends the agent quietly and syncs; a branch
that leaves its node is released at once (`FlushAndRelease`); an unreachable node is fenced (`lease_epoch` + 1). A branch is on one node at a time, so
moving to where others work on it elsewhere is refused. Sandbox → computer drops Full access to Auto.
Conversation (`hub/src/scheduler/conversation.rs`): messages are recorded and go to the agent with `StartBlock`, nothing else: one that is written while an
agent works waits at the Hub until that turn ends (`blocks.delivered_seq`), so it can still be changed, deleted or go to another agent. Every event knows the
message it belongs to (`SessionEvent.turn`; a message: itself), and the order of the conversation is turn by turn, then `seq`: `model::in_order` on the Hub
(`db::events::conversation`; pins too), `lib/timeline.ts::inOrder` in the UI. Don't read a conversation by `seq`: that is the order of arrival, for paging,
never reused. `Block.work` (`turn`, `harness`, `since`; null = nobody is at work) says what the agent is on; live text belongs there, later messages wait.
`PATCH harness` is always allowed and is for the next message; when that agent starts, the `Handoff` is recorded with it. `POST /blocks/{id}/rewind` removes a
message, later ones and all that belongs to them (files stay), optionally with new text; only an agent at work on one of them is stopped.
`PUT|DELETE /blocks/{id}/pins/{event_id}`. Send now (`scheduler/steer.rs`, UI `blocks/SendNow.tsx` + Ctrl/⌘+Enter in the composer): `POST /blocks/{id}/messages/{event_id}/steer` →
`SteerResponse {delivered, reason}`; `Scheduler::try_steer(block, event) -> bool` is the same for other callers. Under the scheduler lock the Hub sends
`HubRequest::Steer {messages}` (the waiting ones up to and including that message, in order) to the node, which sends `_session/steering` with
`idleBehavior: promptRequired` (`acp.rs::steer`, inline in the turn's select loop so the turn end can't overtake it). Only for agents whose `initialize`
says `_meta.steering.supported` (claude-agent-acp, codex-acp): the node reports it each turn as `DaemonEvent::Steering` → `Work.can_steer` (the UI hides the
button unless `true`). On `Ack` the Hub sets `delivered_seq` to the message and `Work.turn` to it, and the node's emitter begins that turn (`begin_turn`), so
everything the agent says afterwards belongs to the message (`db::events::given`) and sits right behind it in `in_order`, and the turn's end is reported
for it (the Hub ignores a `Completed` for an earlier turn once a later message is delivered). Anything else (another agent picked, no turn, adapter says
`promptRequired`/`startedNewTurn`, no steering support) leaves it waiting and the reason goes to the user. Test `hub-tests/tests/hub/steer_tests.rs`. No agent is handed a context: before a message its node sends `DaemonRequest::CatchUp {known, next}` and gets
`{kept, missed}` (`scheduler/transcript.rs`, pure: budget, first message and pins always in full). The node remembers per chat and agent which messages a
session was given and the cursor before each (`daemon/src/runner/memory.rs`): resume, `session/fork` at a cursor, or a new session with the transcript. What
nodes report about a message that was removed is ignored.
Several chats on one branch run at the same time, in one folder with one `PORT`; each has its own agent process.
Editing by hand (`scheduler/edit.rs` = who and how long, `edit.rs` = writing without a node, daemon `runner/edit.rs` = in the folder): `POST …/code/edit`
opens the one session of a branch (`edit_sessions`, counts in `active_count` like holds and locks; ends after `EDIT_SESSION_TTL_SECS` without a request),
`POST …/code/edit/{session}` saves all or nothing (`stale` = not what the edit started from; no edits = keepalive), `DELETE` ends it, `POST …/code/commit`
commits everything uncommitted. A node that has the branch writes the files (`HubRequest::EditBranch`, answers once the Hub has the snapshot; `NOT_FOUND` =
folder gone, the Hub takes the branch back). Without one the Hub makes the next snapshot itself (`created_by_node` NULL), after raising `lease_epoch` so that
a late node is quarantined. Lock order: `merge_lock` → `writing` (per branch) → `lock`. Whatever gives a branch to somebody or moves it must ask
`db::edits::on`.
Restoring a snapshot (`cas_sync.rs::restore`): once per arrival of a branch on a node (`cas_restored` = epoch:seq), also an empty one. What the folder still
had goes to `refs/turnout/carried/`. Folders of branches a node holds are watched from its start on (`Runner::follow_files`), not only while chats run.
Unfinished Git operations (`cas/src/unfinished.rs`, `protocol::cas::Unfinished`): merge, cherry-pick and revert travel with the manifest. Index, conflict
stages and the other parents are a synthetic commit at `refs/turnout/unfinished/<sha>` (a sandbox may only push one named after itself);
`branches.rs::{keep_unfinished, drop_finished}` keep and prune them. Rebase, am and bisect have `kept: None`: they stay in their folder, and whatever would
move or commit the branch is refused (`rpc_error_codes::UNFINISHED`). A manifest with `unfinished` or `modes` is never "empty" (`CasManifest::is_empty`).
`daemon/src/runner/reconcile.rs`: `start_merge` begins the merge for a conflict chat (`StartBlockSpec.merge`); `Told` adds what Git is in the middle of below
the next prompt, unless the agent left the folder like that itself. `git.rs::commit_all` concludes a resolved merge with all its parents and refuses while
conflicts are left; without a node the Hub does the same (`hub/src/edit.rs`), merges only.
Deleting branches (`scheduler/cleanup.rs`, CLI `turnout branches usage|delete`): `GET …/branches/usage`, `POST …/branches/delete` (`folders | branch`). Nodes
do `HubRequest::{MeasureFolders, DeleteFolder}`: save to the Hub, rename to `.deleted-*`, forget, delete. Offline nodes: `folder_removals`, retried each tick.
A row in `deleted_branches` refuses pushes, snapshots and prompts. Code that starts work on a branch calls `Scheduler::usable`; where the user asks for that
name again, `revive` or `bring_here`. Whatever occupies a branch must be reported in `Scheduler::in_the_way`. Blobs: anything that refers to one must be in
`CasManifest::blob_hashes()`, or the sweep (`gc.rs`) deletes it after 1 h; `BlobStore::contains` refreshes a blob's age. Deleting a project doesn't delete its
folders on nodes.
Approvals: `SessionPayload::ApprovalReq.options` are `ApprovalOption {id, name, kind}` (`ApprovalKind`, from ACP); the UI shows the agent's own answers, `allow_once` first.
Actions without a choice (`approve`/`reject` from the CLI) take the option of the fitting kind (`scheduler/ops.rs::resolve`).
Effort (`model::Effort`, `Block.effort`, `None` = the agent's default): set through the agent's ACP config option of category `thought_level`
(`runner/acp.rs::{effort_option, nearest_effort}`; a missing step becomes the nearest one, with a note in the chat). Steps per agent for the UI:
`lib/format.ts::EFFORTS`. `AgentConfig` (access, step, effort) is applied to live sessions before each turn; `ConfigureBlock` changes effort mid-turn.
Code browser (`hub/src/code.rs`, `api/code.rs`): `GET /projects/{id}/code/{files,file,commits,diff}` and `POST …/code/refresh` (asks the
branch's node to sync, waits ≤20 s). `local` = the Hub's branch tip with the latest snapshot laid over it; snapshot entries that were committed
since are dropped. `origin` = `refs/remotes/origin/*`. Env files are listed, their contents are never returned.
Node roles: `--no-runner` / `--no-executor`, or `run_chats` / `host_sandboxes` in `settings.json` (settings win; sandboxes are always
runner-only). A computer with neither still starts: it can be a route. Being a route needs no flag. `pick_node` ignores a pin to an online node without a runner.
Repo setup (`daemon/src/runner/mod.rs::run_setup`): `setup_cmd` runs in the workspace before the first prompt, once per workspace, again after a
failure or when the command changes; the agent starts even if it fails. Output, a broken `.turnout.toml` and agent crashes are Turnout **notes**:
`ToolCall` events with `raw.turnout` (`SessionEmitter::note`), never `AgentMsg` (the Hub reads an `AgentMsg` as "prompt answered").
Retry after `failed` or `stopped` (by the user) resends the last prompt (`Scheduler::replay`).
Workspaces: sandboxes keep one clone per branch, `<code_root>/<repo>-turnout/<slug>`. If `<repo>` there is another project's or the user's own folder, the project's
folders are called `<repo>-<end of its id>` (`WorkspaceManager::dir_name`); what is in the way of a checkout is moved aside, never deleted. `WorkspaceManager::ensure` keeps a branch's recorded folder while that branch is checked out there (renames keep their folder). Commits sync without a file change (the watcher also watches
the git dir's `logs/`); a rewritten branch is pushed to the Hub with `--force-with-lease`.
Child processes (`daemon/src/child_env.rs`): agents, terminals and setup never inherit `TURNOUT_*` or anything else defined in Turnout's `.env`
that is Turnout's own (`GITHUB_TOKEN`, `DATABASE_URL`, `RUST_LOG`). A new kind of child process must do the same.
Agent setup (`hub/src/api/access.rs`, `daemon/src/agent_config.rs`): `GET /agent-access`, `PATCH /agent-access/{harness}` (null removes
an entry) edit the encrypted harness profiles and only ever return names. `GET /nodes/{id}/agent-config` +
`POST …/agent-config/import` copy an allow-listed set of config files from a node. Env goes to every node, files only to sandboxed ones.
`protocol/src/agent_setup.rs` holds what Hub and daemon share: login files and variables, MCP parsing per agent (`canonical_mcp`), hashing,
masking. `GET /agent-access/{harness}/sync` sends `HubRequest::InspectAgentSetup` (hashes keyed with a nonce per node); `GET …/entry` uses
`ReadAgentEntry`, masked on the node. Import paths may be `mcp:<name>`. Instructions go with the ACP session on computers and into the agent's file
in sandboxes (`runner/profile.rs`).
**Agents** (`HarnessKind`): `claude_code`, `codex`, `antigravity`, `opencode` (OpenCode, `opencode acp`, the user's own config and models in `~/.config/opencode/`; no sign-in is required (free models), `auth.json` and provider keys are the optional login; ACP: steering, `session/resume`, HTTP MCP, effort as `thought_level`, modes `build`/`plan`; asks questions itself; not a task reviewer).
Only real products with their own CLI and native ACP are agents (never a renamed entry that points ACP at another agent); each was probed live with `initialize` + `session/new` (an HTTP MCP server in it) from a scratch install, Without a login `session/new` fails for most, so what they offer after one is marked. Newer ones (npm / binary, version probed 2026-12-17):
* `kimi` (Kimi Code 2.10, `@moonshot-ai/kimi-code`, `kimi acp`; home `~/.kimi-code/` = `KIMI_CODE_HOME`: `AGENTS.md`, `mcp.json`, `config.toml`; login `kimi login` → `credentials/oauth/kimi-code.json` (path from its source, not seen), or `KIMI_API_KEY`): resume + fork + HTTP MCP; modes `default`/`auto` (never ask)/`yolo` (ask when needed)/`plan` (from its docs: `session/new` needs a login, so modes and its `thinking` option, which is not `thought_level`, are not seen live).
* `copilot` (GitHub Copilot CLI 1.0, `@github/copilot`, `copilot --acp`; `~/.copilot/` = `COPILOT_HOME`: `copilot-instructions.md`, `mcp-config.json`, sign-in in `config.json`; env `COPILOT_GITHUB_TOKEN`/`GH_TOKEN`/`GITHUB_TOKEN`): steering supported, HTTP MCP, **no `session/resume`** (so no Turnout tool server, which needs it); modes are URLs ending `#agent`/`#plan`/`#autopilot` (`acp.rs::preferred_modes` matches the part after `#`), what it asks about is the config option `allow_all` (`off`/`auto`/`on`, set from the permission mode by `acp.rs::allow_all`); effort is a start flag, no `thought_level`.
* `grok` (Grok Build 1.0, `@xai-official/grok`, `grok agent stdio`; `~/.grok/` = `GROK_HOME`: `AGENTS.md`, `config.toml` with `[mcp_servers.*]`, login `auth.json`; env `XAI_API_KEY`): resume + HTTP MCP, effort `reasoning_effort` (`thought_level`: low..xhigh), no modes. `session/new` needs `authenticate`: `xai.api_key` with `_meta.headless` (`acp.rs::auth_attempts`), else `cached_token` (the advertised `grok.com` opens a browser and hangs). Its npm postinstall copies the binary into `~/.grok/`.
* `qwen` (Qwen Code 0.30, `@qwen-code/qwen-code`, `qwen --acp`; `~/.qwen/` = `QWEN_HOME`: `QWEN.md`, `settings.json` with `mcpServers` (`httpUrl` = HTTP), login `oauth_creds.json`; the key/base URL/model come from `OPENAI_API_KEY`+`OPENAI_BASE_URL`+`OPENAI_MODEL` or its settings): resume + HTTP MCP, modes `plan`/`default`/`auto-edit`/`auto` (a classifier)/`yolo`, no effort, no steering. Driven through a Hub + node against a fake OpenAI server (one chat completed).
* `cursor` (Cursor CLI 2026.12, `cursor-agent acp`, a standalone download; `~/.cursor/{mcp.json,cli-config.json}` = `CURSOR_CONFIG_DIR`, login `~/.config/cursor/auth.json` (macOS `~/.cursor/auth.json`) or `CURSOR_API_KEY`; `authenticate cursor_login` is always needed): HTTP MCP, **no resume**, modes `agent`/`plan`/`ask` (Turnout uses `agent` and `plan`), no effort, no global instruction file (`profile::has_instruction_file`: its instructions go with the session, also in sandboxes). Shares much of its code with Grok Build but is its own product.
Skipped after the probe: **Cline** (`cline --acp`: no `mcpCapabilities`, so neither Turnout's tools nor the user's MCP servers, and no `session/resume`), **Goose** (needs `GOOSE_PROVIDER` just to start a session, keeps keys in the system keyring, no `session/resume`, no effort), the legacy `kimi-cli`. None of the new five was driven with a real account (no logins on this machine).
Sandboxes (`protocol/src/sandboxes.rs` = contract + route table; Hub `sandboxes/`, `scheduler/sandboxes.rs`, `api/sandboxes.rs`, `db/sandboxes.rs`; daemon
`executor/`; tests `hub-tests/tests/hub/sandbox_tests.rs`): every way to get a sandbox is a `SandboxBackend` (`GET /sandbox-backends`), driven through one
Hub trait (`sandboxes::SandboxBackend`: probe, create, destroy, status). **API backends** (Incus, Proxmox) are rows in `sandbox_backends`, configured on
the Hub (`POST|PATCH|DELETE /sandbox-backends[/{id}]`, `POST …/test` → `BackendTestResult`; delete refused while sandboxes exist); secrets
(`client_cert`, `client_key`, `token_secret`) are sealed (AAD `turnout/sandbox_backend/v1/<id>`) and only their names come back (`secrets_set`). Each has
a `BackendRoute`: `direct` (the Hub's own socket or URL) or `via_node {node_id, target}` (`route.rs`): the Hub listens on loopback and every connection
becomes a `StreamHeader::Forward {target}` stream that the node pipes to exactly that `host:port` or unix socket. Nodes refuse every target that no
backend names (`executor/forward.rs`; the list comes in `Welcome.forward_targets` and `HubRequest::ForwardTargets` whenever backends change);
sandboxes refuse all. Only computers are routes. An `https` URL with an IP address through a node needs `server_cert` or `insecure_tls`. Status is
probed (cached 30 s): `ok | unreachable | misconfigured | route_offline`. **Executors** (Firecracker; `docker` is only an enum value) run on a
computer: nodes advertise `NodeCapabilities.executors`, the Hub lists each as backend `<node>/<kind>` (URL-encoded in paths) and drives it with
`HubRequest::{ExecutorProvision, ExecutorOp}`. `POST /sandbox-backends/{id}/provision {name, template, vm}` mints a join token, makes the node row
(`Node.sandbox_backend`, tier sandboxed) and creates the guest. **Guests** get the Hub URL (backend `hub_url`, else `TURNOUT_HUB_GUEST_URL`, else the
HTTP address if not loopback), the Hub's endpoint and the token in `/etc/turnout/turnoutd.env` (`GuestBootstrap::env_file`; Incus by file push + exec,
Proxmox through the QEMU guest agent because its API can't upload cloud-init snippets, Firecracker through MMDS) and run `guest.rs::bootstrap_script`,
which fetches `turnoutd` as a tar (`bin/`, `lib/`, launcher) from public `GET /api/v1/guest/turnoutd?arch=` (Bearer = the unused join token; from
`TURNOUT_GUEST_DAEMON_DIR`, else the Hub's neighbour for its own arch). `ServerEvent::SandboxBackendsChanged` → UI reloads. `PATCH /projects/{id}` renames.
Project delete is refused while a chat is running.

Hub-internal seam (`crates/hub/src/state.rs`, frozen): `AppState { config, db, events, nodes: NodeRegistry, repos: RepoStore, vault: BlobStore }` and trait `DaemonHandler` (implemented by `scheduler::Scheduler`, called by `transport`).
Hub router (`api::router_with(state, Arc<Scheduler>)`): public `/health`, `/auth/login`; everything else (incl. `/ws` and `proxy::api_routes()` PTY/VNC/TCP sockets) behind `auth::require_auth` (Bearer → `?token=` → `turnout_session` cookie). **`proxy::preview_routes()` owns the root fallback** (host `<branch>.<project>.<preview_domain>` → reverse proxy to workspace `PORT`; otherwise SPA from `web_dist`; unknown `/api/v1/*` → 404). Never add a second fallback in `api/mod.rs`.
Scheduler seam: trait `scheduler::Dispatch` (prod `RegistryDispatch(NodeRegistry)`, tests `MockDispatch`); handlers reach it via `Extension<Arc<Scheduler>>`. Placement only considers `online` nodes.
GitHub seam: trait `github::GithubApi` (prod `HttpGithub`, built per call by `github::client_from_state`, `None` without `GITHUB_TOKEN`). PR actions in `api/projects.rs::pr_action` call `github::{draft_pr, push_and_open_pr, address_reviews_context, fix_ci_context}` and fall back to plain `git push` / generic prompts when GitHub isn't configured.
Git-over-iroh contract: Hub runs `git <svc> --stateless-rpc [--advertise-refs]` (raw protocol v0); daemon `runner/git_proxy.rs` (loopback smart-HTTP, `turnout` remote) prepends `# service=git-<svc>` pkt-line + `0000` flush on `info/refs` and gunzips request bodies.
Daemon-internal seam (`crates/daemon/src/executor/mod.rs`): trait `Executor`, `ProvisionSpec`, `detect()`.
Block lifecycle (daemon `runner/acp.rs`): each prompt turn → `running`; turn end with an empty queue →
`completed` (Hub releases the hold, lease stays sticky on the node). `POST /blocks/{id}/prompt` on a completed
block re-submits it; `Runner::start_block` reuses the block's idle ACP session if alive. The daemon never emits
`UserPrompt` events (the Hub records them). A failed agent leaves its reason in the chat as an `agent_msg`. Chats that were working when
the daemon died are reported `failed` on its next start (`local_cache::take_interrupted`). They also get a note in the chat. Bare mirrors are never unborn (`RepoStore::ensure_initial_commit`);
daemon anchor checkouts keep a detached HEAD so all branches live in `<repo>-turnout/<slug>` worktrees.
Desktop seam (`crates/daemon/src/lib.rs`): `smart_attach(cfg) -> Attach::{External, InProcess(DaemonHandle)}`.
Daemon paths (`config.rs`, XDG on every OS): `config_dir()` = `~/.config/turnout` (`settings.json`), `state_dir()` = `~/.local/state/turnout`
(`node.key`, `local_cache.db`, `blobs/`, `profiles/`, `firecracker/`, `daemon.lock`), `runtime_dir()` = `$XDG_RUNTIME_DIR/turnout`, else the state
dir (`daemon.sock`). `TURNOUT_HOME` puts all three in one folder (dev, sandboxes), `TURNOUT_RUNTIME_DIR` moves only the socket (sandboxes:
`/run/turnout`). Use these methods, never `cfg.home`. `daemon.lock` allows one daemon per state dir even when sessions disagree on the socket.
The Hub is a system service and stays on FHS `/var/lib/turnout`.
Daemon local settings (`config.rs::{LocalSettings, SettingsStore}`): `<config_dir>/settings.json` (`node_name`, `code_root`,
`worktree_root`, `hub_url`, `cas_debounce_ms`) overlays env/CLI at startup; folder changes apply live, the rest set
`restart_required`. `worktree_root` ⇒ worktrees at `<worktree_root>/<repo>/<branch-slug>` (default `<code_root>/<repo>-turnout/`).
Daemon IPC ops (`ipc.rs`): `get_settings`, `update_settings {patch}` (empty string / `0` clears an override),
`inspect_local_dir {path}` → `LocalDirInfo`, `local {query}` → what this computer has, read-only (`local_view.rs::LocalQuery`, tagged `what`:
`overview` → projects (cached from `StartBlock`, else named after the folder) + branch folders (tip, uncommitted count) + chats it ran; `events
{block_id}`; `tree|file|diff {project_id, branch, commit?}` in the shapes of the Hub's `code/*`, from the folder (`git status`/`ls-files`/`diff`,
ignored files and links out of the folder refused, `locked` says read-only); `commits {project_id, branches}` → `LaneCommits`; `artifacts`,
`artifact_file` (base64) from the artifacts folder; 30 s timeout). Desktop Tauri commands (`crates/desktop/src/main.rs`): `get_local_settings`,
`update_local_settings {patch}`, `inspect_local_dir {path}`, `pick_folder {title}` (macOS osascript, Linux portal via `rfd`), `daemon_status`,
`hub_address` (configured Hub, default `http://127.0.0.1:7878`), `local_view {query}` (IPC `local`, else read from `local_cache.db` directly).
Desktop (`crates/desktop`) loads `.env` via dotenvy (like hub/daemon/cli), builds `DaemonConfig` from env, and polls the
daemon's IPC `status` every 5s: tray label + `daemon_status` IPC (`DaemonStatusView { mode…, hub_online, node_id }`) show Hub connectivity.
Node join / enrollment (`daemon/src/hub_client.rs::run` + `enroll.rs`; Hub side `scheduler/daemon.rs::hello_inner`):
the Hub accepts `Hello` with a valid one-time `join_token` (new node) **or** a known `node_id` whose stored
`endpoint_id` matches the iroh peer (reconnect, no token). The daemon sends a join token only when it has never
joined (no `node_id` in `local_cache.db`) or the Hub rejected its `node_id`: configured `TURNOUT_JOIN_TOKEN` first,
else **auto-enroll** — mint one via `POST /nodes/join-tokens` with `TURNOUT_HUB_URL` + `TURNOUT_API_TOKEN` (never persisted).
Hub endpoint resolution: `TURNOUT_HUB_ENDPOINT_ID` → `TURNOUT_HUB_ENDPOINT_FILE` → `GET {TURNOUT_HUB_URL}/api/v1/health`.
**iroh paths** (`hub/src/transport/mod.rs`, `daemon/src/link.rs`, contract `protocol/src/link.rs`): both ends use the n0 preset (n0 relays +
n0 DNS/pkarr, which publishes only the relay URL; iroh 1.7 has no mDNS). A node dials the Hub's id **with direct addresses**: the loopback
`<data_dir>/hub.addrs` next to its endpoint file (same computer), plus `HealthResponse.addrs` whenever `TURNOUT_HUB_URL` is set (the Hub's
current addresses on every interface, kept live from `Endpoint::watch_addr`, re-read on every reconnect). So a LAN is direct from the first
packet and works with no internet; without addresses (endpoint id only) the connection starts through a relay and needs the internet,
then holepunches to direct. Measured on an Incus bridge: direct ≈0.1 s to connect; id only: relay (220 ms rtt), direct 0.1 s later,
LAN-only never; node IP change migrates in ≈1 s without reconnecting; Hub restart → reconnect ≈1.2 s; a node asleep > 30 s is dropped
(idle timeout) and reconnects ≈1 s after waking. `transport_config()` raises concurrent bi-streams from iroh's 100 to `MAX_STREAMS` (1024)
on both ends (every PTY, VNC, preview TCP connection, forward, Git and blob transfer is one; at 100 the next `open_bi` waited); the rest
(keep-alive 5 s, idle 30 s) stays iroh's. Path changes are logged on both ends ("iroh path selected" / "hub path selected");
`GET /nodes/links` → `NodeLink {node_id, path: direct|relay, via, rtt_ms}` per connected node, shown on the Nodes page under the state
("Direct, 2 ms" / "Through a relay, 48 ms", `nodeTree.ts::linkWords`, polled every 5 s). `TURNOUT_HUB_IROH_PORT` binds that UDP port on IPv4
and (if possible) IPv6, for a firewall rule; 0 = random per start, which is fine because nodes re-read `/health`.

Desktop window (`crates/desktop/src/connect.rs`): shows the web UI **bundled into the app** (`frontendDist` = `apps/web/dist`, Tauri's own
protocol, origin `tauri://localhost`), never the Hub's: it opens with or without a Hub. The UI calls the Hub cross-origin at `hub_address` (the Hub
always allows the app's origins, `hub/src/api/mod.rs::DESKTOP_ORIGINS`; the token is a Bearer from localStorage, WebSockets take `?token=`).
Capabilities: `capabilities/default.json` for the bundled UI; `TURNOUT_DESKTOP_URL` (Vite, `make dev-desktop`) gets `UI_PERMISSIONS` at runtime
(a test keeps both equal), so a new Tauri command goes in `build.rs`, `generate_handler!`, `default.json` and that list. The desktop crate doesn't
compile without `apps/web/dist` (`make web-dist`). Debug builds write the page's console to stdout. `main.rs` builds the
window (`"create": false`), because `target="_blank"` links need a handler: `links.rs` hands web and mail addresses to the user's browser (portal).
Window buttons follow the desktop. macOS floats its own (`titleBarStyle: Overlay`). On Linux `window_buttons` (`crates/desktop/src/titlebar.rs`) has GTK draw
them with the user's theme, in the order and on the side of `gtk-decoration-layout`; `WindowChrome.tsx` shows those images, or our own
glyphs if a theme draws nothing. They are drawn in an offscreen window embedded in the app's, which gives them its scale (else GTK takes the theme's 1x pictures
and enlarges them); at a fractional scale on Xwayland, on a second X connection at the next whole scale (`sharper`), and made smaller. `WindowChrome.tsx`
sizes and places them in whole screen pixels (`device`), or WebKit resamples them. `titlebar.rs` sends the page a `window-buttons` event when the theme or the scale changes, and the page asks again. `WindowControls` only keeps
room in a bar; the buttons themselves are drawn over dialogs (`z-[60]`), so keep other layers but menus and toasts below that. GTK 3 has whole scales only: at 1.25 the page is drawn at 2 and the compositor shrinks it.
On Wayland GTK only reads GNOME's settings, so `follow_desktop` applies `gtk-3.0/settings.ini` (KDE) where those are unset, and
watches it. Test window looks on Wayland, not only under Xvfb: they get their settings from different places. There is no Windows build (the daemon needs Unix sockets).
Previews (`hub/src/proxy.rs`; the UI has no Preview tab for now, the addresses work): `<branch>.<project>.<preview_domain>`, and always
`<branch>.<project>.localhost:<hub port>`. WebSockets (live reload) pass through.
With nothing listening, browsers get a page that says which port to use and keeps retrying.

Artifacts (`hub/src/artifacts.rs`, daemon `runner/artifacts.rs`, contract `protocol/src/artifacts.rs`): one synced folder per project, current state only,
never in Git. Routes: `GET /projects/{id}/artifacts`; `GET|PUT|DELETE …/artifacts/file?path[&base]` (raw bytes, ETag = `"<Artifact.hash>"`, `CSP: sandbox` except PDFs; stale `PUT` →
409 `stale`); `POST …/artifacts/move`; `POST …/artifacts/view` → token `{project}.{expires}.{mac}` (BLAKE3 keyed from `TURNOUT_SECRET_KEY`, 4–8 h); public
`GET /artifacts/view/{token}/{*path}` (sandbox CSP without same-origin, `no-referrer`). Per file: same → nothing; `base` current → accepted; stale edit → the Hub
keeps its version and stores the other at `conflict_path` (" 2"…, never overwrites); stale delete → newer stays; edit of something deleted → edit wins.
Followers in memory (`FollowArtifacts`, forgotten on disconnect); changes go to all followers but the sender (`ArtifactsUpdated`) + `ServerEvent::ArtifactsChanged`
+ `SessionPayload::Artifact` once per turn and path for the chat that did it. Sandboxes: only projects with a chat there. GC keeps artifact blobs. Daemon: folder
`.artifacts` next to the branch folders (`WorkspaceManager::artifacts_dir`, env `TURNOUT_ARTIFACTS` via `WorkspaceInfo::env()`); atomic writes; attributed when
exactly one chat of the project was busy; flushed at turn end. `AGENT_NOTE` goes with the session or the first prompt; in sandboxes into instruction files.
Attachments (`PromptRequest`/`CreateBlockRequest`/`RewindRequest.attachments`, must exist, else 400): `resource_link` always, image / embedded text per the
agent's `promptCapabilities`, plus a line naming the absolute paths. Plans = `.md` in `plans/` (or front matter `kind: plan`). CLI `turnout artifacts ls|cat|put|rm`.
Task lists (`protocol/src/plans.rs`, daemon `runner/stream.rs::Track::plan`, Hub `scheduler/plans.rs` + `db/blocks.rs`, web `lib/plans.ts` + `blocks/Plan.tsx`): the daemon advertises
the client `plan` capability, so agents send `plan_update {plan:{type:"items", planId, entries}}` / `plan_removed {planId}` (Claude's TodoWrite/Task tools = `plan`, a
subagent's checklist `plan:<parent tool call>`; Codex's `update_plan` = `codex-structured-plan`; the legacy `plan` update, one list per session, is id `plan`). Markdown plans
(`type: "markdown"`: ExitPlanMode, Codex plan mode) are not task lists and are ignored. `SessionPayload::Plan {plan_id, session_id, entries}` is the whole list (`session_id` = a
native subagent's child session; empty `entries` = removed), recorded only when it changed (`Stream` and the Hub, `Scheduler::plan_unchanged`); the latest event per
(session, id) is how a list is now (`lib/plans.ts::currentPlans`). `Block.plan: Option<PlanSummary {done, total, current}>` is the chat's own list (session none, id not
`plan:`), read with the block from the latest `plan` event (so rewinding keeps it right), no extra table. Catch-up transcripts hold only the latest of each list. UI: `PlanPanel`
pinned above the message bar ("Plan 3/7 · entry", `.shimmer` while the chat works; opens into all entries: dash = done, moving bar = being done, open square = to do), one
`PlanLine` per change on the track ("Plan: 4/7", opens into that snapshot), a native subagent's list on its own track, other lists (no track to show them on) as closed rows under
the panel; "3/7" in the sidebar row and on the timeline sheet of working chats. Questions use number keys (the first choice field) and Enter (Ctrl+Enter in a text area).
Questions (`protocol/src/questions.rs`, Hub `scheduler/questions.rs`, daemon `runner/questions.rs`): the daemon advertises `elicitation.form/url` at initialize;
`elicitation/create` → `SessionPayload::Question` (choice with `other`, text, number, boolean; or a `url`); the user's `BlockAction::Answer` → `HubRequest::AnswerQuestion`
(second answer 409); a node that was away asks with `DaemonRequest::Answers`. While one is open the chat is `needs_approval`; a message written meanwhile declines
it; stop, move and turn end close it with a note. Agents without their own way (`asks_by_itself`: not Claude) get the `ask` tool (waits 10 min; a later
answer goes as the next message). Catch-up transcripts carry questions and answers. CLI `turnout block answer`. Daemon `serde_json` uses `preserve_order`.
Media (`protocol/src/media.rs`, daemon `runner/media.rs`, Hub `api/media.rs`): image/audio/resource blocks of an agent's message or of a tool's result and
resource links become `SessionPayload::Media {hash, mime, name, source: sent|artifact|file|link, caption, tool_call_id}`; `stream.rs` emits `Out::Blob` first,
which the emitter puts in the local store and the vault (`media::keep`); base64 never stays in a tool call's `raw` (`media::strip`). Turnout's `show(path,
caption)` tool does the same for any file. `GET /blocks/{id}/media/{hash}` serves only hashes of that chat's media events, images/audio/video sandboxed,
anything else as a download; `gc.rs` keeps them.
Native subagents (the harness's own: Claude's Agent/Task, Codex threads; `docs/Subagents.md`): the daemon advertises `clientCapabilities.subagents` at initialize
(`acp.rs::init_params`). A `subagent_update` announces a child session (title, description, `capabilities.cancel`, `state`); `stream.rs::Stream::update_from(session, …)` keeps
a `Child` per session id: its own `Track` (text, tool calls; thoughts are dropped), `parent` (nested children), prompt and result from `session_message`s between it
and its parent. Nothing of a child is an `AgentMsg`/`ToolCall` (the Hub reads `AgentMsg` as "prompt answered"): `SessionPayload::Subagent` (the whole state, re-sent
when it changes; the latest row per `session_id` counts), `SubagentMsg`, `SubagentTool`; live text carries `LiveChunk/LiveItem.subagent`; media of a child is dropped.
Adapters announce a child before its traffic, send whole `session_message`s, hide the launching Agent call, and children may outlive the parent's turn (their events come
after it). Stop: `BlockAction::StopSubagent {session_id}` → `Scheduler::stop_subagent` → `HubRequest::CancelSubagent` → `AcpCmd::CancelSubagent` → `session/cancel` on the
child (only ids the stream knows). Children are never prompted (ACP forbids it). Catch-up transcripts (`transcript.rs`) say one line per child with its result, no traffic.
UI: `lib/timeline.ts` makes one `subagent` item with `inner` (`SubItem`: agent, tool, nested subagent; `withLive` routes live text there), `blocks/Subagent.tsx` draws
it as a closed line (logo, title, state word, Stop) that opens into a nested `.track`; tests `__tests__/Subagents.test.tsx`.
Git hosts (`hub/src/forge/`): GitHub, GitLab (incl. self-hosted) and Gitea/Forgejo over reqwest; `Project.forge`/`repo` derived from origin; `PullRequest`
replaces `GithubPr`; `/git-hosts` routes (UI `GitHosts.tsx`, `lib/forge.ts`); `origin` is the real upstream, `DaemonEvent::OriginMoved`. Poll: `TURNOUT_ORIGIN_POLL_SECS`.
**Who talks to origin**: the Hub's own `git` (fetch, push, `ls-remote`; all in `git/refs.rs::net`, never asks) with Git host tokens over https and,
over ssh, the Hub's SSH key (`git/ssh.rs`: `<data_dir>/ssh/git_key{,.pub}` + `known_hosts`, made or checked with the system `ssh-keygen`, passphrase-less;
used with `IdentitiesOnly`, `IdentityAgent=none` and trust on first use; without one the Hub user's own ssh setup). `GET|PUT|DELETE /git-ssh-key`
(`GitSshKey` = public half only; `PUT {private_key: null}` makes an ed25519 key), UI `features/settings/GitSshKey.tsx` under Settings → Hub. A folder's own
remote (`Ssh::Folder`) keeps the folder's ssh setup. Nodes fetch origin in their folders with their own keys (`workspace.rs::link_origin`).
**Changing the origin**: `PATCH /projects/{id} {origin_url}` (missing = keep, `null`/`""` = none; `branches::set_origin`): refused with 400 unless the Hub
reaches it (`RepoStore::check_remote`); then the mirror's remote is switched and `refs/remotes/origin/*`, `seen` and folder refs, pull requests and
`origin_sync_state` are dropped, and it fetches. The Hub's branches stay; a branch that is only the empty seed commit (`RepoStore::is_seed`) takes origin's
(`fast_forward_branch`). Node folders follow at the next chat start: `ensure_origin` replaces an origin that is the Hub's or the one Turnout set
(`turnout.origin` in the folder's git config). UI: project menu "Set origin…"/"Change origin…" (`ProjectsView.tsx::OriginModal`).

Repo check (`daemon/src/runner/check.rs`): after a turn the user didn't stop, the node runs `.turnout.toml` `check_cmd` in the branch folder with the
workspace env, in its own process group (10 min, killpg, last 64 KiB, ANSI stripped), once nobody else works there, and reports to every chat that waited. New
work, a fast-forward or the branch leaving stops it; skipped when the last run passed and commit + snapshot are unchanged. `SessionPayload::Check` (same
`check_id` for `running` and the end) → `db::checks` → `BranchLane.check`; live output `LivePart::Check` (`Live::clear` keeps it, `forget` drops it); a finished
check is news in catch-up. UI `blocks/CheckRun.tsx` (Send to agent = quote), `graph/BranchCheck.tsx`. Tests `hub-tests/tests/hub/check_tests.rs`.
Commit (`hub/src/scheduler/commit.rs`, UI `features/commit/Commit.tsx`): `POST …/code/commit {branch,message,push}` → `CommitOutcome` (`committed` | `queued`);
while an agent works there it waits in `pending_commits` (`BranchLane.pending_commit`, `DELETE …/code/commit?branch=` cancels) and `schedule()` runs it first
once the branch is free. `POST …/code/commit/suggest` → `HubRequest::SuggestCommitMessage` to the holder (one-shot ACP in `runner/oneshot.rs`: empty temp folder,
no MCP, permissions refused, quickest model, 20 s), else `protocol::commit_message::fallback`. Typed text is never overwritten. Keep one-shot code out of `acp.rs`. The suggestion may name `groups` (`CommitSuggestion.groups`, parsed from a `Groups:`
section by `oneshot.rs::parse_suggestion`, at least 2, only changed files); the commit dialog then offers *Split into N commits*, a chat on the branch
(`features/commit/split.ts::splitRequest`) that commits them one by one without changing code.
Working with others (`hub/src/collab.rs`, `git/collab.rs`, `scheduler/collab.rs`, `db/collab.rs`, daemon `runner/{follow,rename}.rs`, `protocol/src/collab.rs`):
before `StartBlock` the Hub fetches (≤ every 30 s, waits ≤ 15 s) and fast-forwards a clean branch. `BranchLane.incoming` = origin's new commits with authors;
"Bring in" (`POST …/branches/pull`, `way`) rebases in the mirror (merge-tree per commit) when the own commits are on no origin ref and have no merge, else merges
(conflicts → `merge_or_resolve`); another choice is remembered in `project_bring_in`. Nodes follow a rewritten Hub branch only if theirs is what they last
pushed and clean. `merged_into` also covers squash/rebase merges (checks the parent, then the default branch). `BranchLane.restack` + `POST …/branches/restack` (`rebase --onto`). `git branch -m` in a
folder → `DaemonRequest::RenameBranch` renames every row in `db/collab.rs::NAMED` (not PR rows). Nodes push new tags (`BranchGraph.tags`); `MeasureFolders` →
`Folders(FolderInfo{bytes, stashes})`. Origin is fetched in the background (`workspace.rs::link_origin`, own process group); whatever moves or deletes a folder
stops the fetches under it first (`WorkspaceManager::{remove, stop_fetches}`, `heal_checkout`).
Desktop scale (`crates/desktop/src/scale.rs`): under KDE Wayland with a fractional `[Xwayland] Scale` in kwinrc (and no `GDK_BACKEND`), GTK uses X11 and the
page is zoomed by scale ÷ GTK scale (window, minimum size, `titlebar.rs` buttons too), following changes; otherwise unchanged.
WebKitGTK already zooms by `gtk-xft-dpi`/96 (KWin sets 96 × scale), so `set_zoom` gets only the rest (`scale.rs::webkit_zoom`); `scale::zoom()` is the total.

Credentials (`protocol/src/credentials.rs` presets + DTOs; Hub `credentials.rs` store, `api/credentials.rs`, `db/credentials.rs`, `scheduler/credentials.rs`
rules; daemon `runner/credentials.rs`, `logins.rs` (Use my login, checks), `mask.rs`): one encrypted store for tools' and agents' logins (Settings → Credentials,
`#/settings/credentials`, `CredentialsSettings.tsx`). Values never leave the Hub except to a chat's node; the API returns names only. Each chat has
`$TURNOUT_CREDENTIALS` (private, RAM-backed, removed with the chat): `home/`, `env` (`CLAUDE_ENV_FILE`), `git-credentials`, `ssh-key`; sandbox Git reads them via
`credential.helper`/`core.sshCommand`. Auto credentials come with `DaemonRequest::ChatSetup`, which also carries the agent's profile and login (no
`FetchHarnessProfile`). Agents use the `credentials` / `request_credential` tools; ask → `credential_req` card (`blocks/CredentialRequest.tsx`) →
`POST /blocks/{id}/credential-requests/{r}` → `HubRequest::Credentials`. Sandboxes only get credentials allowed in sandboxes, for their own chats' projects.
Values handed out are masked in `HubLink::emit`. Agents' logins are credentials with an agent preset (always auto); `adopt_agent_logins` moves them out of
harness profiles at Hub start. Use my login starts on ask. Any new place that hands a credential out must go through `credentials::allowed`. Turn end, stop and move close open requests with a note (`stop_waiting_for_credentials`, from `close_questions`); they stay answerable and an
answer goes with the next message (the card turns quiet, `stopped`). Removals that can't be delivered wait in `credential_removals`
(`Scheduler::finish_credential_removals`, each tick). Live text holds back an end that could start a value (`mask.rs`), so values split across pieces never
show. A request the agent stopped waiting for is replaced by a new one when it asks again (`timeline.ts`: `replaced`). Agent variables refuse logins
(`credentials::login_variable`): they belong in Credentials.

Voice (`protocol/src/voice.rs`, Hub `voice.rs`, `api/voice.rs`, `db/voice.rs`; tests `hub-tests/tests/hub/voice_tests.rs`): one cloud provider for every
device, `VoiceProvider::{Openai, Xai, Openrouter}` (endpoints and suggested models in the enum). `GET|PUT /voice` (`VoiceSettings`, `SaveVoiceSettingsRequest`:
`provider: null` = off; a missing `key` keeps the stored one only while the provider stays; the key is sealed with `TURNOUT_SECRET_KEY`, AAD
`turnout/voice/v1/<provider>`, and never returned, only `key_set`/`ready`). `POST /voice/transcribe?language=&prompt=` takes the raw recording (≤ 25 MB, the
type is sniffed) and forwards it as multipart (`prompt` and `language` before `file`, which is last, as xAI wants) with the Hub's key → `TranscribeResponse`; `prompt` (what was said
before a piece of live dictation; the last 600 characters are kept) is forwarded only if `VoiceProvider::takes_prompt` (OpenAI), never to xAI/OpenRouter; provider errors are 409 with the
provider's words. Tests point the Hub at a fake provider with `Extension<voice::VoiceBaseUrl>` on the router.

Slash commands (`protocol/src/commands.rs`, Hub `db/commands.rs` + `scheduler/commands.rs` + `api/commands.rs`, migration 0039, daemon `runner/acp.rs` + `memory.rs`, web `lib/commands.ts` +
`features/commands/{CommandMenu,useAgentCommands}`; tests `commands.rs`/`memory.rs` units, `hub-tests/tests/hub/commands_tests.rs`, `lib/commands.test.ts`, `__tests__/Commands.test.tsx`): typing `/` at the start of a message bar
(`Composer.tsx`, `ChatComposer.tsx`) opens a menu (arrows, Tab completes, Enter completes unless the name is whole and takes nothing, Esc closes until the text changes).
**Agent commands**: the daemon takes `available_commands_update` out of the session's updates (`acp.rs`, own session only; `protocol::commands::parse_available` reads the v1 shape and v2 `type: command|skill`,
drops duplicates, cuts descriptions at 400) and sends `DaemonEvent::Commands {harness, commands}` (never queued: `hub_client.rs::emit`) → `db::commands::set` per (node, harness) → `ServerEvent::AgentCommandsChanged` only when
the list changed. `GET /agent-commands?harness=&node_id=&block_id=` → `AgentCommands` (node: given, else the chat's hold node, lease holder or target; else the latest from any node; else empty), so an idle chat, a new chat and a
chat offline (client GET cache) all have a list. The agent runs a command only when it is the **only** text of its prompt (verified live: `claude-agent-acp` concatenates text blocks, so `["/context","extra"]` became
"/contextFrom Turnout: extra" and did not run), so in `acp.rs` a turn whose first message is a command sends just that text (attachments line aside); further messages go as the next turn (`queue.push_front`), and what the
session missed (`input.missed`, `owed`) and `Told` notes wait for the next non-command turn. `Input::command()` = `split_command`. `withQuotes` puts quotes after text that starts with `/`.
**Turnout's own** (`lib/commands.ts::TURNOUT_COMMANDS`, run in the browser, never sent): `/clear` (chat only), `/plan` `/build` `/review` (the steps: completing puts the instruction in via `typeDraft`), `/stop` (chat only,
while it runs), `/agent <name>` (next message's agent: `updateBlock` / the bar's remembered choice), `/effort <level>` (hidden when the agent has its own `effort`). **Collisions**: Turnout's names win and shadow the agent's
(opencode's `/review`); everything else of the agent's stays its own (`compact`, `context`, `model`, skills, which agents already list as commands: there is no `/skill` of ours). Text after a runnable command is the message
(`/clear start with the tests`); a bad argument toasts and the draft stays. **`/clear`**: `POST /blocks/{id}/clear` (`Scheduler::clear`): only an idle chat (planned/completed/failed/stopped, no `work`, no undelivered
message; else 409) gets a `SessionPayload::Cleared` event (`cleared`; ordered like a handoff, shown as one quiet line "Cleared. The agent starts over, and doesn't see what is above", the chat stays fully visible). `CatchUp`
ignores everything up to the last marker (`commands::after_clear`), and when the node's `known` messages lie before it the answer has `reset: true`: the node drops its live session and starts a new one (never resume or
fork), which gets only what came after. Rewinding past the marker removes it. Files and branch are untouched.
**What agents advertise** (probed live with `session/new`): Claude (`claude-agent-acp` 0.117) ~60 incl. `compact <optional custom summarization instructions>`, `context`, `code-review`, `effort`, `model`, plugin and user skills; no
`clear`. OpenCode: `init review goal automation compact opencode report browser` + skills, no hints. Codex, Kimi, Copilot, Grok, Qwen, Cursor, Antigravity: not probed (not installed or no login); whatever they send is taken
the same way.

Steps (`model::StepKind`, daemon `runner/steps.rs`, web `lib/steps.ts`, `blocks/StepPicker.tsx`): one per message (`UserPrompt.step`, `step` on
prompt/create/rewind requests); a plain chat has none. `StartBlockSpec.step` = the last message's step, or `reconcile` for a chat with a reconcile message
(see Merging; `Block.reconciling`). Plan and Review run in the agent's plan
mode; Claude's `ExitPlanMode` in a Plan step is saved to `plans/<slug>.md` and answered "keep planning"; Build keeps the chat's access and answers `ask` and ACP
questions itself ("decide, record under *Decisions*"); Turnout's `verdict(ok, problems[])` tool records `SessionPayload::Verdict` (review steps only). The live-session path of `Runner::start_block` must refresh `BlockState.step` (`ask`/`verdict` read it). The
picker puts the step's instruction into the text (editable); Build attaches the latest plan; `/plan` `/build` `/review` typed work too; `?step=build`.
Undo points (`hub/src/history.rs`, `scheduler/undo.rs`, `db/undo.rs`, `git/history.rs`, `api/history.rs`; tests `history_tests.rs`): every move of a branch
other than forward keeps the old tip at `refs/turnout/undo/<branch>/<ms>` plus the snapshot if it was taken on that tip (30 days; `gc.rs` and `drop_finished`
keep what they refer to). `GET|POST /projects/{id}/branches/undo` lists and goes back (`HubRequest::ResetBranch` on the holder, else the Hub; refused like a
merge). Anything new that moves a branch backwards must call `history::keep` (collab's rebase and restack do: "Before a rebase"). Origin:
`refs/turnout/seen/<branch>` = what both had last; `BranchLane.origin_rewritten` replaces ahead/behind and `incoming`; `POST …/branches/rewritten
{choice: replay|take_theirs|keep_mine}`; replay = `RepoStore::replay` (one function, shared with collab), conflicts → reconcile chat told to `git rebase
--onto`. Push (`history::push`) uses force-with-lease against `seen` only when rewritten here and origin == seen; never `--force`. Rewind:
`RewindRequest.restore_files` puts the branch back to the message's `message_states` row (`GET /blocks/{id}/rewind?event_id=` previews what that undoes).
Daemon `cas_sync::restore` of an empty snapshot resets to the Hub's tip; `cas_sync::reset` handles `ResetBranch`. UI `graph/GoBackDialog.tsx`.

Tasks (`protocol/src/tasks.rs`, Hub `scheduler/tasks.rs` + `db/tasks.rs` + `api/tasks.rs`, UI `features/tasks/{Task,TrialView}.tsx`, pure `lib/tasks.ts`):
`CreateBlockRequest.task {goal, review, limit}` makes a Build chat on a new branch that Turnout keeps at work round by round. After each turn the node's check
(`SessionPayload::Check`, or `DaemonEvent::CheckSkipped`) decides. Red: an automatic round message. Green: a commit "Round N: goal", then a reviewer if
`review`, else done. The limit or the same failure/problem twice → `NeedsYou` (`why`, `open`); `POST /blocks/{id}/task {continue|finish}`, and a user message
also starts a round. Done writes `plans/<plan>.report.md`. While checking or reviewing, the worker stays `running` without a hold. The reviewer is a hidden
chat (`Block.reviewer`, table `reviews`, not in graphs or the sidebar) on the same branch, step Review, another installed and logged-in agent if any
(`reviewer_for`); it gets goal, plan, check and diff but not the conversation, answers with `verdict`, and its problems go back word for word. Try N×
(`POST /projects/{id}/trials`, `GET /trials/{id}`, `POST /trials/{id}/keep`, UI `#/projects/:id/tries/:trial`): N tasks on `<branch>-n`; a hidden reviewer
compares them (`verdict.pick`); keep deletes the others through `cleanup` (`force`). `resume_tasks` runs at Hub start.
Reviewers are read-only by permission: Review steps run in plan mode, the daemon refuses edit/delete/move permission requests during them
(`acp.rs::refusal`), and `runner/readonly.rs` notes a reviewer's folder at turn start and puts it back at turn end (reset, clean, re-apply the snapshot;
ignored files stay) with a note. Reviewer turns don't run the check (`BlockState.reviewer`). Timeline and chat header show rounds with
`features/tasks/Rounds.tsx`.

Subagents and orchestration (`protocol/src/agents.rs`, Hub `scheduler/agents.rs` + `db/agents.rs`, daemon `runner/agents.rs`; plan and research in
`docs/Subagents.md`, whose roles/read-only/depth-1 parts the user overruled): a subagent is **just a chat started by another chat**; no roles, no read-only
modes, and working in the same folder as the parent is allowed. `Block.started_by {chat, detached}` (`agent_chats`; `detached` = a normal top-level chat,
labelled as started by that chat; else shown under its parent: the UI builds the tree from `started_by` over the graph's blocks); `Block.family_paused`.
Tools in the per-chat MCP server (`runner/agents.rs` definitions + `INSTRUCTIONS`, which tell agents to use these instead of their harness's own subagents,
git worktrees or hidden folders) → `DaemonRequest::AgentTool {block_id, tool, call, args}` → `Scheduler::agent_tool`: `spawn {task, title?, agent? ("other" =
another vendor, `reviewer_for`), effort?, branch? ("this" default | "new" = `<parent>-<title>` made by `moves.rs::branch_for_agent` | a name, made if missing),
uncommitted?, node?, context? ("brief" | "fork" = parent's transcript via `agent_chats.fork_*`), persistent?, detached?}`, `wait {chats?, any?}` (holds ≤ 45 s, then "end your turn,
you are woken once"), `message {to: id|parent|subagents|family, text}`, `read {chat, full?}`, `chats {filter?}`, `stop {chat}` (own descendants only), `report {text}`;
`status` also prints family and limits left. **One-shot vs persistent**: a subagent is one-shot unless `persistent: true` (detached implies
persistent; `Block.started_by.persistent`, rows from before 0036 are persistent). A one-shot is finished once it is completed/failed/stopped and not
at work (`branches::finished_one_shot`); `message` from an agent to a finished one-shot is refused ("…was a one-shot subagent and is finished, so it can't
be written to. `spawn` a new chat…"; in a group send it is skipped), the user may still write in it. The branch `spawn` made for a one-shot
(`agent_chats.made_branch`, only a branch spawn created) is deleted whole by `scheduler/tidy.rs` through `delete_branches` (`branch`, never `force`, not on
origin) once it is finished, nothing it started works or reports to it, no other unfinished chat is on the branch, and `would_lose` is empty (no
uncommitted files, no unfinished operation, no commit in no other branch). Tried at the child's turn end (`child_ended` → `tidy_soon`) and each tick
(`tidy_subagent_branches`: again when the project's branch tips change, else every 60 s). Otherwise kept, and the parent is told once (`told_kept`): in the
report (`branch_note`), else appended to a held report, else a Notice that doesn't wake it. The chat rows stay; the graph drops lanes whose only chats are
finished one-shots and that have no hub/origin branch or lease, and lists those chats in `BranchGraph.cleaned_up`. `spawn` is idempotent per (parent, `<token>:<JSON-RPC id>`); branch/node follow the golden rule (a branch is on one node;
holder wins, a conflicting `node` is refused); child permissions = the parent's, `sandbox_only` inherited and enforced. No `model` argument: Turnout has no per-chat model.
Messages are `SessionPayload::AgentMessage {from, to, from_title, to_title, text, kind: message|report|notice, steered}` recorded in **both** chats. In the
recipient it is a message like the user's (`db::events` `MESSAGE` filter: `prompts_after`, `given`, `latest_message`; `conversation::message` turns it into a
`UserMessage` headed "[Message from the chat … Not from the user.]"; `append_event` gives it its own turn), so it is delivered with `StartBlock`, idle chats start
(`reach`), working ones get `try_steer` (`scheduler/steer.rs`; `steered` is set on the event afterwards) else it waits for the turn end. Never the user's consent:
no tool answers approvals, questions or credential requests. Reports: when a non-detached subagent's turn ends (`apply_block_status` → `turn_ended` → `child_ended`),
its `report` text or last answer + diff stat is a `held_reports` row; `flush_reports` turns held rows into events when the parent is idle and not still waiting for
other children (`agent_waits`; a satisfied wait fires once; `wait` itself consumes held reports it hands over), waking the parent once with all of them. A user
stop (`ops.rs::cancel_with`) cascades to non-detached children (`stop_below`) and tells the parent unless it was the parent that stopped it. Chats of a sandbox only see
and write to their own family (`may_reach`). Limits (`AgentLimits`, Hub setting `agent_limits` via `GET/PATCH /settings`, defaults depth 3, 10 running per chat, 40
per family, 200 agent-started turns): enforced in `spawn`/`message`; at the turn limit the family is paused (`agent_families.paused` → `Block.family_paused` on every
chat of it, tools refuse, nothing is woken) until the user writes in any chat of it or `POST /blocks/{id}/family/continue` (any member). Tests: `core_tests.rs` (end),
`hub-tests/tests/hub/agents_tests.rs` (real node, scripted agent calling the tool server with curl; its one-shot branch is
deleted for real). One-shot tests at the end of `core_tests.rs` (flag, refused message, deleted when nothing new, kept until merged, persistent kept).

**Change policy:** change whatever needs changing (see the rule at the top). After
changing anything UI-facing, register new types in `turnout_protocol::specta_types()`, run
`make bindings`, commit `bindings.ts`, and update §5 here. Any `i64` exported to TS needs
`#[specta(type = specta_typescript::Number)]`; `serde_json::Value` needs
`#[specta(type = specta_typescript::Unknown)]`.

## 6. Conventions

* SQLite: Hub uses `sqlx::query!`/`query_as!` (compile-time checked; run `make db` first).
  Daemon uses runtime `sqlx::query` (different schema). New Hub tables → new numbered file in
  `migrations/hub/` (never edit applied migrations). PRAGMAs are set in connect options.
* Errors: `anyhow` in binaries/glue, `thiserror` in libraries; Hub API returns `ApiErr` → `ApiError` JSON.
* Logging: `tracing`; `RUST_LOG` from `.env`.
* Git is always the system `git` binary via `tokio::process::Command`.
* Secrets never logged; harness profiles encrypted at rest (ChaCha20-Poly1305, `TURNOUT_SECRET_KEY`).
* Tests: unit tests next to code; Hub DB tests use `db::test_pool()` (in-memory, migrated).
  Hub API/scheduler tests in `crates/hub-tests/tests/hub/core_tests.rs` (`harness()` + `MockDispatch`);
  iroh/git/proxy end-to-end in `integration_tests.rs` next to it (all modules of one test binary).
* Tests that run `git commit` must pass `-c commit.gpgsign=false -c tag.gpgsign=false` (the
  dev host signs commits globally via an SSH agent; unsigned config keeps tests hermetic).
* W3 modules (`transport`, `git`, `github`, `proxy`) use runtime `sqlx::query`; W2 modules use
  compile-time `query!` macros.
* Gate before committing: `make lint test` must pass.
* Commit signing: commits are signed through an SSH agent (Bitwarden). When it is not reachable (`ssh-add -l` fails, e.g. the
  user is logged in over SSH), commit unsigned with `git -c commit.gpgsign=false commit`; never change the git config.

## 7. Dev credentials & configuration

All in **`.env`** at the repo root (gitignored, `chmod 600`; quote values with spaces, or dotenvy silently drops that line and the rest); template with docs in
`.env.example`. Regenerate with `rm .env && make env`.

| Variable | Purpose |
|---|---|
| `TURNOUT_ADMIN_USER` / `TURNOUT_ADMIN_PASSWORD` | single-user Hub login (`POST /api/v1/auth/login`, web UI) |
| `TURNOUT_API_TOKEN` | static bearer token for CLI/curl (`Authorization: Bearer …`) |
| `TURNOUT_SECRET_KEY` | 32-byte hex key encrypting harness profiles |
| `GITHUB_TOKEN` | optional; Hub-only GitHub credential |
| `DATABASE_URL` | Hub SQLite (Makefile forces absolute `.dev/hub/hub.db`) |
| `TURNOUT_HUB_HTTP_ADDR`, `TURNOUT_HUB_DATA_DIR`, `TURNOUT_WEB_DIST`, `TURNOUT_PREVIEW_DOMAIN`, `TURNOUT_CORS_ORIGINS`, `TURNOUT_ORIGIN_POLL_SECS`, `TURNOUT_HUB_IROH_PORT` (UDP, v4 + v6; 0 = random) | Hub config (`crates/hub/src/config.rs`) |
| `TURNOUT_HOME` (unset = XDG dirs), `TURNOUT_RUNTIME_DIR`, `TURNOUT_HUB_ENDPOINT_ID`, `TURNOUT_HUB_ENDPOINT_FILE`, `TURNOUT_JOIN_TOKEN`, `TURNOUT_NODE_NAME`, `TURNOUT_ISOLATION_TIER`, `TURNOUT_CODE_ROOT`, `TURNOUT_WORKTREE_ROOT` | daemon config (`TURNOUT_WORKTREE_ROOT` optional: `<root>/<repo>/<branch>`; `settings.json` overrides env) (`crates/daemon/src/config.rs`); `TURNOUT_JOIN_TOKEN` only used for the first join / re-join; relative `TURNOUT_HOME`/`TURNOUT_CODE_ROOT`/`TURNOUT_HUB_ENDPOINT_FILE` resolve against the loaded `.env`'s dir (`DaemonConfig::resolve_paths_from_env_file`) |
| `TURNOUT_NO_RUNNER`, `TURNOUT_NO_EXECUTOR` | daemon role: `1` = never run chats / never run sandboxes here (default: both; neither = route only) |
| `TURNOUT_HUB_GUEST_URL`, `TURNOUT_GUEST_DAEMON_DIR` | Hub: the address guests reach it at; folder with `turnoutd` per arch (`<arch>/turnoutd` or `turnoutd-<arch>`) |
| `TURNOUT_HUB_URL` + `TURNOUT_API_TOKEN` (daemon/desktop) | Hub discovery via `/health` + auto-enroll when not joined and no `TURNOUT_JOIN_TOKEN` (`crates/daemon/src/enroll.rs`) |
| `TURNOUT_PTY_RING_BYTES`, `TURNOUT_CAS_DEBOUNCE_MS`, `TURNOUT_HEARTBEAT_SECS`, `TURNOUT_RECONNECT_MAX_SECS` | daemon tuning (defaults 64KiB / 2000 / 15 / 60) |
| `TURNOUT_HARNESS_CMD_<KIND>` | override harness ACP command (e.g. `TURNOUT_HARNESS_CMD_CLAUDE_CODE`, `_CODEX`, `_ANTIGRAVITY` = `agy acp`, `_OPENCODE` = `opencode acp`, `_KIMI` = `kimi acp`, `_COPILOT` = `copilot --acp`, `_GROK` = `grok agent stdio`, `_QWEN` = `qwen --acp`, `_CURSOR` = `cursor-agent acp`; `runner/acp.rs`) |
| `TURNOUT_FC_{KERNEL,ROOTFS,BIN,JAILER,USE_JAILER,UID,GID,CHROOT_BASE,VCPUS,MEM_MIB}` | Firecracker executor (`executor/firecracker.rs`; KERNEL + ROOTFS required) |
| *(set by daemon in workspaces)* `PORT`, `API_PORT`, `DB_PORT`, `TURNOUT_PORT_OFFSET`, `TURNOUT_SLOT_ID`, `TURNOUT_PORT_RANGE_START/_END`, `TURNOUT_VNC_PORT`, `TURNOUT_PROFILE_DIR` | per-block env (not configured by users) |
| `TURNOUT_HUB_URL` | CLI target; desktop: the Hub to talk to (the sign-in page's Hub address and Settings → This computer override it) |
| `TURNOUT_DESKTOP_URL` | desktop only: load the UI from here instead of the Hub (`make dev-desktop` sets Vite) |

## 8. Phase 2 workstreams & file ownership

Each workstream only edits files it owns. Shared files (`Cargo.toml` deps, `crates/protocol`,
`state.rs`, `executor/mod.rs` trait, migrations 0001/0002) are frozen except as noted;
need a new dependency? Add it to the crate's own `Cargo.toml` **and** note it in your
summary (root `[workspace.dependencies]` edits are allowed).

| WS | Scope | Owns |
|---|---|---|
| **W1** | CAS + compute providers + CLI | `crates/cas/**`, `crates/hub/src/sandboxes/**`, `crates/daemon/src/executor/firecracker.rs` + body of `detect()`, `crates/cli/**` |
| **W2** | Hub core: DB, API, auth, WS, scheduler, crypto | `crates/hub/src/{main,lib,config,error,auth,crypto,ws}.rs`, `crates/hub/src/{api,db,scheduler}/**`, `crates/hub/tests/**`, new `migrations/hub/0003+`, `crates/protocol/src/{api,events}.rs` |
| **W3** | Hub integrations: iroh transport, bare Git, GitHub, proxy | `crates/hub/src/{transport,git,github}/**`, `crates/hub/src/proxy.rs`, `crates/protocol/src/rpc.rs` (primary owner) |
| **W4** | Daemon runner + hub client + local cache + IPC | `crates/daemon/src/**` except `executor/firecracker.rs`, `migrations/daemon/**`, `rpc.rs` (coordinate with W3) |
| **W5** | Web UI (PWA) + Tauri desktop | `apps/web/**` (except generated `bindings.ts`), `crates/desktop/**` |

Only one agent at a time runs `make bindings`; whoever changes `crates/protocol` regenerates
and commits `bindings.ts` in the same commit.

## 9. Status log (append newest first)

* **Slash commands**: `/` in a message bar lists Turnout's commands (`/clear`, `/plan` `/build` `/review`, `/stop`, `/agent`, `/effort`) and the agent's own
  (what it advertises over ACP, kept on the Hub per node and agent, so idle chats, new chats and the offline cache have the list). `/clear` records a marker and the agent starts over
  with a new session. Verified live with `claude-agent-acp` through a Hub + node (69 commands, `/context` runs as a command, `/clear` then `/context` made a fresh session) and in Chromium,
  light and dark. **Not tested:** commands of Codex, Kimi, Copilot, Grok, Qwen, Cursor (not installed), touch, the desktop window.

* **Merged is not over; archive is a choice**: merging a branch no longer ends it (no `merged` chat status, no read-only chats, the line goes on and a second
  merge draws a second curve); archiving is its own action (menu, merge dialog option, CLI, agent tools) that hides without deleting and undoes itself when work
  comes back. Old `merged` chats became `completed` (migration 0038). **Not tested:** the screen in light and dark (checked by tests only), real agents calling the tools.

* **Offline first**: the desktop app bundles its own UI (no start page, nothing loaded from the Hub) and opens without a Hub; it reads
  this computer's projects, branch folders (files, diffs, commits), artifacts and chats through the daemon (`local` IPC, chats cached
  in `local_cache.db`). Browsers keep every answer in IndexedDB and the service worker keeps the shell. One quiet top-bar line says
  so, controls that need the Hub are greyed, drafts survive, and the UI switches back by itself when the Hub answers. Fixed: the
  service worker never served its cached scripts (CORS `Vary: origin`). Verified live: the desktop app under Xvfb (Hub down from the
  start, Hub started mid-session → sign-in, Hub killed → chat, timeline, code, artifacts from the folders; light and dark) and
  Chromium (Hub killed after the first load, reload, back without a reload). **Not tested:** macOS window, a phone, offline hand edits
  (not built: files are read-only offline).

* **iroh on a LAN**: nodes dialed the Hub's id with no addresses unless they shared its computer, so a LAN node always started through an n0
  relay and never connected without the internet; and at 100 open streams per connection (iroh's default) the next PTY, preview connection
  or forward waited. Now `/health` serves the Hub's live direct addresses and nodes dial them (direct from the first packet, LAN-only works),
  streams go to 1024, path changes are logged and the Nodes page says "Direct, 2 ms" / "Through a relay, 48 ms" (`GET /nodes/links`),
  `TURNOUT_HUB_IROH_PORT` binds IPv6 too. Measured with a Hub and a node in two Incus containers, internet on and blocked (numbers in §5
  "iroh paths"). **Not tested:** two physical machines on Wi-Fi, a real laptop sleep, a Hub whose own IP changes, IPv6-only networks.

* **Sandbox backends**: Incus and Proxmox moved from the daemon into the Hub, configured in the app with sealed secrets, reached directly or
  through a computer that forwards bytes only to configured targets; Firecracker stays on nodes as an executor; one `SandboxBackend` trait;
  guests download `turnoutd` from the Hub with their join token. "Provider" role gone (`--no-executor`, `host_sandboxes`). Tested against a fake
  Incus (unix socket and TCP, direct and through a real node). **Not tested:** a real Incus, Proxmox or Firecracker host, TLS client
  certificates, the guest bootstrap in a real VM.

* **Faster builds, all tests green on macOS and Linux**: cold `cargo build --all-targets` 129 s → 58 s (CPU 889 → ~310 s), test builds after an
  edit 15–25 % faster. Dependencies unoptimized (BLAKE3 excepted) and never stripped; aws-lc and the second reqwest gone (reqwest 0.13 on
  iroh's ring provider via `tls::http()`, own Incus socket lookup instead of `incus-client`); the Hub's 8 integration-test binaries are one
  (`crates/hub-tests`), which also frees the Hub's unit tests from waiting for the daemon; nextest kills hung tests after 3 min. Fixed:
  Nix's `strip` made proc-macro dylibs that macOS 27 refuses; on macOS every scripted-agent test failed or hung (GNU-only `sed \|`) and a
  credentials test counted the system's git helpers; one test needed Python. Tried and dropped: lld on macOS (can't read the macOS 27
  SDK), `-Zthreads` (<0.1 s), optimizing runtime crates only. Verified: `make lint test` on macOS; `make build-rust` + all targets +
  `make test-rust` (443/443) in a Linux container.

* **Tasks, reviewer, Try N×, Reconcile as a step**: Task = Build with goal, check, reviewer and a round limit, a commit per green round, report artifact;
  a hidden reviewer of another agent; Try N× with a compare view; Reconcile steps in any chat, Bring together… for several branches (preview, fewest
  conflicts first, drag a branch onto another), keep up to date with a base. A QA pass ran everything from today live (two nodes, scripted agent,
  Chromium) and fixed renamed branches, lost steps on live sessions, silent restarts and pixel breaks. **Not tested:** real agent accounts, sandboxes,
  the desktop window, a phone; reviewers are read-only by instruction only.

* **Credentials, steps, undo**: one encrypted credential store (presets, Use my login on ask, per-chat private folder, request card, masking; agents'
  logins moved into it); Plan · Build · Review as steps on a plain chat (old kinds and plan mode removed); undo points with Go back to…, push with lease,
  rewritten history on origin, rewind that also puts files back. **Not tested:** any of this live with real agents; screenshots of the new cards and dialogs.

* **Check after every turn, commit button, working with others, crisp pixels**: `check_cmd` runs after each turn and its result is on the chat and the
  lane; Commit with a suggested message (or after this turn); fetch before a chat, "N new commits" with rebase or merge, restack, squash detection, renames,
  tags; lines on whole screen pixels and the desktop app drawn natively at KDE's fractional scales. Fixed: background fetches raced folder deletion.
  **Not tested:** live runs of commit, rename and following a rewritten branch; the desktop window on the real screen (typing, IME, clipboard, two monitors).

* **Artifacts, whiteboard, attachments, questions, git hosts, code page**: one synced artifacts folder per project with a tab that opens plans, Markdown,
  HTML, whiteboards (Excalidraw), Mermaid, media and tables; files attached to messages from disk or the artifacts; agents ask questions and wait (Claude's own
  tool, `ask` for the others); GitLab and Gitea/Forgejo next to GitHub; code page with only the file browser, Material file icons, VS Code fonts and colours.
  Verified with a real Hub, two nodes and a scripted agent (artifacts sync, conflicts, offline edits, questions across a Hub restart), Forgejo in podman,
  Chromium at 1440/390 in both themes. **Not tested:** real agent accounts, sandboxes, PDFs/SVG in a browser, a real GitLab, the desktop window.

* **Conversation you can change, code page with an editor, timeline with zoom, deleting branches, merges that travel**: rewind (edit or delete messages), pins,
  quotes, maths, switching agents without a hand-off; editing by hand under a branch lock; branch and folder clean-up with blob GC; unfinished merges are synced
  with everything Git knows about them. Removed: Preview tab, hand-off dialog, "files changed" lines, settled undo. Chats that the user stops are `stopped`, not
  `failed`. Fixed: a project could take over or delete the user's own folder of the same name in the code root; files weren't followed after a daemon restart; a
  second chat on a branch could restore an old snapshot over fresh work. Plans: `docs/{Git,Artifacts,Credentials,Modes}.md`. Verified live with a Hub, two nodes
  and scripted agents (rewind, switch mid-turn, parallel chats, edit, restart, move, conflict → move → finish → merge, delete) and in Chromium.
  **Not tested:** real agent accounts, sandboxes, GitHub remotes, macOS, the desktop window, a real phone.

* **Own look, light and dark** — `DESIGN.md`: ink interface, colour as information, shapes and words instead of dots and pills, ruled lists instead of
  cards. Approval options carry their kind, so there is one Reject. Rebuild and restart Hub, daemon and desktop together. Checked in Chromium at 1440 and
  390 px in both themes, with contrast and tap targets measured. **Not tested:** light mode in the desktop window, a permission request from a real agent.

* **XDG paths** — the daemon and desktop app follow the XDG base directories instead of `~/.turnout` (no migration: unreleased); sandbox socket in
  `/run/turnout`, jailer default `/var/lib/turnout/jailer`. Also fixed: the UI stayed black on macOS (`Diff.tsx` next to `diff.ts`).

* **Timeline through time, all branches, reconciliation, forms, agent setup** — every local and origin branch, branches without a chat, dirty
  work signal, agent merge/pull with `auto_finish`; `components/form`; Settings → Agents with logos and Compare nodes; Antigravity; sandboxes
  limited to their own chats' branches, projects and logins. Fixed: instructions never reached agents on computers; Codex API keys and Gemini MCP
  servers were ignored; local-model chats could silently use a cloud model. Verified live with a scripted agent in Chromium: conflict → agent →
  automatic merge, one-server import, and in an Incus container the push/read limits and branches made there. **Not tested:** chats with real
  accounts, real GitHub remotes, Firecracker, Proxmox, macOS, the desktop window with the new UI. `docs/Turnout_MCP.md` is a plan.

* **Runner / provider roles, code browser, repo setup** — Nodes page and Settings split by role; provider-only and runner-only nodes; Code page;
  `docs/Environments.md`. Fixed: a second branch in one sandbox worked on the first one's branch; agents and terminals inherited Turnout's own
  secrets; `setup_cmd` never ran; plain and amended commits did not sync; Retry sent no prompt; a failed destroy left a sandbox stuck; chats
  pinned to a node that stopped running chats waited forever. Verified live with a scripted ACP agent: provider-only node → Incus container →
  two branches, uncommitted work moving from the computer into it, the Code page in Chromium. **Not tested:** a logged-in Claude chat in a
  sandbox, Firecracker, Proxmox, macOS.

* **Standalone desktop, working previews** — the desktop app no longer needs Vite (start page → Hub-served UI, least-privilege capability for
  that origin); `make app`. Previews never worked out of the box (no port in the URL, unresolvable `turnout.local`): now `*.localhost`,
  IPv6-only dev servers, WebSocket pass-through and an explanatory page. The terminal uses the user's login shell, not `$SHELL` (wrong inside
  `nix develop`). Verified in the real app under Xvfb with a Vite project: start before the Hub, sign in, preview, live reload, terminal.

* **Merging, agent setup, sandboxes, frameless desktop** — branch merge/push/compare with agent conflict resolution, Settings → Agents,
  Incus containers + VMs that come online by themselves, New chat page, portal pickers, single top bar, no native window frame.
  Fixed: Incus detection hung on the user socket (sandboxes were invisible); projects could not be deleted after a chat; pushes to a
  local-folder origin were refused; git remotes went stale after a daemon restart; chats stayed `running` after one. Verified live on an
  isolated Hub + node (merge, conflict → agent → approve, config import, container + VM chats up to the agent login, window drag / maximize /
  resize / close under Xvfb). **Not tested:** Firecracker, Proxmox, the macOS window, the Linux folder portal. Hub, daemon and desktop must be
  upgraded together (new RPC variants).

* **Settings, local import, Nodes copy (Stages 1–3)** — Hub: `0004_hub_settings.sql`, `GET/PATCH /settings`
  (`hub::settings` overlay used by preview proxy, GitHub poll, project creation), `DELETE /harness-profiles/{id}`, TS
  export of profile upsert types, local-path `origin_url` import. Daemon: `settings.json` + `TURNOUT_WORKTREE_ROOT` +
  IPC `get_settings`/`update_settings`/`inspect_local_dir`; desktop Tauri commands + native folder picker. UI: Machines →
  Nodes everywhere (incl. BlockView node pill/tooltips, preview, empty states), Nerd Font xterm, `Chat · Plan · Task`
  pill, Local folder import, two-tab `#/settings`. Tests: `SettingsView.test.tsx` (browser notice, Tauri load/edit/save
  + restart banner, profile add/delete, Hub settings PATCH), mode-pill kinds, local-folder import — vitest 75/75, Rust
  190 passed; `make db`, typecheck, `pnpm build`, fmt/clippy/tsc, `cargo check -p turnout-desktop` green. Note:
  `make check-bindings` diffs against git, so it fails until `bindings.ts` (additive +51 lines, regen stable) is committed.

* **Horizontal timeline + project-locked sidebar** — project page is now a horizontal scrollable branch timeline
  (`graphLayout.ts::layoutGraph`: `lanes/nodes/edges/forks/merges/ticks/composer/nowX/width/height`; deprecated
  vertical aliases `HEADER_H`/`SECTION_GAP`/`ROW_H` removed). Sidebar locks to the active project with settled-chat
  drawer (`store/settled.ts`); Settle/Reopen in BlockView, Settle/Unsettle on timeline nodes. Sidebar `+ New chat`
  from a chat page now opens the composer via `takePendingNewChat` on `ProjectView` mount. Tests: layout (timeline,
  merge-back, settled compaction/hiding, composer + ghost fork, empty project), `Sidebar.test.tsx`, Settle/Reopen,
  timeline Settle/Unsettle, pending new-chat handoff — vitest 68/68; `make lint` + `pnpm build` green.

* **Live E2E pass (real `turnout-hub` + `turnoutd` + `claude-agent-acp`)** — flows: empty project chat on `main`,
  follow-up + WS stream, fork `feat/smoke` + CAS snapshot to vault, PTY over WS, project with a local `origin_url`;
  plus empty-origin, legacy-unborn-mirror, daemon-restart and Hub-restart probes (21/21). Bugs fixed:
  1. *Unborn HEAD* (`git rev-parse HEAD … ambiguous argument 'HEAD'`): new projects without origin (or with an empty
     origin) had a bare mirror with no commits. `RepoStore::ensure_initial_commit` now seeds an unsigned empty
     "Initial commit" (author/committer `Turnout <turnout@localhost>`) on `default_branch` + points `HEAD` at it;
     called from `POST /projects`, `github::refresh_origin` (re-init) and `scheduler::engine::build_spec` (heals
     legacy unborn mirrors before every StartBlock). Daemon/CAS tolerate a truly unborn HEAD anyway:
     `runner/git.rs::head_commit` → `""`, `resolve_start` → `Option` (worktree `--orphan -b` / clone
     `symbolic-ref`), `cas::walker::dirty_tree` → `base_commit: ""`, `push_branch` skips, `hydrate` skips checkout.
  2. *Default branch never got a worktree* (`'main' is already used by worktree`): the anchor clone
     (`<code_root>/<repo>`) now always has a **detached HEAD** (`release_anchor_branch`; unborn anchors park on
     `refs/heads/turnout-anchor-unborn`), so every branch incl. the default gets `<repo>-turnout/<slug>`. Existing
     local branches are fast-forwarded to `turnout/<branch>` before `worktree add`.
  3. *Duplicate user prompts*: the daemon re-emitted `UserPrompt` per turn; the Hub is now the only writer.
  4. *Chats stuck in `running`*: every ACP turn that ends with nothing queued emits `completed` (all kinds). The
     ACP session stays alive idle; a follow-up re-grants the sticky lease and the daemon's `start_block` **reuses
     the live session** (sends the prompt, keeps context) instead of respawning. New session only if the daemon
     restarted or a handoff is pending.
  5. *PTY after daemon restart* (`unknown block`): `start_block` caches the block (`local_cache::cache_block`,
     `cached_blocks` table); the PTY stream falls back to the cached `(project, branch)` → local workspace.
  6. *Diff stats ignored new files* (`+0`, empty stat): untracked files now count their lines and get
     ` <path> (new) | N +` stat lines.
  Agent CLIs on the dev Mac: `claude-agent-acp` 0.114 (used for `claude_code`), `claude` 2.1;
  no codex/gemini. Note: there is no `/blocks/{id}/terminal` route — the PTY WebSocket is `/blocks/{id}/pty`.

* **Fix: `git clone … destination path already exists`** — relative `TURNOUT_CODE_ROOT=.dev/code` was passed to
  `git -C .dev/code clone <url> .dev/code/<repo>`, which cloned into `.dev/code/.dev/code/<repo>`; the next start saw no
  checkout at the real path and re-cloned into the stale nested one. Fixed: daemon paths are absolutized
  (`config::absolutize`, also in `WorkspaceManager::new`), and `runner/workspace.rs::heal_checkout` reuses a valid
  checkout root of the same project (refreshing the `turnout` remote URL) and deletes anything else at the target
  (non-git/partial dir, dir merely nested in another repo, checkout whose remote is `/git/<other project>`).

* **UI redesign (Obsidian & Precision Slate)** — design system (`index.css` tokens, `components/ui.tsx`), shell +
  login, SVG git-style branch graph with inline branch chat creation / new-branch fork, Session workspace
  (composer, terminal, preview), Projects (Sync with origin), Machines (Drain, Provision VM, Destroy VM), PWA assets.
  Copy renamed Block → Chat/Session, Node → Machine. Stage 3 QA: copy + colour audit clean, vitest updated for new
  copy/layout + new tests (inline chat + fork, lane chat, Drain, Sync with origin, empty Machines state, composer
  layout row): 59/59 passing; `make lint` + `pnpm build` green.

* **Fix: desktop/daemon never became a node** — root cause: Hub rejects unknown nodes without a join token
  (`join token required`) and dev `.env` has none, so `make dev-daemon` / desktop retried forever while the tray
  said "running". Also: desktop didn't load `.env` (plain `cargo run -p turnout-desktop` fell back to `~/.turnout`
  with no Hub endpoint), and a configured `TURNOUT_JOIN_TOKEN` was re-sent on every reconnect (rejected once used).
  Fixed: auto-enroll (`enroll.rs`), token only on first join/re-join, automatic re-join when the Hub forgets the node,
  `/health` endpoint discovery, `hub.addrs` direct-dial hints, desktop dotenvy + Hub status in the tray.
  Verified live: hub + turnoutd → `dev-laptop online` (auto-enroll), restart reconnects without a token, fresh Hub
  re-join, desktop `smart_attach` path under `env -i` (in-process → online, second attach → External).

* **Phase 2 + integration (V1 core)** — all five workstreams implemented and integrated:
  W1 CAS (store/walker/snapshot/hydrate), Incus/Proxmox/Firecracker providers, full CLI;
  W2 Hub DB repos, API, auth (Bearer/`?token=`/cookie), WS events, encrypted harness profiles,
  two-layer scheduler (+ `0003_lease_holds.sql`); W3 iroh transport (control/Git/blob/PTY/VNC/TCP
  streams), bare mirrors, ETag GitHub sync + PR actions, preview reverse proxy + SPA serving;
  W4 daemon runner (worktrees, ACP, CAS sync, git proxy, PTY, tunnels, offline outbox, IPC,
  Smart Attach); W5 React PWA (graph, blocks, terminal, nodes, auth) + Tauri desktop.
  Integration: single root fallback (W3), PR actions wired to `github::*`, new routes
  `DELETE /projects/{id}`, `POST /projects/{id}/sync`, `POST /nodes/{id}/drain` (+
  `NodeStatus::Draining`), `POST /harness-profiles` + `BLOCK_TCP` in the protocol; CLI uses
  protocol route constants only. Gates green: `make db lint test build`, `cargo check -p
  turnout-desktop`, live Hub smoke test (health, login, `?token=` WS upgrade, `turnout status`,
  clean SIGINT/SIGTERM shutdown — added in integration; previously the Hub had none).
  Known limits: draining is cleared when a node
  reconnects after going offline; desktop bundling
  needs tauri-cli (not installed).

* **Phase 1 (foundation)** — workspace, protocol contracts, migrations, stubs, Makefile, web
  scaffold, desktop scaffold. Working: `make lint test build`, Hub boots (binds iroh, writes
  `hub.key`/`hub.endpoint`, migrates DB, serves `/api/v1/health`), `turnout status`.
  Stubs return `NotImplemented`/`TODO(Wn)` errors. Known: stub `transport::serve` drops the
  iroh endpoint (logs "Endpoint dropped") until W3 implements it.
