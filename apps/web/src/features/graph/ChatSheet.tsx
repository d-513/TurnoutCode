// A chat on the timeline: a sheet as long as the chat took, with as much written on it as there is room for.
import { memo } from "react";
import type { Block } from "../../bindings";
import { isLive, SETTLED_W, type ChatLayout } from "../../lib/graph";
import { harnessLabel, inInk, STATUS_LABEL } from "../../lib/format";
import { href } from "../../lib/router";
import { cx } from "../../components/ui";
import { AgentLogo } from "../../components/AgentLogo";
import { StatusMark } from "../../components/status";
import { IconSettle } from "../../components/icons";
import { SETTLE, settleTone, UNSETTLE } from "../../components/Settle";
import { Rounds, roundWords } from "../tasks/Rounds";
import { subagentWords, summarise } from "../../lib/family";
import { fraction } from "../../lib/plans";

/** `45s`, `24m`, `2h 10m`, `3d 4h` */
export function duration(ms: number): string {
  const m = Math.floor(ms / 60_000);
  if (m < 1) return `${Math.max(0, Math.round(ms / 1000))}s`;
  if (m < 60) return `${m}m`;
  const h = Math.floor(m / 60);
  if (h < 24) return m % 60 ? `${h}h ${m % 60}m` : `${h}h`;
  return h % 24 ? `${Math.floor(h / 24)}d ${h % 24}h` : `${h / 24}d`;
}
export const tookMs = (b: Block, now: number) => (isLive(b) ? now : b.updated_at) - b.created_at;

export function DiffCount({ block: b }: { block: Block }) {
  if (!b.lines_added && !b.lines_deleted) return null;
  return (
    <span className="shrink-0 font-mono text-2xs tabular-nums">
      <span className="text-ok">+{b.lines_added}</span> <span className="text-err">−{b.lines_deleted}</span>
    </span>
  );
}

export const ChatSheet = memo(function ChatSheet({
  chat: c,
  height,
  now,
  focused,
  dim,
  viewWidth,
  onSettle,
}: {
  chat: ChatLayout;
  height: number;
  now: number;
  /** Where the arrow keys are. */
  focused: boolean;
  dim: boolean;
  viewWidth: number;
  onSettle: (id: string) => void;
}) {
  const b = c.block;
  const { w } = c;
  // What a subagent needs is what its chat needs: the sheet is what the user opens.
  const subs = summarise(c.subs);
  const waiting = b.status === "needs_approval" || subs.needsYou > 0;
  const failed = b.status === "failed";
  const word = waiting ? "Needs you" : failed ? "Failed" : b.status === "planned" || b.status === "blocked" || b.status === "queued_for_lease" || b.status === "stopped" ? STATUS_LABEL[b.status] : null;
  const canSettle = !c.live && w >= 150;
  const task = b.task;
  return (
    <div
      data-chat={c.index}
      data-testid="sheet"
      className={cx(
        "group/sheet absolute z-10 bg-overlay outline transition-[outline-color] duration-100 -outline-offset-1",
        // What still runs is open towards Now.
        c.live ? "rounded-l-lg" : "rounded-lg",
        focused ? "outline-2 -outline-offset-2 outline-fg" : waiting ? "outline-warn" : c.live ? "outline-line-strong hover:outline-faint" : "outline-line hover:outline-line-strong",
        // A veil, not transparency: the rail underneath must not strike the title through.
        dim && "after:pointer-events-none after:absolute after:inset-0 after:bg-bg/65",
      )}
      style={{ left: c.x, top: c.y - height / 2, width: w, height, background: waiting ? "color-mix(in oklab, var(--color-warn) 10%, var(--color-overlay))" : undefined }}
    >
      <a
        href={href({ name: "block", blockId: b.id, tab: "session" })}
        aria-label={`${b.title}, ${STATUS_LABEL[b.status]}${task ? `, task: ${roundWords(task)}` : ""}`}
        data-testid="session"
        tabIndex={-1}
        className={cx("flex h-full animate-fade-in items-center rounded-[inherit]", canSettle && "pr-7")}
      >
        {/* Stays at the edge of the view while a long chat is scrolled through. */}
        <span className={cx("sticky left-2 flex min-w-0 items-center gap-2 pl-2 text-sm leading-5", w < 100 ? "pr-1" : "pr-2.5")} style={{ maxWidth: Math.max(60, Math.min(w, viewWidth || w) - (canSettle ? 28 : 0)) }}>
          <StatusMark status={b.status} label={false} />
          {w >= 64 ? <span className={cx("min-w-0 truncate font-medium", waiting || inInk(b.status) ? "text-fg" : "text-muted")}>{b.title}</span> : null}
          {word && w >= 150 ? <span className={cx("shrink-0 text-2xs font-medium", waiting ? "text-warn" : failed ? "text-err" : "text-muted")}>{word}</span> : null}
          {c.subs.length && w >= 190 ? (
            // The title comes first: on a narrow sheet only how many, the words are in the bar below and the label.
            <span className="inline-flex shrink-0 items-center gap-1.5 text-2xs text-muted" data-testid="subagents">
              {subs.running ? <StatusMark status="running" label={false} /> : null}
              {w >= 560 ? subagentWords(subs) : <span className="tabular-nums">{subs.total}</span>}
            </span>
          ) : null}
          {task && w >= 120 ? <Rounds task={task} /> : null}
          {task && !word && w >= 230 ? <span className="shrink-0 text-2xs text-muted tabular-nums">{roundWords(task)}</span> : null}
          {!task && !word && w >= 190 ? <span className="shrink-0 text-2xs text-faint tabular-nums">{b.plan && b.status === "running" ? fraction(b.plan) : duration(tookMs(b, now))}</span> : null}
          {w >= 300 ? <DiffCount block={b} /> : null}
          {w >= 260 ? (
            <span className="inline-flex shrink-0 items-center gap-1 text-2xs text-faint">
              <AgentLogo agent={b.harness} size={12} mono />
              {w >= 440 ? harnessLabel(b.harness) : null}
            </span>
          ) : null}
        </span>
      </a>
      {canSettle ? (
        <button
          type="button"
          aria-label={SETTLE}
          data-peek="Settle: it moves out of the way, into Settled in the sidebar"
          tabIndex={-1}
          onClick={() => onSettle(b.id)}
          className="absolute inset-y-0 right-0 grid w-7 place-items-center rounded-[inherit] text-faint opacity-0 transition-[opacity,color] duration-100 group-hover/sheet:opacity-100 hover:text-fg [@media(hover:none)]:hidden"
        >
          <IconSettle size={13} />
        </button>
      ) : null}
    </div>
  );
});

/** A settled chat: the mark is drawn with the rails. Next to it is room to bring the chat back. */
export function SettledChat({ chat: c, focused, onUnsettle }: { chat: ChatLayout; focused: boolean; onUnsettle?: (id: string) => void }) {
  const b = c.block;
  return (
    <div data-chat={c.index} className="group/settled absolute z-10 flex h-5 items-center" style={{ left: c.x - 3, top: c.y - 10 }}>
      <a
        href={href({ name: "block", blockId: b.id, tab: "session" })}
        aria-label={`${b.title}, ${c.sub ? (c.live ? "Subagent, working" : "Subagent") : "Settled"}`}
        data-settled
        data-testid="session"
        tabIndex={-1}
        className={cx("h-5 rounded-md", focused && "outline-2 outline-fg")}
        style={{ width: SETTLED_W + 6 }}
      />
      {c.settled && !c.live && onUnsettle ? (
        <button
          type="button"
          aria-label={UNSETTLE}
          data-peek="Settled. Bring it back among the chats"
          tabIndex={-1}
          onClick={() => onUnsettle(b.id)}
          className="grid size-5 place-items-center rounded-sm bg-bg opacity-0 transition-[opacity,color] duration-100 group-hover/settled:opacity-100 [@media(hover:none)]:hidden"
        >
          <span className={cx("grid size-5 place-items-center rounded-sm", settleTone(true))}>
            <IconSettle size={12} />
          </span>
        </button>
      ) : null}
    </div>
  );
}
