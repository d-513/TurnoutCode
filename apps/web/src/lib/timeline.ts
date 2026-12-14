// Fold raw session events into renderable timeline items. Pure + unit-tested. OWNER: W5.
import type { HarnessKind, LiveItem, SessionEvent, SessionPayload } from "../bindings";

type P<T extends SessionPayload["type"]> = Extract<SessionPayload, { type: T }>;

export type TimelineItem =
  | { kind: "user"; seq: number; at: number; payload: P<"user_prompt"> }
  | { kind: "agent"; seq: number; at: number; payload: P<"agent_msg"> }
  | { kind: "tool"; seq: number; at: number; payload: P<"tool_call">; updates: number; toolKind?: string; live?: { input?: string; output?: string } }
  | { kind: "diff"; seq: number; at: number; payload: P<"diff"> }
  | { kind: "handoff"; seq: number; at: number; payload: P<"handoff"> }
  | { kind: "moved"; seq: number; at: number; payload: P<"moved"> }
  | { kind: "approval"; seq: number; at: number; payload: P<"approval_req">; resolution: P<"approval_res"> | null };

export function buildTimeline(events: SessionEvent[]): TimelineItem[] {
  const items: TimelineItem[] = [];
  const tools = new Map<string, number>(); // tool_call_id → index in items
  const approvals = new Map<string, number>(); // request_id → index
  const pendingRes = new Map<string, P<"approval_res">>(); // res arrived before req (gap)

  for (const ev of events) {
    const p = ev.payload;
    const base = { seq: ev.seq, at: ev.created_at };
    switch (p.type) {
      case "user_prompt":
        items.push({ kind: "user", ...base, payload: p });
        break;
      case "agent_msg": {
        // Streaming chunks from the same harness coalesce into one bubble.
        const last = items[items.length - 1];
        if (last?.kind === "agent" && last.payload.harness === p.harness) {
          items[items.length - 1] = { ...last, payload: { ...last.payload, text: last.payload.text + p.text } };
        } else items.push({ kind: "agent", ...base, payload: p });
        break;
      }
      case "tool_call": {
        const i = tools.get(p.tool_call_id);
        if (i !== undefined) {
          const prev = items[i] as Extract<TimelineItem, { kind: "tool" }>;
          items[i] = {
            ...prev,
            payload: { ...prev.payload, ...p, title: p.title || prev.payload.title },
            updates: prev.updates + 1,
            toolKind: rawKind(p.raw) ?? prev.toolKind,
          };
        } else {
          tools.set(p.tool_call_id, items.length);
          items.push({ kind: "tool", ...base, payload: p, updates: 0, toolKind: rawKind(p.raw) });
        }
        break;
      }
      case "diff":
        items.push({ kind: "diff", ...base, payload: p });
        break;
      case "handoff":
        items.push({ kind: "handoff", ...base, payload: p });
        break;
      case "moved":
        items.push({ kind: "moved", ...base, payload: p });
        break;
      case "approval_req":
        approvals.set(p.request_id, items.length);
        items.push({ kind: "approval", ...base, payload: p, resolution: pendingRes.get(p.request_id) ?? null });
        break;
      case "approval_res": {
        const i = approvals.get(p.request_id);
        if (i !== undefined) {
          const prev = items[i] as Extract<TimelineItem, { kind: "approval" }>;
          items[i] = { ...prev, resolution: p };
        } else pendingRes.set(p.request_id, p);
        break;
      }
    }
  }
  return items;
}

/** Add what the agent is in the middle of: text at the end, input and output to their tool calls. */
export function withLive(items: TimelineItem[], live: LiveItem[], events: SessionEvent[], harness: HarnessKind): { items: TimelineItem[]; thought: string } {
  let thought = "";
  if (!live.length) return { items, thought };
  const out = items.slice();
  for (const l of live) {
    if (l.part === "thought") thought = l.text;
    else if (l.part === "text") {
      // Stored in the meantime?
      if (events.some((e) => e.id === l.id)) continue;
      const last = out.at(-1);
      if (last?.kind === "agent" && last.payload.harness === harness) {
        out[out.length - 1] = { ...last, payload: { ...last.payload, text: last.payload.text + l.text } };
      } else {
        // The number its event will most likely get, so that React keeps the element when it comes.
        const seq = (events.at(-1)?.seq ?? 0) + 1;
        out.push({ kind: "agent", seq, at: Date.now(), payload: { type: "agent_msg", text: l.text, harness } });
      }
    } else {
      const i = out.findIndex((t) => t.kind === "tool" && t.payload.tool_call_id === l.id);
      const t = out[i];
      if (t?.kind !== "tool" || t.payload.status === "completed" || t.payload.status === "failed") continue;
      out[i] = { ...t, live: { ...t.live, [l.part === "tool_input" ? "input" : "output"]: l.text } };
    }
  }
  return { items: out, thought };
}

const isObject = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);

/** ACP tool kind (`execute`, `edit`, `read`, …). Agents send it once, with the first event of a call. */
function rawKind(raw: unknown): string | undefined {
  return isObject(raw) && typeof raw.kind === "string" ? raw.kind : undefined;
}

/**
 * What a tool call printed, as text: ACP `rawOutput`, else its text `content` (without the code fence agents
 * wrap it in), plus edits as -/+ lines. Null when the agent reported nothing readable.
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
          .replace(/^```[^\n]*\n([\s\S]*?)\n?```\s*$/, "$1");
  const prefixed = (text: unknown, sign: string) =>
    typeof text === "string" && text ? text.replace(/\n$/, "").split("\n").map((l) => sign + l) : [];
  const edits = content
    .filter((c) => c.type === "diff")
    .map((c) => [String(c.path ?? ""), ...prefixed(c.oldText, "-"), ...prefixed(c.newText, "+")].join("\n"));
  const out = [...edits, printed.trimEnd()].filter(Boolean).join("\n\n");
  return out || null;
}

/** Unresolved approval requests, oldest first (drives the sticky approval gate). */
export function pendingApprovals(items: TimelineItem[]) {
  return items.filter((i): i is Extract<TimelineItem, { kind: "approval" }> => i.kind === "approval" && !i.resolution);
}

/** Classify a unified-diff line for coloring. */
export function diffLineClass(line: string): "add" | "del" | "hunk" | "meta" | "ctx" {
  if (line.startsWith("+++") || line.startsWith("---") || line.startsWith("diff ") || line.startsWith("index ")) return "meta";
  if (line.startsWith("@@")) return "hunk";
  if (line.startsWith("+")) return "add";
  if (line.startsWith("-")) return "del";
  return "ctx";
}

/** Message body segments: prose vs fenced code (```lang … ```). Unclosed fences stay code. */
export type MessageSegment = { kind: "text"; text: string } | { kind: "code"; text: string; lang: string };

export function splitMessage(text: string): MessageSegment[] {
  const out: MessageSegment[] = [];
  const re = /```([^\n`]*)\n?([\s\S]*?)(?:```|$)/g;
  let last = 0;
  for (let m = re.exec(text); m; m = re.exec(text)) {
    if (m.index === re.lastIndex) {
      re.lastIndex++;
      continue;
    }
    if (m.index > last) out.push({ kind: "text", text: text.slice(last, m.index) });
    out.push({ kind: "code", lang: m[1].trim(), text: m[2].replace(/\n$/, "") });
    last = re.lastIndex;
  }
  if (last < text.length) out.push({ kind: "text", text: text.slice(last) });
  return out.filter((s) => s.kind === "code" || s.text.trim() !== "");
}

/** Split prose into plain text and `inline code` spans (odd indices are code). */
export function splitInlineCode(text: string): string[] {
  return text.split(/`([^`\n]+)`/);
}
