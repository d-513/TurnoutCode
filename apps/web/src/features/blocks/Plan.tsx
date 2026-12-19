// The agent's task list (Claude's TodoWrite, Codex's update_plan, ...). Three places: pinned above the message bar as
// "Plan 3/7 · what is being done" (`PlanPanel`), as one line on the track each time it changed (`PlanLine`), and inside a
// subagent's own track. Marks are shapes (DESIGN.md): dash = done, moving bar = being done, open square = still to do.
import { memo, useMemo, useState } from "react";
import type { Block, PlanEntry, SessionEvent } from "../../bindings";
import { IconChevron } from "../../components/icons";
import { cx, Spinner } from "../../components/ui";
import { currentPlans, fraction, isMain, planName, progress, type PlanList } from "../../lib/plans";
import type { ItemOf } from "../../lib/timeline";
import { CHEVRON, DASH, LINE, Tick } from "./ToolCall";

/** The entries of one list. `running`: the agent is at work, so what is "in progress" is being done. */
export function PlanEntries({ entries, running, className }: { entries: PlanEntry[]; running: boolean; className?: string }) {
  return (
    <ol className={cx("min-w-0", className)}>
      {entries.map((e, i) => (
        <li key={i} data-status={e.status} className="flex items-start gap-2.5 py-[3px] text-[13px] leading-5">
          <span aria-hidden className="mt-[3px] inline-flex size-3.5 shrink-0 items-center justify-center">
            {e.status === "completed" ? (
              <span className="w-2 border-t border-faint" />
            ) : e.status === "in_progress" ? (
              running ? <Spinner size={12} className="text-fg" /> : <span className="size-2 border border-fg" />
            ) : (
              <span className="size-2 border border-faint" />
            )}
          </span>
          <span className="sr-only">{{ completed: "Done: ", in_progress: "In progress: ", pending: "To do: " }[e.status]}</span>
          <span
            className={cx(
              "min-w-0 flex-1 wrap-anywhere",
              e.status === "in_progress" && running ? "shimmer" : e.status === "completed" ? "text-faint" : e.status === "in_progress" ? "text-fg" : "text-muted",
            )}
          >
            {e.content}
          </span>
        </li>
      ))}
    </ol>
  );
}

/** A change of the list, on the chat's track: closed, "Plan: 4/7 · what is being done"; opened, the list as it was then. */
export const PlanLine = memo(function PlanLine({ it, inside = false }: { it: ItemOf<"plan">; inside?: boolean }) {
  const [open, setOpen] = useState(false);
  const p = it.payload;
  const sum = progress(p.entries);
  const name = inside ? "Plan" : planName({ session: p.session_id ?? null, planId: p.plan_id });
  return (
    <>
      <Tick>{DASH}</Tick>
      <button type="button" onClick={() => setOpen(!open)} aria-expanded={open} className={LINE}>
        <span className="min-w-0 shrink-0 truncate">
          {name}: <span className="tabular-nums">{fraction(sum)}</span>
        </span>
        {sum.current && !open ? <span className="min-w-0 truncate text-xs text-faint">{sum.current}</span> : null}
        <IconChevron size={11} className={cx(CHEVRON, open && "rotate-90")} />
      </button>
      {open ? <PlanEntries entries={p.entries} running={false} className="mt-0.5 mb-1.5" /> : null}
    </>
  );
});

/** The lists with nothing of their own to be shown in: a subagent whose track holds its list shows it there. */
function homeless(lists: PlanList[], events: SessionEvent[]): PlanList[] {
  const subagents = new Set(events.flatMap((e) => (e.payload.type === "subagent" ? [e.payload.session_id] : [])));
  return lists.filter((l) => l.session === null || !subagents.has(l.session));
}

/** What a list of a subagent is called: its parent's call, if that is known. */
function whose(l: PlanList, events: SessionEvent[]): string | undefined {
  if (!l.planId.startsWith("plan:")) return undefined;
  const call = l.planId.slice("plan:".length);
  const title = events.findLast((e) => e.payload.type === "tool_call" && e.payload.tool_call_id === call);
  const text = title?.payload.type === "tool_call" ? title.payload.title.trim() : "";
  return text ? (text.length > 40 ? `${text.slice(0, 39)}…` : text) : undefined;
}

/**
 * Pinned above the message bar. Closed it is one line: "Plan 3/7 · the entry that is being done" with ink passing
 * along it while the agent works. Other lists (a subagent's, when it has no track to show it on) follow, closed.
 */
export function PlanPanel({ block, events }: { block: Block; events: SessionEvent[] }) {
  const lists = useMemo(() => homeless(currentPlans(events), events), [events]);
  const running = block.status === "running";
  // The list is on the chat but not among the events that were loaded: only how far it is.
  if (!lists.length) return block.plan ? <Section><Row name="Plan" sum={block.plan} entries={null} running={running} /></Section> : null;
  return (
    <Section>
      {lists.map((l) => (
        <Row key={l.key} name={planName(l, whose(l, events))} sum={progress(l.entries)} entries={l.entries} running={running} open={isMain(l) ? undefined : false} />
      ))}
    </Section>
  );
}

function Section({ children }: { children: React.ReactNode }) {
  return (
    <section aria-label="Task list" className="shrink-0 border-t border-line bg-surface">
      <div className="mx-auto w-full max-w-[47rem] px-4 md:px-6">{children}</div>
    </section>
  );
}

function Row({ name, sum, entries, running, open: initial }: { name: string; sum: { done: number; total: number; current?: string | null }; entries: PlanEntry[] | null; running: boolean; open?: boolean }) {
  const [toggled, setToggled] = useState<boolean | null>(null);
  const open = (toggled ?? initial ?? false) && !!entries;
  const finished = sum.done === sum.total;
  const body = (
    <>
      {entries ? <IconChevron size={11} className={cx("shrink-0 text-faint transition-transform duration-150", open && "rotate-90")} /> : null}
      <span className="shrink-0 font-medium text-fg">{name}</span>
      <span className="shrink-0 text-muted tabular-nums">{fraction(sum)}</span>
      {sum.current && !open ? <span className={cx("min-w-0 truncate", running ? "shimmer" : "text-faint")}>{sum.current}</span> : null}
      {finished && !open ? <span className="text-faint">Done</span> : null}
    </>
  );
  const row = "flex h-9 w-full min-w-0 items-center gap-2 text-left text-xs pointer-coarse:h-11";
  return (
    <div className="border-line [&+&]:border-t">
      {entries ? (
        <button type="button" aria-expanded={open} onClick={() => setToggled(!open)} className={cx(row, "transition-colors hover:text-fg")}>
          {body}
        </button>
      ) : (
        <p className={row}>{body}</p>
      )}
      {open ? <PlanEntries entries={entries!} running={running} className="max-h-52 overflow-y-auto pt-0.5 pb-2" /> : null}
    </div>
  );
}
