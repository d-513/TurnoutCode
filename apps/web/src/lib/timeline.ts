// Fold raw session events into renderable timeline items. Pure + unit-tested. OWNER: W5.
import type { SessionEvent, SessionPayload } from "../bindings";

type P<T extends SessionPayload["type"]> = Extract<SessionPayload, { type: T }>;

export type TimelineItem =
  | { kind: "user"; seq: number; at: number; payload: P<"user_prompt"> }
  | { kind: "agent"; seq: number; at: number; payload: P<"agent_msg"> }
  | { kind: "tool"; seq: number; at: number; payload: P<"tool_call">; updates: number }
  | { kind: "diff"; seq: number; at: number; payload: P<"diff"> }
  | { kind: "handoff"; seq: number; at: number; payload: P<"handoff"> }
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
          items[i] = { ...prev, payload: { ...prev.payload, ...p, title: p.title || prev.payload.title }, updates: prev.updates + 1 };
        } else {
          tools.set(p.tool_call_id, items.length);
          items.push({ kind: "tool", ...base, payload: p, updates: 0 });
        }
        break;
      }
      case "diff":
        items.push({ kind: "diff", ...base, payload: p });
        break;
      case "handoff":
        items.push({ kind: "handoff", ...base, payload: p });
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
