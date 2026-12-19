// Fold raw session events into renderable timeline items. Pure + unit-tested. OWNER: W5.
import type { LiveItem, SessionEvent, SessionEventId, SessionPayload, Work } from "../bindings";

type P<T extends SessionPayload["type"]> = Extract<SessionPayload, { type: T }>;

/**
 * `id`: the first event of the item, which is also what gets pinned and rewound to. `ids`: every stored event in it
 * (none while it is only live text). `rev`: the last event that changed it.
 */
type Base = { id: SessionEventId; ids: SessionEventId[]; seq: number; rev: number; at: number };
export type TimelineItem = Base &
  (
    /** `brief`: the step it starts, as the Hub told it to the agent (the text is only the user's words). */
    | { kind: "user"; payload: P<"user_prompt">; brief?: P<"step_brief"> }
    | { kind: "agent"; payload: P<"agent_msg"> }
    | { kind: "tool"; payload: P<"tool_call">; toolKind?: string; live?: { input?: string; output?: string } }
    | { kind: "handoff"; payload: P<"handoff"> }
    | { kind: "moved"; payload: P<"moved"> }
    /** The user cleared the chat (`/clear`): what is above is no longer told to any agent. */
    | { kind: "cleared"; payload: P<"cleared"> }
    | { kind: "approval"; payload: P<"approval_req">; resolution: P<"approval_res"> | null }
    /** `stopped`: the agent no longer waits for the answer (its turn ended); an answer goes with the next message. */
    /** `replaced`: the agent asked for the same credential again later; the newer request is the one to answer. */
  | { kind: "credential"; payload: P<"credential_req">; resolution: P<"credential_res"> | null; stopped: boolean; replaced?: boolean }
    /** Files of the artifacts the agent wrote or deleted one after the other in a turn, each once. */
    | { kind: "artifact"; payload: P<"artifact">; files: P<"artifact">[] }
    | { kind: "question"; payload: P<"question">; answer: P<"answer"> | null }
    /** The result of a review step. */
    | { kind: "verdict"; payload: P<"verdict"> }
    /** Words between chats: one wrote to another, or Turnout tells a chat about one it started (`blocks/AgentMessage.tsx`). */
    | { kind: "agent_message"; payload: P<"agent_message"> }
    /** The repo's check after a turn: its start and its end are one item. `live`: what it printed so far. */
    | { kind: "check"; payload: P<"check">; live?: string }
    /** Images and other files the agent showed one after the other (`features/blocks/Media.tsx`). */
    | { kind: "media"; payload: P<"media">; files: P<"media">[] }
    /** One of the agent's own subagents, how it is now. `inner`: what it said and did, in its own track. */
    | { kind: "subagent"; payload: P<"subagent">; inner: SubItem[] }
    /** The agent's task list, as it was changed (a removed one is not shown): one line, opened for the list itself. */
    | { kind: "plan"; payload: P<"plan"> }
  );
/** What goes on a subagent's own track: its messages and calls, and subagents of its own. */
export type SubItem = ItemOf<"agent"> | ItemOf<"tool"> | ItemOf<"subagent"> | ItemOf<"plan">;
export type ItemOf<K extends TimelineItem["kind"]> = Extract<TimelineItem, { kind: K }>;

/**
 * The order of the conversation: turn by turn. What the agent still has to say about a message comes before one that
 * was written meanwhile. Mirrors `model::in_order` on the Hub; `seq` is the order of arrival.
 */
export function inOrder(events: SessionEvent[]): SessionEvent[] {
  const seqs = new Map(events.map((e) => [e.id, e.seq]));
  const turn = (e: SessionEvent) => (e.turn ? (seqs.get(e.turn) ?? e.seq) : 0);
  return events.slice().sort((a, b) => turn(a) - turn(b) || a.seq - b.seq);
}

/** `previous`: the last result for this chat. Items that did not change are taken from it, so that they are not drawn again. */
export function buildTimeline(events: SessionEvent[], previous: TimelineItem[] = []): TimelineItem[] {
  const items: TimelineItem[] = [];
  const tools = new Map<string, number>(); // tool_call_id → index in items
  const approvals = new Map<string, number>(); // request_id → index
  const checks = new Map<string, number>(); // check_id → index
  const pendingRes = new Map<string, P<"approval_res">>(); // res arrived before req (gap)
  const asks = new Map<string, number>(); // credential request_id → index
  const pendingAnswers = new Map<string, P<"credential_res">>();
  const questions = new Map<string, number>(); // request_id → index
  const prompts = new Map<SessionEventId, number>(); // user_prompt id → index
  const early = new Map<string, P<"answer">>(); // answers that come before their question in the order of the conversation
  // Subagents by session; their lists are filled in as their events come.
  const subs = new Map<string, ItemOf<"subagent">>();
  const subTools = new Map<string, { list: SubItem[]; i: number }>(); // session + tool_call_id
  /** The subagent and those that started it have changed. */
  const touch = (session: string | null | undefined, seq: number) => {
    for (let s = session ? subs.get(session) : undefined; s; s = s.payload.parent ? subs.get(s.payload.parent) : undefined) s.rev = seq;
  };
  let turnOver = false;
  let artifactsOf: SessionEventId | null | undefined; // turn of the artifact item at the end

  for (const ev of inOrder(events)) {
    const p = ev.payload;
    const base: Base = { id: ev.id, ids: [ev.id], seq: ev.seq, rev: ev.seq, at: ev.created_at };
    switch (p.type) {
      case "user_prompt":
        prompts.set(ev.id, items.length);
        items.push({ kind: "user", ...base, payload: p });
        break;
      case "step_brief": {
        const i = prompts.get(ev.turn ?? "");
        if (i === undefined) break;
        const prev = items[i] as ItemOf<"user">;
        items[i] = { ...prev, ids: [...prev.ids, ev.id], rev: ev.seq, brief: p };
        break;
      }
      case "agent_msg": {
        // Consecutive messages of one agent are one text.
        const last = items[items.length - 1];
        if (!turnOver && last?.kind === "agent" && last.payload.harness === p.harness) {
          items[items.length - 1] = { ...last, ids: [...last.ids, ev.id], rev: ev.seq, payload: { ...last.payload, text: last.payload.text + p.text } };
        } else items.push({ kind: "agent", ...base, payload: p });
        break;
      }
      case "tool_call": {
        // The Hub's note that the agent stopped waiting for a credential belongs to its request.
        const waited = asks.get(stoppedWaitingFor(p.raw) ?? "");
        if (waited !== undefined) {
          const prev = items[waited] as ItemOf<"credential">;
          items[waited] = { ...prev, ids: [...prev.ids, ev.id], rev: ev.seq, stopped: true };
          break;
        }
        const i = tools.get(p.tool_call_id);
        if (i !== undefined) {
          const prev = items[i] as ItemOf<"tool">;
          items[i] = {
            ...prev,
            rev: ev.seq,
            payload: { ...prev.payload, ...p, title: p.title || prev.payload.title },
            toolKind: rawKind(p.raw) ?? prev.toolKind,
          };
        } else {
          tools.set(p.tool_call_id, items.length);
          items.push({ kind: "tool", ...base, payload: p, toolKind: rawKind(p.raw) });
        }
        break;
      }
      case "handoff":
        items.push({ kind: "handoff", ...base, payload: p });
        break;
      case "moved":
        items.push({ kind: "moved", ...base, payload: p });
        break;
      case "cleared":
        items.push({ kind: "cleared", ...base, payload: p });
        break;
      case "approval_req":
        approvals.set(p.request_id, items.length);
        items.push({ kind: "approval", ...base, payload: p, resolution: pendingRes.get(p.request_id) ?? null });
        break;
      case "artifact": {
        const last = items[items.length - 1];
        if (last?.kind === "artifact" && artifactsOf === (ev.turn ?? null)) {
          const files = last.files.some((f) => f.path === p.path) ? last.files.map((f) => (f.path === p.path ? p : f)) : [...last.files, p];
          items[items.length - 1] = { ...last, ids: [...last.ids, ev.id], rev: ev.seq, files };
        } else items.push({ kind: "artifact", ...base, payload: p, files: [p] });
        artifactsOf = ev.turn ?? null;
        break;
      }
      case "credential_req":
        // Asked again in a later turn: the open request before it is replaced by this one.
        for (const [, i] of asks) {
          const prev = items[i] as ItemOf<"credential">;
          if (prev.payload.credential_id === p.credential_id && !prev.resolution && prev.stopped && !prev.replaced) items[i] = { ...prev, rev: ev.seq, replaced: true };
        }
        asks.set(p.request_id, items.length);
        items.push({ kind: "credential", ...base, payload: p, resolution: pendingAnswers.get(p.request_id) ?? null, stopped: false });
        break;
      case "credential_res": {
        const i = asks.get(p.request_id);
        if (i !== undefined) {
          const prev = items[i] as ItemOf<"credential">;
          items[i] = { ...prev, rev: ev.seq, resolution: p };
        } else pendingAnswers.set(p.request_id, p);
        break;
      }
      case "check": {
        const i = checks.get(p.check_id);
        if (i !== undefined) {
          const prev = items[i] as ItemOf<"check">;
          items[i] = { ...prev, ids: [...prev.ids, ev.id], rev: ev.seq, payload: p };
        } else {
          checks.set(p.check_id, items.length);
          items.push({ kind: "check", ...base, payload: p });
        }
        break;
      }
      case "subagent": {
        const have = subs.get(p.session_id);
        if (have) {
          have.payload = p;
          have.ids.push(ev.id);
        } else {
          const item: ItemOf<"subagent"> = { kind: "subagent", ...base, payload: p, inner: [] };
          subs.set(p.session_id, item);
          const parent = p.parent ? subs.get(p.parent) : undefined;
          (parent?.inner ?? items).push(item);
        }
        touch(p.session_id, ev.seq);
        break;
      }
      case "subagent_msg": {
        const list = subs.get(p.session_id)?.inner;
        if (!list) break;
        const payload: P<"agent_msg"> = { type: "agent_msg", text: p.text, harness: p.harness };
        const last = list[list.length - 1];
        if (last?.kind === "agent" && last.payload.harness === p.harness) {
          list[list.length - 1] = { ...last, ids: [...last.ids, ev.id], rev: ev.seq, payload: { ...last.payload, text: last.payload.text + p.text } };
        } else list.push({ kind: "agent", ...base, payload });
        touch(p.session_id, ev.seq);
        break;
      }
      case "subagent_tool": {
        const list = subs.get(p.session_id)?.inner;
        if (!list) break;
        const payload: P<"tool_call"> = { type: "tool_call", tool_call_id: p.tool_call_id, title: p.title, status: p.status, raw: p.raw };
        const key = `${p.session_id}\0${p.tool_call_id}`;
        const at = subTools.get(key);
        if (at) {
          const prev = at.list[at.i] as ItemOf<"tool">;
          at.list[at.i] = { ...prev, rev: ev.seq, payload: { ...prev.payload, ...payload, title: p.title || prev.payload.title }, toolKind: rawKind(p.raw) ?? prev.toolKind };
        } else {
          subTools.set(key, { list, i: list.length });
          list.push({ kind: "tool", ...base, payload, toolKind: rawKind(p.raw) });
        }
        touch(p.session_id, ev.seq);
        break;
      }
      case "plan": {
        if (p.entries.length === 0) break;
        // A subagent's own list goes on its track.
        const inner = p.session_id ? subs.get(p.session_id)?.inner : undefined;
        (inner ?? items).push({ kind: "plan", ...base, payload: p });
        touch(p.session_id, ev.seq);
        break;
      }
      case "approval_res": {
        const i = approvals.get(p.request_id);
        if (i !== undefined) {
          const prev = items[i] as ItemOf<"approval">;
          items[i] = { ...prev, rev: ev.seq, resolution: p };
        } else pendingRes.set(p.request_id, p);
        break;
      }
      case "verdict":
        items.push({ kind: "verdict", ...base, payload: p });
        break;
      case "agent_message":
        items.push({ kind: "agent_message", ...base, payload: p });
        break;
      case "media": {
        const last = items[items.length - 1];
        if (last?.kind === "media") items[items.length - 1] = { ...last, ids: [...last.ids, ev.id], rev: ev.seq, files: [...last.files, p] };
        else items.push({ kind: "media", ...base, payload: p, files: [p] });
        break;
      }
      case "question":
        questions.set(p.request_id, items.length);
        items.push({ kind: "question", ...base, payload: p, answer: early.get(p.request_id) ?? null });
        break;
      case "answer": {
        const i = questions.get(p.request_id);
        if (i !== undefined) {
          const prev = items[i] as ItemOf<"question">;
          // The first one counts: the Hub records one, a late withdrawal can't follow it.
          if (!prev.answer) items[i] = { ...prev, rev: ev.seq, answer: p };
        } else if (!early.has(p.request_id)) early.set(p.request_id, p);
        break;
      }
    }
    // Sent when a turn ends. What changed is on the Code page, not in the conversation.
    // What a subagent does in the background doesn't end a turn.
    if (!p.type.startsWith("subagent")) turnOver = p.type === "diff";
  }
  const before = new Map(previous.map((it) => [it.id, it]));
  return items.map((it) => {
    const old = before.get(it.id);
    return old?.rev === it.rev ? old : it;
  });
}

/**
 * The conversation as it is now: with what the agent is in the middle of (text after its turn, input and output in
 * their tool calls). `waiting`: so many messages at the end are for after that.
 */
export function withLive(
  stored: TimelineItem[],
  live: LiveItem[],
  events: SessionEvent[],
  work: Work | null,
): { items: TimelineItem[]; thought: string; waiting: number } {
  // A check and commands in the background run after the turn, while nobody is at work.
  const output = new Map(live.filter((l) => l.part === "check").map((l) => [l.id, l.text]));
  const background = new Map(live.filter((l) => l.part === "background").map((l) => [l.id, l.text]));
  if (output.size || background.size) {
    stored = stored.map((it) => {
      if (it.kind === "tool" && it.payload.status === "background") {
        const text = background.get(it.payload.tool_call_id);
        return text === undefined ? it : { ...it, live: { ...it.live, output: text } };
      }
      if (it.kind !== "check" || it.payload.state !== "running") return it;
      const text = output.get(it.payload.check_id);
      return text === undefined ? it : { ...it, live: text };
    });
  }
  const turn = work ? (events.find((e) => e.id === work.turn)?.seq ?? Infinity) : Infinity;
  const waiting = stored.filter((i) => i.kind === "user" && i.seq > turn).length;
  let thought = "";
  if (!live.length || !work) return { items: stored, thought, waiting };
  let out = stored.slice(0, stored.length - waiting);
  const last = events.filter((e) => e.payload.type !== "user_prompt" || e.seq <= turn).at(-1);
  for (const l of live) {
    if (l.subagent) out = liveOfSubagent(out, l, events);
    else if (l.part === "thought") thought = l.text;
    else if (l.part === "check" || l.part === "background") continue;
    else if (l.part === "text") {
      // Stored in the meantime?
      if (events.some((e) => e.id === l.id)) continue;
      const before = out.at(-1);
      if (before?.kind === "agent" && before.payload.harness === work.harness && last?.payload.type !== "diff") {
        out[out.length - 1] = { ...before, payload: { ...before.payload, text: before.payload.text + l.text } };
      } else {
        const seq = (events.at(-1)?.seq ?? 0) + 1;
        // Its event will have the same id, so React keeps the element when it comes.
        out.push({ kind: "agent", id: l.id, ids: [], seq, rev: seq, at: Date.now(), payload: { type: "agent_msg", text: l.text, harness: work.harness } });
      }
    } else {
      const i = out.findIndex((t) => t.kind === "tool" && t.payload.tool_call_id === l.id);
      const t = out[i];
      if (t?.kind !== "tool" || t.payload.status === "completed" || t.payload.status === "failed" || t.payload.status === "background") continue;
      out[i] = { ...t, live: { ...t.live, [l.part === "tool_input" ? "input" : "output"]: l.text } };
    }
  }
  return { items: [...out, ...stored.slice(stored.length - waiting)], thought, waiting };
}

/** What a subagent is writing goes on its own track, not the chat's. */
function liveOfSubagent(items: TimelineItem[], l: LiveItem, events: SessionEvent[]): TimelineItem[] {
  const change = (s: ItemOf<"subagent">): ItemOf<"subagent"> => {
    if (l.part === "text") {
      if (events.some((e) => e.id === l.id)) return s;
      const last = s.inner[s.inner.length - 1];
      const harness = s.payload.harness;
      if (last?.kind === "agent" && last.payload.harness === harness) {
        const grown: SubItem = { ...last, payload: { ...last.payload, text: last.payload.text + l.text } };
        return { ...s, inner: [...s.inner.slice(0, -1), grown] };
      }
      const seq = (events.at(-1)?.seq ?? 0) + 1;
      const fresh: SubItem = { kind: "agent", id: l.id, ids: [], seq, rev: seq, at: Date.now(), payload: { type: "agent_msg", text: l.text, harness } };
      return { ...s, inner: [...s.inner, fresh] };
    }
    const i = s.inner.findIndex((t) => t.kind === "tool" && t.payload.tool_call_id === l.id);
    const t = s.inner[i];
    if (t?.kind !== "tool" || t.payload.status === "completed" || t.payload.status === "failed") return s;
    const inner = s.inner.slice();
    inner[i] = { ...t, live: { ...t.live, [l.part === "tool_input" ? "input" : "output"]: l.text } };
    return { ...s, inner };
  };
  return inSubagent(items, l.subagent!, change) ?? items;
}

/** The list with the subagent of this session changed; null if it is not there. */
function inSubagent<T extends TimelineItem>(items: T[], session: string, change: (s: ItemOf<"subagent">) => ItemOf<"subagent">): T[] | null {
  for (let i = 0; i < items.length; i++) {
    const it = items[i];
    if (it.kind !== "subagent") continue;
    const inner = it.payload.session_id === session ? null : inSubagent(it.inner, session, change);
    const next = it.payload.session_id === session ? change(it) : inner ? { ...it, inner } : null;
    if (!next) continue;
    const copy = items.slice();
    copy[i] = next as T;
    return copy;
  }
  return null;
}

const isObject = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);

/** ACP tool kind (`execute`, `edit`, `read`, …). Agents send it once, with the first event of a call. */
function rawKind(raw: unknown): string | undefined {
  return isObject(raw) && typeof raw.kind === "string" ? raw.kind : undefined;
}

/**
 * What a tool call printed, as text: ACP `rawOutput`, else its text `content` (without the code fence agents
 * wrap it in). Null when the agent reported nothing readable. Edits, reads and commands: `lib/tools.ts`.
 */
export function toolOutput(raw: unknown): string | null {
  if (!isObject(raw)) return null;
  const content = (Array.isArray(raw.content) ? raw.content : []).filter(isObject);
  const printed =
    typeof raw.rawOutput === "string" && raw.rawOutput.trim()
      ? raw.rawOutput
      : content
          .map((c) => (c.type === "content" && isObject(c.content) && typeof c.content.text === "string" ? c.content.text : ""))
          .filter(Boolean)
          .join("\n")
          .replace(/^(`{3,})[^\n]*\n([\s\S]*?)\n?\1\s*$/, "$2");
  return printed.trimEnd() || null;
}

/** `raw` of the Hub's note "the agent stopped waiting for a credential": that request's id. */
function stoppedWaitingFor(raw: unknown): string | null {
  const r = raw as { turnout?: unknown; request_id?: unknown } | null;
  return r?.turnout === "credential" && typeof r.request_id === "string" ? r.request_id : null;
}

/** Requests, credential requests and questions of the agent that wait for the user. */
export function waitingForUser(items: TimelineItem[]) {
  return items.filter(
    (i): i is ItemOf<"approval"> | ItemOf<"question"> | ItemOf<"credential"> =>
      (i.kind === "approval" && !i.resolution) || (i.kind === "credential" && !i.resolution && !i.stopped) || (i.kind === "question" && !i.answer),
  );
}

// --- what the user typed ----------------------------------------------------------------

/** Parts of a prompt: text, fenced code (an unclosed fence stays code) and `> ` quotes. */
export type MessageSegment = { kind: "text"; text: string } | { kind: "code"; text: string; lang: string } | { kind: "quote"; text: string };

export function splitMessage(text: string): MessageSegment[] {
  const out: MessageSegment[] = [];
  let lines: string[] = [];
  let quoted = false;
  let fenced = false;
  const flush = () => {
    const part = lines.join("\n");
    lines = [];
    if (quoted) out.push({ kind: "quote", text: part });
    else out.push(...splitFences(part));
  };
  for (const line of text.split("\n")) {
    const quote = !fenced && /^ {0,3}>/.test(line);
    if (quote !== quoted && lines.length) flush();
    quoted = quote;
    if (!quote && (line.match(/```/g)?.length ?? 0) % 2) fenced = !fenced;
    lines.push(quote ? line.replace(/^ {0,3}> ?/, "") : line);
  }
  flush();
  return out;
}

function splitFences(text: string): MessageSegment[] {
  const out: MessageSegment[] = [];
  const re = /```([^\n`]*)\n?([\s\S]*?)(?:```|$)/g;
  let last = 0;
  for (let m = re.exec(text); m; m = re.exec(text)) {
    if (m.index === re.lastIndex) {
      re.lastIndex++;
      continue;
    }
    if (m.index > last) out.push({ kind: "text", text: text.slice(last, m.index) });
    out.push({ kind: "code", text: m[2].replace(/\n$/, ""), lang: m[1].trim().split(/\s/)[0] });
    last = re.lastIndex;
  }
  if (last < text.length) out.push({ kind: "text", text: text.slice(last) });
  return out.filter((s) => s.kind === "code" || s.text.trim() !== "");
}

/** Split prose into plain text and `inline code` spans (odd indices are code). */
export function splitInlineCode(text: string): string[] {
  return text.split(/`([^`\n]+)`/);
}

/** A prompt that answers to pieces of the conversation: they come first, as Markdown quotes. */
export function withQuotes(quotes: string[], text: string): string {
  const quoted = quotes.map((q) => q.trim().replace(/^/gm, "> ").replace(/ +$/gm, ""));
  // A `/command` only is one at the very start of the message: the quotes follow it.
  return (text.startsWith("/") ? [text, ...quoted] : [...quoted, text]).filter(Boolean).join("\n\n");
}

/** One line that tells a message from the others: how it begins, without Markdown. */
export function excerpt(text: string): string {
  const own = splitMessage(text).filter((s) => s.kind !== "quote");
  const first = own.find((s) => s.text.trim()) ?? { kind: "text", text: text.replace(/^ {0,3}> ?/gm, "") };
  const plain =
    first.kind === "code"
      ? first.text
      : first.text
          .replace(/!?\[([^\]]*)\]\([^)]*\)/g, "$1")
          .replace(/^\s*(#{1,6}|[-*+]|\d+[.)])\s+(\[[ xX]\]\s+)?/gm, "")
          .replace(/(\*\*|__|~~|`)/g, "");
  // The first paragraph, or more if that says little ("Two findings:").
  let line = "";
  for (const p of plain.split(/\n\s*\n/)) {
    line = `${line} ${p.replace(/\s+/g, " ").trim()}`.trim();
    if (line.length >= 40) break;
  }
  return line.length > 160 ? `${line.slice(0, 160).trimEnd()}…` : line;
}
