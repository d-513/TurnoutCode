# Dashboards

Small pages agents make for a project: a page (`web/`), a backend (`backend.js`) and a place to dump data. Decided with the user on
20 December 2026. This file is the contract; the types are in `crates/protocol/src/dashboards.rs`.

## Files
In the project's artifacts (synced, every chat can edit them), so a dashboard is a folder and its name is the folder's:
```text
dashboards/<name>/          name: [a-z0-9][a-z0-9-]{0,62}
  dashboard.toml            required
  backend.js                optional: one ES module, no imports
  web/index.html            the page, with whatever it needs next to it
```
```toml
title = "Fan-out"
description = "One post per finished test: {test, ok, ms}"   # the one line chats are told
prompt = "Longer instructions, read on demand."
branches = ["fanout/*"]         # globs; left out = all. `*` stays within a `/` segment, `**` doesn't
events = ["chat_finished"]      # chat_finished | chat_needs_you | check_finished | branch_merged
[timers]                        # name = every; at least 1m
refresh = "5m"
```
Without `events` and `[timers]` the backend runs only when called. A bad manifest is shown as the dashboard's `problem`, never hidden. Title and description
are one line each (at most 100 and 300 characters), and nothing that is shown or told may have invisible characters. A project has at most 50
dashboards that run; the ones after that (by name) are listed with a `problem`.

**Which chats count** (`branches`): a chat whose branch matches, and every chat below it (`started_by`), whatever their branch. It decides who is
told, who may post and whose events arrive.

## Backend
JS only. QuickJS (`rquickjs`) in a **helper process**: the Hub's own binary started again, one process per call, no environment, no inherited
files, OS limits where there are any (Linux: rlimits, no new privileges, seccomp/landlock if simple). It speaks length-prefixed JSON over its pipes; every host function is a
request the **Hub** answers and checks. The helper decides nothing.

Limits: 2 s of CPU, 30 s in all, 5 s for one thing asked of `db`, 64 MiB, arguments 256 KiB, result 1 MiB. Nothing survives between calls but the data.
At most 4 helpers run at once, at most 2 of them for one project, so that there is always one for the others. A caller waits 10 s for one (then "busy"); timers and
events, which nobody waits for, 5 minutes.
**Calls of one dashboard run one at a time, each in one transaction**: a throw or a limit undoes everything the call wrote.

Exports:
* `post(data, from)`: a chat posted. `from = {chat, title, branch, agent, parent, at}`. What it returns goes back to the chat; a throw is the
  chat's error message.
* `timer(name)`, `event(e)`: `e = {type, at, chat?, branch?, ...}`.
* Any other exported function can be called by the page. `post`, `timer` and `event` can't.

Globals (all synchronous; exports may be `async` too):
* `db.<collection>`: `add(record) -> id`, `get(id)`, `set(id, record)`, `update(id, patch)`, `remove(id)`, `find(filter, {sort, limit, offset})`,
  `count(filter)`, `clear()`. Records are JSON objects and come back with `id` and `at` (ms). Filter: `{field: value}` or
  `{field: {$ne,$gt,$gte,$lt,$lte,$in,$exists,$contains}}`, dotted paths, all of them must hold, `$or: [..]`. Sort `"at"`, `"-at"`, any field, or a list.
* `project.chats()`, `project.branches()`, `project.checks()`: needs *Read project*. No messages, no files, no credentials.
* `chats.start({prompt, branch?, title?, agent?}) -> id`, `chats.message(id, text)`: needs *Start chats*.
* `fetch(url, {method, headers, body}) -> {status, headers, text, json()}`: needs *Everything*. Public addresses only, checked after DNS and on
  every redirect; never the Hub's own network.
* `console.log`: the last 200 lines (at most 256 KiB), shown on the page. `now()`.

## Data
One SQLite file per dashboard, `<hub data>/dashboards/<project>/<name>.db`, never `hub.db`: at most 50 MiB (`max_page_count`), gone with the project,
kept for 30 days after its folder is gone. Field names and values only ever reach SQL as bound parameters.

## Security mode
A dropdown on the dashboard's page (`DashboardMode`), chosen by the user only, kept in `hub.db`:
| Mode | May |
|---|---|
| Own data only | its data |
| Read project (default) | + `project.*` |
| Start chats | + `chats.*` |
| Everything | + `fetch` |

Without a choice of the user a dashboard works as *Read project*. If `backend.js` or `dashboard.toml` was last written from a sandbox it works as *Own data
only* (`sandbox_default`): a sandbox's chats see nothing of the project's other chats, so what they write doesn't either, until the user chooses.
The Hub notes the **content** a sandbox wrote in the project (`sandbox_files`), not the path or the node, so moving, copying, a conflict's second copy or
removing the sandbox doesn't change it. The same content written by a computer later still counts as the sandbox's.

A mode that allows more than that default holds for what the user saw: `backend.js` and the manifest's `branches`, `events` and `timers`. When one of them changes the
dashboard goes back to the default (`dropped_from` says what it was) until the user restores it. It is checked again, with the code that really
runs, at every host call. **`web/` is not part of it**: the page has no network and can only call functions of the backend the user approved, so a changed
page can at most call those with other arguments. A backend that takes anything from the page and passes it on (to `chats.start`, to `fetch`) lets the
page decide, and that is in the backend the user looked at.
**What the user allows is what they were shown**: `Dashboard` carries opaque `mode_seen` and `tell_seen`; allowing more than now sends back the one that was shown, and 409
`stale` is the answer if it isn't that any more. The dialog keeps the one from when it opened. Allowing less always works. No agent tool or node request
can change the mode.
Chats it starts: access at most Auto, `TitleSource::Turnout`, the prompt says which dashboard it is from and that it is not the user. Limits from
`agent_limits`: `max_running_per_chat` running at once, `max_agent_turns` starts and messages until the user says continue.

## Telling chats
Off until the user turns on *Tell chats* for that dashboard; it holds for the `description`, `prompt` and `branches` the user saw (a change turns it off again and the
page says so). Then every chat that counts gets one line per dashboard. `StartBlockSpec.dashboards` carries them; the node puts them before
the prompt whenever they differ from what that agent session was told.
**Every agent gets the same**: no plugin or config of any agent is touched. The session's note has one line that says to read
`<state_dir>/skills/dashboards/SKILL.md` before building or changing a dashboard (written by the node at start, from `crates/protocol/src/dashboards/SKILL.md`).

## Posting
The node's tool server (127.0.0.1), with a token of its own per chat that opens nothing else:
```sh
curl "$TURNOUT_DASHBOARDS/<name>/post" -H "Authorization: Bearer $TURNOUT_DASHBOARDS_TOKEN" -d '{"test":"login","ok":true}'
curl "$TURNOUT_DASHBOARDS/<name>"      -H "Authorization: Bearer $TURNOUT_DASHBOARDS_TOKEN"     # description, prompt
```
200 `{"result": ...}`; 202 `{"queued": true}` without the Hub or its answer; 4xx/422 `{"error": "..."}`. Tools `dashboard_post {name, data}` and
`dashboard_info {name}` are thin wrappers over the same function. Every post has an id; the Hub runs each id once (kept in the dashboard's own
file, in the same transaction), so a post that is sent again changes nothing. A chat may post to a dashboard it counts for, also when *Tell chats* is off. One that doesn't count is told that,
and which branches the dashboard covers.
**A post that was not answered waits on the node** (`waiting_posts`, at most 100 of a chat and 500 in all) and is asked for again with the same id, in order per dashboard and beside everything
else the node sends. It goes only once the Hub has answered: with the result, or that it is refused. "Busy", a failure of the Hub's own and no answer within 60 s are
no answer: again after 1 s, 2 s, ... 30 s, and after 40 tries (about 20 minutes of a busy dashboard, an hour of silence) it is given up, which is logged. Time without the Hub doesn't
count. While a post of a chat waits, its next ones to that dashboard wait behind it.
Posts are masked like everything a chat emits.

## Page
`POST …/view` gives an address with a token for that one dashboard. The frame is two deep:
* **Shell** `GET /dashboards/view/{token}/`: ours; its CSP lets it frame only this dashboard's files. It relays messages.
* **Page** `GET /dashboards/view/{token}/web/…`: CSP `sandbox allow-scripts allow-forms`, everything only from its own path (and
  `data:`/`blob:`/inline), so it has no login, no network and can't take data out by navigating. `Access-Control-Allow-Origin: *`, or module scripts don't load.

**What CSP doesn't govern**: WebRTC, `rel=prerender` (a GET with the target's cookies) and preconnect got out of a page in Chromium. The page's answer therefore
also carries `Connection-Allowlist` (its own `web/` only), which closed all three in Chromium 159 (measured). It is Chromium's alone and a prototype there: in
Firefox and Safari (not tested) a hostile page may still get its data out by WebRTC. WebKitGTK, the desktop app, has neither WebRTC nor prerender; a
preconnect or `window.open` can still look a name up and open a bare connection. Tried without effect: CSP `webrtc 'block'`, `credentialless`, a stricter shell.

`web/turnout.js` is always ours (a reserved name). The page loads it with `<script src="turnout.js"></script>`:
* `turnout.call(name, ...args)`: a promise of what the backend's function returned.
* `turnout.onChange(fn)`: after any call that changed data.
* `turnout.theme` (`light`/`dark`), `turnout.onTheme(fn)`, and CSS variables `--bg --surface --ink --muted --line --accent --good --bad --warn --font --mono`.
* `turnout.openChat(id)`, `turnout.offline`.

Messages between app, shell and page: `{turnout: 1, type, ...}`: page → app `ready`, `call {id, fn, args}`, `open_chat {chat}`; app → page
`init {theme, vars, offline}`, `theme {theme, vars}`, `result {id, value | error}`, `changed`.
The app accepts them only from its own frame's window and validates every field.

## Offline
The desktop app shows the page from the files on this computer (its own address scheme, same CSP and shell) with the last answer of each call,
kept in `turnout-offline`, and says when that was. Answers of calls that changed data (`DashboardResult.changed`) are never kept: a change can't seem to work without the Hub. Calls without a kept answer fail; controls are disabled (`NEEDS_HUB`). A browser without the Hub can't load the page and
says so. Posts wait on the node (Posting).

## Where the code is
`crates/protocol/src/dashboards.rs` types, manifest, globs, CSP, view messages' client · Hub `dashboards/` (`engine.rs` helper + QuickJS, `store.rs` data, `mod.rs` rules,
`view.rs`), `api/dashboards.rs`, `db/dashboards.rs`, migrations 0045 and 0046 · daemon `runner/dashboards.rs` · web `features/dashboards/` · desktop `dashboards.rs`.
