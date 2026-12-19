// What the agent is producing right now (`ServerEvent::Live`). Mirrors crates/hub/src/live.rs. Pure, unit-tested.
import type { LiveChunk, LiveItem, SessionEvent } from "../bindings";

/** Add a chunk. Null: its beginning is missing here. A chunk that is already there (it raced with a reload) changes nothing. */
export function applyChunk(items: LiveItem[], c: LiveChunk): LiveItem[] | null {
  const i = items.findIndex((x) => x.id === c.id && x.part === c.part);
  if (i < 0) {
    if (c.at !== 0) return null;
    return [...items.filter((x) => x.part !== "thought"), { id: c.id, part: c.part, text: c.text, subagent: c.subagent }];
  }
  const it = items[i];
  if (c.at > it.text.length) return null;
  const rest = c.text.slice(it.text.length - c.at);
  if (!rest) return items;
  const next = items.slice();
  next[i] = { ...it, text: it.text + rest };
  return next;
}

/** Drop what a stored event makes obsolete. */
export function settle(items: LiveItem[], e: SessionEvent): LiveItem[] {
  const p = e.payload;
  // A command went to the background: from now on it prints as `background`.
  if (p.type === "tool_call" && p.status === "background") {
    const next = items.filter((x) => (x.id !== p.tool_call_id || x.part === "background") && x.part !== "thought");
    return next.length === items.length ? items : next;
  }
  const done =
    (p.type === "tool_call" || p.type === "subagent_tool") && (p.status === "completed" || p.status === "failed")
      ? p.tool_call_id
      : p.type === "check" && p.state !== "running"
        ? p.check_id
        : e.id;
  const next = items.filter((x) => x.id !== done && x.part !== "thought");
  return next.length === items.length ? items : next;
}
