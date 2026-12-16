// Tags made in folders, as quiet labels on the line of the branch that has them.
import type { GraphTag } from "../../bindings";
import type { TimelineLayout } from "./layout";

export interface TagPlace {
  name: string;
  commit: string;
  x: number;
  /** Below the rail and its commits. */
  y: number;
}

/** Where each tag goes: at its commit's time on its branch's line, kept within the line. Tags of branches without a line are left out. */
export function placeTags(layout: TimelineLayout, tags: GraphTag[]): TagPlace[] {
  const out: TagPlace[] = [];
  for (const t of tags) {
    const i = t.branch == null ? undefined : layout.model.byBranch.get(t.branch);
    const l = i === undefined ? undefined : layout.lanes[i];
    if (!l) continue;
    const x = Math.min(Math.max(layout.scale.at(t.at), l.spanStart), l.spanEnd);
    out.push({ name: t.name, commit: t.commit, x, y: l.railY + layout.chatH / 2 + l.band });
  }
  return out;
}
