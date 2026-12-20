// What a chat started: its subagents, as one line in the message bar's width above it. Each row opens the chat of the
// subagent. Finished one-shot subagents each reported back into the conversation; they are counted on the line and
// follow the others, muted, once it is open. A subagent says who started it under its title (`StartedBy`).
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

/** The subagents of `block` that are still in view, however deep, as one quiet line above the message bar, in its
 *  width: what needs you, what runs, how many finished. It opens into the rows; finished ones follow the others, muted.
 *  Nothing at all once every one of them has finished and reported back and none is left to open. */
export function StartedChats({ block, family }: { block: Block; family: Family<Block> }) {
  const [open, setOpen] = useState(false);
  const below = shownBelow(family, block.id);
  if (!below.length) return null;
  const listed = new Set(below.map((d) => d.block.id));
  const done = spentBelow(family, block.id).filter((b) => !listed.has(b.id));
  const sum = summarise(below.map((d) => d.block));
  // The rest (answered, stopped, queued) is neither of these: it still counts as a subagent in view.
  const active = stateWords({ ...sum, needsYou: 0 });
  const rest = [active || (sum.needsYou ? "" : `${below.length} in view`), done.length ? `${done.length} finished` : ""].filter(Boolean);
  return (
    <section aria-label="Subagents" className="shrink-0 px-3 md:px-6">
      <div className="mx-auto max-w-[44rem]">
        <button
          type="button"
          aria-expanded={open}
          onClick={() => setOpen(!open)}
          className="group/fam flex h-8 w-full min-w-0 items-center gap-1.5 px-1 text-left text-[13px] text-muted transition-colors hover:text-fg focus-visible:text-fg pointer-coarse:h-11"
        >
          <IconChevron size={11} className={cx("shrink-0 text-faint transition-transform duration-150", open && "rotate-90")} />
          <StatusMark status={sum.needsYou ? "needs_approval" : sum.running ? "running" : sum.failed ? "failed" : "completed"} />
          <span className="shrink-0 font-medium text-fg">Subagents</span>
          <span className="min-w-0 truncate">
            {sum.needsYou ? <span className="text-warn">{stateWords({ ...sum, running: 0, failed: 0 })}</span> : null}
            {sum.needsYou && rest.length ? " · " : null}
            {rest.join(" · ")}
          </span>
        </button>
        {open ? (
          <ul className="mb-1 max-h-56 overflow-y-auto">
            {below.map(({ block: b, depth }) => (
              <Row key={b.id} b={b} depth={depth} above={family.parent.get(b.id) ?? block} />
            ))}
            {done.map((b) => (
              <Row key={b.id} b={b} depth={1} above={family.parent.get(b.id) ?? block} />
            ))}
          </ul>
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
        className="flex h-8 min-w-0 items-center gap-2.5 rounded-md py-0 pr-1 pl-[21px] text-[13px] transition-colors hover:bg-fg/[0.045] focus-visible:bg-fg/[0.045] pointer-coarse:h-11"
      >
        {/* Under the chat that started it, in steps of the width of the mark. */}
        {depth > 1 ? <span aria-hidden className="shrink-0" style={{ width: Math.min(depth - 1, 3) * 16 - 10 }} /> : null}
        <StatusMark status={b.status} />
        <span className={cx("min-w-0 truncate", working ? "shimmer" : finished ? "text-muted" : "text-fg")}>{b.title || "Untitled chat"}</span>
        {b.harness !== above.harness ? <AgentLogo agent={b.harness} size={12} mono title className="shrink-0 text-faint" /> : null}
        {b.branch === above.branch ? null : <BranchName name={b.branch} iconClassName="text-ghost" className="max-w-[35%]! shrink-[2] text-2xs text-faint" />}
        <span className="flex-1" />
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
