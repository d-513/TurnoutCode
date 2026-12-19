// What a chat started: its subagents, below the conversation, so that it is clear which chat is the parent. Each row
// opens the chat of the subagent. Finished one-shot subagents are not listed: each reported back into the conversation,
// and that report is where they are opened from; a quiet "Finished" line keeps them reachable. A subagent says who
// started it under its title (`StartedBy`).
import { useState } from "react";
import type { Block } from "../../bindings";
import { oneShot, shownBelow, spent, spentBelow, stateWords, summarise, type Family } from "../../lib/family";
import { relativeTime, STATUS_LABEL } from "../../lib/format";
import { href } from "../../lib/router";
import { cx } from "../../components/ui";
import { AgentLogo } from "../../components/AgentLogo";
import { StatusMark } from "../../components/status";
import { IconChevron } from "../../components/icons";
import { BranchName } from "../../components/BranchName";

/** The subagents of `block` that are still in view, however deep, in a list that starts closed: its line says in words
 *  what needs you and what runs. Nothing at all once every one of them has finished and reported back. */
export function StartedChats({ block, family }: { block: Block; family: Family<Block> }) {
  const [shown, setOpen] = useState(false);
  const [showDone, setShowDone] = useState(false);
  const below = shownBelow(family, block.id);
  if (!below.length) return null;
  const listed = new Set(below.map((d) => d.block.id));
  const done = spentBelow(family, block.id).filter((b) => !listed.has(b.id));
  const sum = summarise(below.map((d) => d.block));
  return (
    <section aria-label="Subagents" className="shrink-0 border-t border-line bg-surface">
      <div className="mx-auto w-full max-w-[47rem] px-4 md:px-6">
        <button
          type="button"
          aria-expanded={shown}
          onClick={() => setOpen(!shown)}
          className="flex h-9 w-full min-w-0 items-center gap-2 text-left text-xs transition-colors hover:text-fg pointer-coarse:h-11"
        >
          <IconChevron size={11} className={cx("shrink-0 text-faint transition-transform duration-150", shown && "rotate-90")} />
          <span className="shrink-0 font-medium text-fg">Subagents</span>
          <span className="min-w-0 truncate text-muted">
            {/* Amber is for what needs you only. */}
            {sum.needsYou ? <span className="text-warn">{stateWords({ ...sum, running: 0, failed: 0 })}</span> : null}
            {sum.needsYou && (sum.running || sum.failed) ? ", " : null}
            {stateWords({ ...sum, needsYou: 0 }) || (sum.needsYou ? null : below.length)}
          </span>
        </button>
        {shown ? (
          <div className="max-h-56 overflow-y-auto border-t border-line pb-1.5">
            <ul>
              {below.map(({ block: b, depth }) => (
                <Row key={b.id} b={b} depth={depth} above={family.parent.get(b.id) ?? block} />
              ))}
            </ul>
            {done.length ? (
              <>
                <button
                  type="button"
                  aria-expanded={showDone}
                  onClick={() => setShowDone(!showDone)}
                  className="flex h-8 w-full items-center gap-1.5 text-left text-xs text-faint transition-colors hover:text-muted pointer-coarse:h-11"
                >
                  Finished ({done.length})
                  <IconChevron size={11} className={cx("shrink-0 transition-transform duration-150", showDone && "rotate-90")} />
                </button>
                {showDone ? (
                  <ul>
                    {done.map((b) => (
                      <Row key={b.id} b={b} depth={1} above={family.parent.get(b.id) ?? block} />
                    ))}
                  </ul>
                ) : null}
              </>
            ) : null}
          </div>
        ) : null}
      </div>
    </section>
  );
}

function Row({ b, depth, above }: { b: Block; depth: number; above: Block }) {
  const needs = b.status === "needs_approval";
  const working = b.status === "running";
  const finished = spent(b);
  const word = needs ? "Needs you" : b.status === "failed" ? "Failed" : working ? null : b.status === "completed" ? relativeTime(b.updated_at) : STATUS_LABEL[b.status];
  return (
    <li>
      <a
        href={href({ name: "block", blockId: b.id, tab: "session" })}
        className="-mx-2 flex h-8 min-w-0 items-center gap-2.5 rounded-md px-2 text-[13px] transition-colors hover:bg-fg/[0.045] pointer-coarse:h-11"
      >
        {/* Under the chat that started it, in steps of the width of the mark. */}
        {depth > 1 ? <span aria-hidden className="shrink-0" style={{ width: Math.min(depth - 1, 3) * 16 - 10 }} /> : null}
        <StatusMark status={b.status} />
        <span className={cx("min-w-0 truncate", working ? "shimmer" : finished ? "text-muted" : "text-fg")}>{b.title || "Untitled chat"}</span>
        {b.harness !== above.harness ? <AgentLogo agent={b.harness} size={12} mono title className="shrink-0 text-faint" /> : null}
        <span className="flex-1" />
        {b.branch === above.branch ? null : <BranchName name={b.branch} iconClassName="text-ghost" className="max-w-[35%]! shrink text-2xs text-faint" />}
        {word ? <span className={cx("shrink-0 text-xs tabular-nums", needs ? "text-warn" : b.status === "failed" ? "text-err" : "text-faint")}>{word}</span> : null}
      </a>
    </li>
  );
}

/** Under the title of a chat that another chat started: whose it is, and whether it will report back. */
export function StartedBy({ block, parent }: { block: Block; parent: Block | undefined }) {
  const by = block.started_by;
  if (!by) return null;
  const link = (
    <a href={href({ name: "block", blockId: by.chat, tab: "session" })} className="text-fg underline decoration-ghost underline-offset-2 hover:decoration-fg">
      {parent?.title || "another chat"}
    </a>
  );
  return (
    <p className="shrink-0 truncate border-b border-line-soft px-4 py-1.5 text-xs text-muted md:px-6" data-testid="started-by">
      {by.detached ? <>Started by {link}</> : <>Subagent of {link}{oneShot(block) ? (spent(block) ? ", reported back" : ", reports back when it is done") : null}</>}
    </p>
  );
}
