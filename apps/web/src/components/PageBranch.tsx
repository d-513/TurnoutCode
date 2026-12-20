// "Which branch is this page about": ONE place and ONE control. `Layout` renders it in the breadcrumb, right after the
// project ("webshop › feat/login ▾ › Code"), and on a phone as the title of the top bar. Pages don't render it.
// It navigates, it never moves anything: picking another branch goes to the same place there (Code on main → Code on
// feat/x with the file you had; a chat → that branch's chat; New chat → New chat on that branch), `lib/places.ts`.
// Moving a chat to another branch is the chat's own action (its ⋯ menu).
//
// Also the slots `Layout` gives pages for things that belong in its bars: the phone's row under the top bar (a chat's
// title and facts) and the end of the place row (what can stand beside a chat, a dashboard's controls).
import { createContext } from "react";
import type { Route } from "../lib/router";
import { switchBranch, type ChatRef } from "../lib/places";
import { pickable } from "../lib/graph";
import { useApp } from "../store/app";
import { useProjectChats } from "../store/chats";
import { useSettled } from "../store/settled";
import { getMemory } from "../store/remembered";
import { branchNames } from "../features/graph/NewChatView";
import { branchOptions } from "../features/graph/ChatComposer";
import { branchGlyph } from "./BranchName";
import { Picker } from "./Popover";
import { cx } from "./ui";

/** The phone shell's row under the top bar (null on a desk). */
export const PhoneRowSlot = createContext<HTMLElement | null>(null);
/** The rest of the place row on a desk, the end of the phone's row: the toggles of what stands beside a chat; the
 * dashboard shown and its controls. */
export const PaneSlot = createContext<HTMLElement | null>(null);

/** Chats as `lib/places.ts` needs them. */
export function useChatRefs(projectId: string | undefined): ChatRef[] {
  const chats = useProjectChats(projectId);
  const { settled } = useSettled();
  return chats.map((c) => ({ id: c.id, branch: c.branch, settled: settled.has(c.id), child: !!c.started_by, at: c.updated_at || c.created_at }));
}

export function PageBranch({ projectId, branch, route, className }: { projectId: string; branch: string; route: Route; className?: string }) {
  const graph = useApp((s) => s.graphs[projectId]);
  const refs = useChatRefs(projectId);
  const names = graph ? [...new Set([branch, ...pickable(branchNames(graph), graph.lanes, [branch])])] : [branch];
  const options = branchOptions(names, graph?.lanes, [branch]);
  return (
    <Picker
      label="Branch"
      mono
      searchable={options.length > 8}
      icon={branchGlyph(13)}
      value={branch}
      options={options}
      onChange={(b) => {
        if (b !== branch) location.hash = switchBranch(route, projectId, b, getMemory(projectId), refs);
      }}
      className={cx("max-w-72 shrink! text-xs!", className)}
    />
  );
}
