// A project's chats as the interface lists them, and who started whom. Shared by the sidebar and the chat page.
import { useMemo } from "react";
import type { Block } from "../bindings";
import { buildFamily, type Family } from "../lib/family";
import { useApp } from "./app";

const EMPTY_BLOCKS: Block[] = [];
const ts = (b: Block) => b.updated_at || b.created_at;

/** All chats of a project, newest first (graph lanes ∪ `cleaned_up` ∪ any loaded chat details). */
export function useProjectChats(projectId: string | undefined): Block[] {
  const graph = useApp((s) => (projectId ? s.graphs[projectId] : undefined));
  const details = useApp((s) => s.details);
  return useMemo(() => {
    if (!projectId) return EMPTY_BLOCKS;
    const byId = new Map<string, Block>();
    for (const lane of graph?.lanes ?? []) for (const b of lane.blocks) byId.set(b.id, b);
    // Finished one-shot subagents whose branch was deleted: no lane, still chats (their parent's reports name them).
    for (const b of graph?.cleaned_up ?? []) if (!byId.has(b.id)) byId.set(b.id, b);
    for (const d of Object.values(details)) {
      if (d.block.project_id === projectId && !d.block.reviewer && !byId.has(d.block.id)) byId.set(d.block.id, d.block);
    }
    if (!byId.size) return EMPTY_BLOCKS;
    return [...byId.values()].sort((a, b) => ts(b) - ts(a));
  }, [graph, details, projectId]);
}

/** Who started whom among the chats of a project. */
export function useFamily(projectId: string | undefined): Family<Block> {
  const chats = useProjectChats(projectId);
  return useMemo(() => buildFamily(chats), [chats]);
}

/** One chat of the project, as the list of chats has it (its title and agent change, so the record's copy is only a fallback). */
export function useChat(projectId: string | undefined, id: string): Block | undefined {
  const chats = useProjectChats(projectId);
  return useMemo(() => chats.find((c) => c.id === id), [chats, id]);
}
