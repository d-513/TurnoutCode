// The agent's task lists (`SessionPayload.plan`): which ones a chat has now, and how far they are. Pure.
import type { PlanEntry, SessionEvent } from "../bindings";

export type PlanList = {
  /** `session/planId`: what a later event replaces. */
  key: string;
  planId: string;
  /** The subagent (child session) whose list it is; `null`: the chat's agent. */
  session: string | null;
  entries: PlanEntry[];
  seq: number;
};

/** The chat's own list, as against the lists of subagents (`protocol::plans::is_main`). */
export function isMain(l: { session: string | null; planId: string }): boolean {
  return l.session === null && !l.planId.startsWith("plan:");
}

/** The lists as they are now: the latest event of each, without those that were removed. The chat's own comes first. */
export function currentPlans(events: SessionEvent[]): PlanList[] {
  const lists = new Map<string, PlanList>();
  for (const ev of events) {
    const p = ev.payload;
    if (p.type !== "plan") continue;
    const key = `${p.session_id ?? ""}/${p.plan_id}`;
    const old = lists.get(key);
    if (old && old.seq > ev.seq) continue;
    if (p.entries.length === 0) lists.delete(key);
    else lists.set(key, { key, planId: p.plan_id, session: p.session_id ?? null, entries: p.entries, seq: ev.seq });
  }
  return [...lists.values()].sort((a, b) => Number(isMain(b)) - Number(isMain(a)) || b.seq - a.seq);
}

export type Progress = { done: number; total: number; current: string | null };

export function progress(entries: PlanEntry[]): Progress {
  return {
    done: entries.filter((e) => e.status === "completed").length,
    total: entries.length,
    current: entries.find((e) => e.status === "in_progress")?.content ?? null,
  };
}

/** "3/7" */
export const fraction = (p: { done: number; total: number }) => `${p.done}/${p.total}`;

/** The name of a list: "Plan", or a subagent's ("Subagent plan", or its own title). */
export function planName(l: { session: string | null; planId: string }, whose?: string): string {
  return isMain(l) ? "Plan" : whose ? `${whose} plan` : "Subagent plan";
}
