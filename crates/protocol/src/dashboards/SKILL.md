# Turnout dashboards: how to build one

A dashboard is a small page the user sees in Turnout's Dashboard tab, a small backend (`backend.js`) and a place to keep data. Chats
post to it; the page shows it. You build one as plain files in the project's artifacts. No build step, no CDN, no packages.

## Files
In the artifacts folder (`$TURNOUT_ARTIFACTS`, synced to every computer):
```text
dashboards/<name>/        name: lowercase letters, digits, "-" (at most 63, not starting with "-")
  dashboard.toml          required
  backend.js              optional: one ES module, no imports
  web/index.html          the page, with what it needs next to it (web/app.js, web/style.css, images)
```
A project runs at most 50 dashboards. Change one that is there rather than adding another next to it.
Never create `web/turnout.js`: that name is Turnout's own and is always served. A mistake in the files is shown to the user as
the dashboard's problem, in words: read it back from what you wrote, you can't see that screen.

```toml
title = "Fan-out tests"                    # required; ONE line, at most 100 characters
description = "Post one JSON per finished test: {test, ok, ms}"   # ONE line, at most 300 characters
prompt = "Longer instructions for chats that post: which fields, when, how big."   # read on demand (dashboard_info)
branches = ["fanout/*"]    # globs of branches it cares about; left out = all. `*` stays within a "/" part, `**` doesn't
events = ["chat_finished"]  # optional: chat_finished | chat_needs_you | check_finished | branch_merged
[timers]                    # optional: name = every, at least "1m" ("90s", "5m", "2h", "1d"); at most 10
refresh = "5m"
```
`description` is the one line other chats are told, so write what to post and when, not what the dashboard is called. Other agents
read it as data. Which chats count: those on a matching branch and every chat below them (spawned by them), on any branch.
Without `events` and `[timers]` the backend runs only when something posts or the page calls it.

## Backend
QuickJS in a sandbox, one fresh call at a time. Nothing survives a call except the data: no module variables, no files.
Limits: 2 s CPU, 30 s in all, 5 s for one `db` call, 64 MiB, arguments 256 KiB, result 1 MiB, data 50 MiB. Calls of one dashboard run one at a
time, each in one transaction: a throw (or a limit) undoes everything that call wrote.

Exports (may be `async`):
* `post(data, from)`: a chat posted. `from = {chat, title, branch, agent, parent, at}`. What you return goes back to the chat (keep it
  small); what you throw is the chat's error message, so say what to post instead.
* `timer(name)` and `event(e)` (`e = {type, at, chat?, branch?, ...}`): run by `[timers]` and `events`.
* Any other export is a function the page can call. `post`, `timer` and `event` can't be called by the page.

Globals (synchronous):
* `db.<collection>` (made on first use): `add(record) -> id`, `get(id)`, `set(id, record)`, `update(id, patch)`, `remove(id)`,
  `find(filter, {sort, limit, offset}) -> [..]`, `count(filter)`, `clear()`. Records are JSON objects and come back with `id` and `at`
  (ms). Filter: `{field: value}` or `{field: {$ne, $gt, $gte, $lt, $lte, $in, $exists, $contains}}`; dotted paths (`"from.branch"`);
  all of them must hold; `{$or: [{..}, {..}]}`. Sort: `"at"`, `"-at"` (newest first), a field, or a list of them.
* `project.chats()`, `project.branches()`, `project.checks()`: needs *Read project*. No messages, files or credentials.
* `chats.start({prompt, branch?, title?, agent?}) -> id`, `chats.message(id, text)`: needs *Start chats*.
* `fetch(url, {method, headers, body}) -> {status, headers, text, json()}`: needs *Everything*. Public addresses only.
* `console.log(...)` (the last 200 lines, at most 256 KiB, are shown to the user on the dashboard's page), `now()` (ms).

## What the user decides
The user picks the dashboard's mode in a dropdown on its page. You can't change it, and neither can any chat:
| Mode | The backend may |
|---|---|
| Own data only | use `db` |
| Read project (default) | + `project.*` |
| Start chats | + `chats.*` |
| Everything | + `fetch` |

A call to something above the mode fails. If your backend needs *Start chats* or *Everything*, say so in your reply: which dashboard, what
for, and that the user chooses it in the dropdown. When `backend.js`, or `branches`, `events` or `[timers]` change, those two stop holding (the
dashboard works as *Read project* until the user restores them), so tell the user again after every such change; the page in `web/` may
change freely. If you work in a sandbox the default is *Own data only*: if the backend uses `project.*`, tell the user to choose *Read
project*, also after every such change. Chats the backend starts run with at most Auto
access and are marked as not from the user; don't design anything that needs more.
Chats are told about a dashboard only after the user turns on *Tell chats* for it (it turns off again when `description`, `prompt` or
`branches` change). Say so in your reply. A chat may post to a dashboard it counts for even when that is off.

## The page
`web/index.html` runs in a frame with no network and no login: everything comes from `web/` (inline scripts and styles, `data:` and
`blob:` are fine); no `fetch` to anywhere, no CDN, no `localStorage` or cookies. Load Turnout's client first:
```html
<script src="turnout.js"></script>
```
* `turnout.call(fn, ...args)`: a promise of what the backend's exported `fn` returned (it rejects with what it threw).
* `turnout.onChange(fn)`: runs after any call that changed data (posts too): reload then.
* `turnout.theme` (`"light"` or `"dark"`), `turnout.onTheme(fn)`; `turnout.openChat(id)` opens a chat; `turnout.offline` is true when the
  Hub can't be reached: the page then shows the last answers, and calls that never had one fail. Say so on the page.
* CSS variables, set on `:root` by turnout.js and changed with the theme: `--bg --surface --ink --muted --line --accent --good --bad --warn
  --font --mono`. Use only these for colour and give each a fallback (`var(--ink, #111)`) for the first paint. Never hard-code a colour
  or a font: the page must look right in light and dark. Say pass/fail in words too, not by colour alone.
* Posted data is not trusted: put it in the page with `textContent`, never `innerHTML`.

## Posting
Every chat's processes have `$TURNOUT_DASHBOARDS` and `$TURNOUT_DASHBOARDS_TOKEN` (this node only, valid while the chat lives, also in
scripts it leaves running). The tools `dashboard_post {name, data}` and `dashboard_info {name}` do the same.
```sh
curl -s "$TURNOUT_DASHBOARDS/fan-out-tests/post" -H "Authorization: Bearer $TURNOUT_DASHBOARDS_TOKEN" -d '{"test":"login","ok":true,"ms":120}'
curl -s "$TURNOUT_DASHBOARDS/fan-out-tests" -H "Authorization: Bearer $TURNOUT_DASHBOARDS_TOKEN"   # title, description, prompt
```
The body is any JSON, at most 256 KiB. Answers: `200 {"result": ...}` (what `post` returned), `202 {"queued": true}` (the Hub can't be
reached or hasn't answered: the post is kept and delivered once, in order; don't send it again), `4xx {"error": "..."}` in words (`422` = what your `post` threw).

## Check that it works
1. Write the files. While you build, leave `branches` out (or make sure your branch matches), or your own posts are refused
   ("doesn't take data from this chat's branch").
2. Post with curl as above and read the answer: have `post` return something that proves it (an id, a count). Post bad data too, and check
   the error reads well. An answer `202` means the Hub isn't there: you can't check the backend now.
3. Read your files once more against this guide (names, exports, `description` on one line). The page you can only reason about; keep it small
   and tell the user where it is (Dashboard tab) and what to turn on.

## Common mistakes
* `import`/`require` or `export default` in `backend.js` (none work); state in module variables (gone next call).
* A `title` or `description` on several lines, with invisible characters, or too long (100 and 300); a `prompt` over 16 KiB; a timer under one minute; unknown keys in `dashboard.toml`.
* Naming a page function `post`, `timer` or `event`; returning huge results (1 MiB limit) instead of paging with `limit`/`offset`.
* Expecting `fetch` or `chats.*` without the mode; the page loading anything from the network; colours and fonts that don't use the variables.
* Posting secrets or whole logs: posts are masked for known credentials, but keep data small and plain.
* `from.branch` etc. are the poster's; don't trust `data` to say who it is.

## Example: fan-out test results
`dashboards/fan-out-tests/dashboard.toml`
```toml
title = "Fan-out tests"
description = "Post one JSON per finished test: {test, ok (boolean), ms (number), note? (short text)}"
prompt = "When a test finishes, post {\"test\": name, \"ok\": true or false, \"ms\": duration, \"note\": why it failed, optional}. Posting a test again replaces its result. Keep note under 300 characters."
branches = ["fanout/*"]
```
`dashboards/fan-out-tests/backend.js`
```js
function summary() {
  return { total: db.results.count({}), failed: db.results.count({ ok: false }) };
}

export function post(d, from) {
  if (!d || typeof d.test !== "string" || typeof d.ok !== "boolean") {
    throw new Error('post {"test": string, "ok": boolean, "ms": number, "note": string (optional)}');
  }
  const rec = {
    test: d.test,
    ok: d.ok,
    ms: Number(d.ms) || 0,
    note: String(d.note || "").slice(0, 300),
    branch: from.branch,
    chat: from.chat,
  };
  const old = db.results.find({ test: d.test, branch: from.branch }, { limit: 1 })[0];
  if (old) db.results.set(old.id, rec);
  else db.results.add(rec);
  return summary();
}

export function results() {
  return { summary: summary(), rows: db.results.find({}, { sort: ["ok", "test"], limit: 500 }) };
}
```
`dashboards/fan-out-tests/web/index.html`
```html
<!doctype html>
<meta charset="utf-8">
<title>Fan-out tests</title>
<style>
  :root { color-scheme: light dark; }
  body { margin: 0; padding: 16px; background: var(--bg, #fff); color: var(--ink, #111); font: 14px/1.4 var(--font, system-ui, sans-serif); }
  .counts { display: flex; gap: 32px; margin-bottom: 16px; }
  .counts b { display: block; font-size: 28px; font-weight: 600; }
  .counts span, th, .empty, .note { color: var(--muted, #666); }
  table { width: 100%; border-collapse: collapse; }
  th, td { text-align: left; padding: 6px 8px; border-bottom: 1px solid var(--line, #ddd); }
  .ms { font-family: var(--mono, monospace); text-align: right; }
  .good { color: var(--good, #1a7f37); } .bad { color: var(--bad, #cf222e); }
  button { font: inherit; color: var(--accent, #0969da); background: none; border: 0; padding: 0; cursor: pointer; }
</style>
<div class="counts" id="counts"></div>
<p class="note" id="note"></p>
<table id="rows"></table>
<script src="turnout.js"></script>
<script>
  const el = (tag, text, cls) => {
    const e = document.createElement(tag);
    e.textContent = text;
    if (cls) e.className = cls;
    return e;
  };
  async function load() {
    let answer;
    try {
      answer = await turnout.call("results");
    } catch (e) {
      document.getElementById("note").textContent = turnout.offline ? "The Hub can't be reached." : String(e.message || e);
      return;
    }
    const { summary, rows } = answer;
    document.getElementById("note").textContent = turnout.offline ? "The Hub can't be reached: the last answer." : "";
    const counts = document.getElementById("counts");
    counts.replaceChildren();
    for (const [label, n, cls] of [["tests", summary.total], ["passed", summary.total - summary.failed, "good"], ["failed", summary.failed, summary.failed ? "bad" : ""]]) {
      const box = el("div", "");
      box.append(el("b", n, cls), el("span", label));
      counts.append(box);
    }
    const table = document.getElementById("rows");
    table.replaceChildren();
    if (!rows.length) {
      table.append(el("caption", "No test has reported yet.", "empty"));
      return;
    }
    const head = table.insertRow();
    for (const h of ["Test", "Result", "ms", "Note", ""]) head.append(el("th", h, h === "ms" ? "ms" : ""));
    for (const r of rows) {
      const tr = table.insertRow();
      tr.append(el("td", r.test), el("td", r.ok ? "passed" : "failed", r.ok ? "good" : "bad"), el("td", r.ms, "ms"), el("td", r.note));
      const open = el("td", "");
      const b = el("button", "chat");
      b.onclick = () => turnout.openChat(r.chat);
      open.append(b);
      tr.append(open);
    }
  }
  turnout.onChange(load);
  load();
</script>
```
Tell the user: the dashboard is in the Dashboard tab, and to turn on *Tell chats* so the other chats of `fanout/*` are told how to post.
