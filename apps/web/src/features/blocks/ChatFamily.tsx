// What a chat started: its subagents, below the conversation, so that it is clear which chat is the parent. Each
// row opens the chat of the subagent. A subagent says who started it under its title (`StartedBy`).
import { useState } from "react";
import type { Block } from "../../bindings";
import { descendants, stateWords, summarise, type Family } from "../../lib/family";
import { relativeTime, STATUS_LABEL } from "../../lib/format";
import { href } from "../../lib/router";
import { cx } from "../../components/ui";
import { AgentLogo } from "../../components/AgentLogo";
import { StatusMark } from "../../components/status";
import { IconChevron } from "../../components/icons";

/** All subagents of `block`, however deep, in a list that opens folded when they are many and nothing is going on. */
export function StartedChats({ block, family }: { block: Block; family: Family<Block> }) {
  const below = descendants(family, block.id);
  const sum = summarise(below.map((d) => d.block));
  // Something that runs or waits is shown; a long list of finished ones is not in the way.
  const busy = sum.running + sum.needsYou + sum.failed > 0;
  const [open, setOpen] = useState<boolean | null>(null);
  if (!below.length) return null;
  const shown = open ?? (busy || below.length <= 3);
  return (
    <section aria-label="Subagents" className="shrink-0 border-t border-line bg-surface">
      <div className="mx-auto w-full max-w-[47rem] px-4 md:px-6">
        <button
          type="button"
          aria-expanded={shown}
          onClick={() => setOpen(!shown)}
          className="flex h-9 w-full items-center gap-2 text-left text-xs transition-colors hover:text-fg pointer-coarse:h-10"
        >
          <IconChevron size={11} className={cx("shrink-0 text-faint transition-transform duration-150", shown && "rotate-90")} />
          <span className="font-medium text-fg">Subagents</span>
          <span className={cx("text-muted", sum.needsYou > 0 && "text-warn")}>{stateWords(sum)}</span>
        </button>
        {shown ? (
          <ul className="max-h-52 overflow-y-auto border-t border-line pb-1">
            {below.map(({ block: b, depth }) => (
              <Row key={b.id} b={b} depth={depth} sameBranch={b.branch === block.branch} />
            ))}
          </ul>
        ) : null}
      </div>
    </section>
  );
}

function Row({ b, depth, sameBranch }: { b: Block; depth: number; sameBranch: boolean }) {
  const needs = b.status === "needs_approval";
  const working = b.status === "running";
  return (
    <li className="border-b border-line-soft last:border-b-0">
      <a
        href={href({ name: "block", blockId: b.id, tab: "session" })}
        className="flex min-h-9 items-center gap-2.5 py-1.5 text-sm transition-colors hover:bg-fg/[0.04] pointer-coarse:min-h-10"
        style={{ paddingLeft: Math.min(depth - 1, 3) * 16 }}
      >
        <StatusMark status={b.status} />
        <span className={cx("min-w-0 flex-1 truncate", working && "shimmer", !working && "text-fg")}>{b.title || "Untitled chat"}</span>
        <AgentLogo agent={b.harness} size={13} />
        {sameBranch ? null : <span className="max-w-[30%] shrink-0 truncate font-mono text-2xs text-faint">{b.branch}</span>}
        <span className={cx("shrink-0 text-2xs tabular-nums", needs ? "font-medium text-warn" : b.status === "failed" ? "text-err" : "text-faint")}>
          {needs ? "Needs you" : b.status === "failed" ? "Failed" : working ? "" : b.status === "completed" || b.status === "stopped" ? relativeTime(b.updated_at) : STATUS_LABEL[b.status]}
        </span>
      </a>
    </li>
  );
}

/** Under the title of a chat that another chat started. */
export function StartedBy({ block, parent }: { block: Block; parent: Block | undefined }) {
  const by = block.started_by;
  if (!by) return null;
  return (
    <p className="shrink-0 border-b border-line-soft px-4 py-1.5 text-xs text-muted md:px-6" data-testid="started-by">
      Started by{" "}
      <a href={href({ name: "block", blockId: by.chat, tab: "session" })} className="text-fg underline underline-offset-2">
        {parent?.title || "another chat"}
      </a>
    </p>
  );
}
