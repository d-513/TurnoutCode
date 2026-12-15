// A task's rounds as stops on a short line: done ones in ink, the current one open, what is left faint.
import type { Task } from "../../bindings";
import { cx } from "../../components/ui";

export function Rounds({ task, className }: { task: Task; className?: string }) {
  const n = Math.max(task.limit, task.round);
  const over = task.state === "done" || task.state === "needs_you";
  return (
    <span className={cx("inline-flex shrink-0 items-center gap-[3px]", className)} aria-hidden>
      {Array.from({ length: n }, (_, i) => {
        const r = i + 1;
        const past = r < task.round || (r === task.round && over);
        const now = r === task.round && !over;
        return (
          <span
            key={r}
            className={cx(
              "h-[6px] w-[6px]",
              past ? (r === task.round && task.state === "needs_you" ? "bg-warn" : "bg-fg") : now ? "border border-fg" : "bg-line-strong",
            )}
          />
        );
      })}
    </span>
  );
}

/** "Round 2 of 3", "Done in 2 rounds", for small places. */
export function roundWords(t: Task): string {
  if (t.state === "done") return t.round === 1 ? "Done in 1 round" : `Done in ${t.round} rounds`;
  return `Round ${t.round} of ${Math.max(t.limit, t.round)}`;
}
