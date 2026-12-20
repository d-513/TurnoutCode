// The project's Tries (`#/projects/:id/tries`): every Try N× its chats belong to, newest first, each a link to its
// page. Known from the chats themselves (`Block.task.trial`), so it needs nothing more from the Hub.
import { useEffect } from "react";
import type { Block } from "../../bindings";
import { loadGraph } from "../../store/app";
import { useProjectChats } from "../../store/chats";
import { href } from "../../lib/router";
import { relativeTime } from "../../lib/format";
import { PageHeader } from "../../components/Layout";
import { StatusMark } from "../../components/status";
import { ButtonLink, EmptyState } from "../../components/ui";

type TryGroup = { id: string; goal: string; tries: Block[]; at: number };

/** Chats that are attempts of a Try, grouped by Try, newest first. */
export function triesOf(chats: readonly Block[]): TryGroup[] {
  const by = new Map<string, TryGroup>();
  for (const b of chats) {
    const t = b.task?.trial;
    if (!t) continue;
    const g = by.get(t.id) ?? { id: t.id, goal: b.task!.goal, tries: [], at: 0 };
    g.tries.push(b);
    g.at = Math.max(g.at, b.created_at);
    by.set(t.id, g);
  }
  for (const g of by.values()) g.tries.sort((a, b) => (a.task?.trial?.index ?? 0) - (b.task?.trial?.index ?? 0));
  return [...by.values()].sort((a, b) => b.at - a.at);
}

export function TriesView({ projectId }: { projectId: string }) {
  const chats = useProjectChats(projectId);
  useEffect(() => {
    void loadGraph(projectId).catch(() => {});
  }, [projectId]);
  const groups = triesOf(chats);
  return (
    <div className="mx-auto w-full max-w-3xl px-4 pt-6 pb-12 md:pt-10">
      <PageHeader title="Tries" />
      {groups.length ? (
        <ol className="border-t border-line">
          {groups.map((g) => (
            <li key={g.id} className="border-b border-line">
              <a href={href({ name: "trial", projectId, trialId: g.id })} className="flex flex-col gap-1 px-2 py-3 transition-colors hover:bg-fg/[0.04]">
                <span className="text-sm font-medium text-fg">{g.goal || "Try"}</span>
                <span className="flex flex-wrap items-center gap-3 text-xs text-muted">
                  {g.tries.map((b) => (
                    <span key={b.id} className="inline-flex items-center gap-1.5">
                      <StatusMark status={b.status} label={false} />
                      Try {b.task?.trial?.index}
                    </span>
                  ))}
                  <span className="text-faint">{relativeTime(g.at)}</span>
                </span>
              </a>
            </li>
          ))}
        </ol>
      ) : (
        <EmptyState
          title="No tries yet"
          description="A Try gives the same task to several agents at once, each on a branch of its own, and a reviewer recommends one. Start one from a new chat: Task, then Tries."
          action={
            <ButtonLink href={href({ name: "new-chat", projectId })} size="sm">
              New chat
            </ButtonLink>
          }
          className="border-none"
        />
      )}
    </div>
  );
}
