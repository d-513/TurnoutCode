// The timeline's read-out: what the thing under the pointer (or the keyboard) is, in words, right next to it.
// One look for everything on the canvas: chats, commits, gatherings of commits, merges, branch ends and the
// small signs on branch names. It never takes room and never catches the pointer; where it goes is `placePeek`.
import type { ReactNode } from "react";
import { dayLabel, placePeek, RULER_H, type Box, type TimelineLayout } from "../../lib/graph";
import { harnessLabel, relativeTime, statusWord } from "../../lib/format";
import { subagentWords, summarise } from "../../lib/family";
import { cx } from "../../components/ui";
import { StatusMark, CommitCiMark } from "../../components/status";
import { ciSummaryText } from "../../lib/ci";
import { DiffCount, duration, tookMs } from "./ChatSheet";
import type { TimelineView } from "./useTimeline";
import { BranchName } from "../../components/BranchName";

export type PeekWhat =
  | { kind: "chat"; chat: number }
  | { kind: "commit"; mark: number }
  | { kind: "merge"; merge: number }
  /** An element that says what it is in `data-peek`. */
  | { kind: "text"; text: string; box: Box };

/** How it was reached decides the hint: a click or Enter. */
export type PeekBy = "pointer" | "keys";

const short = (sha: string) => sha.slice(0, 7);

/** Where the thing is on the canvas. */
export function peekBox(l: TimelineLayout, what: PeekWhat): Box | null {
  if (what.kind === "text") return what.box;
  if (what.kind === "chat") {
    const c = l.chats[what.chat];
    if (!c) return null;
    const h = c.sheet && !c.compact ? l.chatH : Math.min(10, l.chatH);
    return { x: c.x, y: c.y - h / 2, w: c.w, h };
  }
  if (what.kind === "commit") {
    const m = l.commits[what.mark];
    return m ? { x: m.x, y: m.y - 7, w: m.w, h: 14 } : null;
  }
  const g = l.merges[what.merge];
  return g ? { x: g.toX - 5, y: g.toY - 5, w: 10, h: 10 } : null;
}

export function Peek({ layout: l, what, by, view, now }: { layout: TimelineLayout; what: PeekWhat; by: PeekBy; view: TimelineView; now: number }) {
  const box = peekBox(l, what);
  if (!box) return null;
  const content = what.kind === "chat" ? chatPeek(l, what.chat, by, now) : what.kind === "commit" ? commitPeek(l, what.mark, by, now) : what.kind === "merge" ? mergePeek(l, what.merge, now) : <p className="whitespace-pre-line">{what.text}</p>;
  if (!content) return null;
  // A sheet says most of it already: its read-out waits a little longer, so moving across sheets stays calm.
  const sheet = what.kind === "chat" && by === "pointer" && l.chats[what.chat].sheet && !l.chats[what.chat].compact;
  const p = placePeek(box, view.width ? { left: view.left, top: view.top, width: view.width, height: view.height - RULER_H } : { left: 0, top: 0, width: l.width, height: l.bottom });
  return (
    <div className="pointer-events-none absolute z-50 h-0" style={{ left: p.left, top: p.top, width: p.width }}>
      <div
        role="tooltip"
        data-testid="peek"
        key={`${what.kind} ${what.kind === "text" ? what.text : what.kind === "chat" ? what.chat : what.kind === "commit" ? what.mark : what.merge}`}
        className={cx(
          "absolute left-0 flex w-max max-w-full animate-fade-in flex-col gap-0.5 rounded-xl bg-overlay px-3 py-2 text-xs leading-snug text-fg shadow-pop",
          sheet ? "[animation-delay:450ms]" : "[animation-delay:90ms]",
          p.above ? "bottom-0" : "top-0",
        )}
      >
        {content}
      </div>
    </div>
  );
}

const Facts = ({ children }: { children: ReactNode }) => <p className="flex flex-wrap items-baseline gap-x-2 text-2xs text-muted">{children}</p>;
const Hint = ({ children }: { children: ReactNode }) => <p className="pt-0.5 text-2xs text-faint">{children}</p>;

function chatPeek(l: TimelineLayout, i: number, by: PeekBy, now: number) {
  const c = l.chats[i];
  if (!c) return null;
  const b = c.block;
  const subs = summarise(c.subs);
  const waiting = b.status === "needs_approval" || subs.needsYou > 0;
  const word = c.settled && !c.live ? "Settled" : subs.needsYou && b.status !== "needs_approval" ? "Needs you" : statusWord(b.status);
  return (
    <>
      <p className="flex items-center gap-2 font-medium">
        <StatusMark status={b.status} label={false} />
        <span className="line-clamp-2">{b.title}</span>
      </p>
      <Facts>
        {word ? <span className={cx(waiting && "font-medium text-warn", b.status === "failed" && "text-err")}>{word}</span> : null}
        <span className="tabular-nums">{c.live ? `for ${duration(tookMs(b, now))}` : `took ${duration(tookMs(b, now))}, ${relativeTime(b.updated_at, now)}`}</span>
        <DiffCount block={b} />
        <span>{harnessLabel(b.harness)}</span>
      </Facts>
      <Facts>
        <span>
          on <BranchName inline name={b.branch} />
          {c.came ? (
            <>
              , moved here from <BranchName inline name={c.came.branch} /> {relativeTime(c.came.at, now)}
            </>
          ) : null}
        </span>
        {c.sub ? <span>Subagent</span> : null}
        {c.subs.length ? <span>{subagentWords(subs)}</span> : null}
      </Facts>
      <Hint>{by === "keys" ? `Enter opens it${c.live || c.sub ? "" : c.settled ? ", S brings it back" : ", S settles it"}` : `Click to open it${c.live || c.sub ? "" : c.settled ? ", right-click to bring it back" : ", right-click to settle it"}`}</Hint>
    </>
  );
}

function commitPeek(l: TimelineLayout, i: number, by: PeekBy, now: number) {
  const m = l.commits[i];
  if (!m) return null;
  const branch = l.lanes[m.lane].lane.branch;
  const n = m.commits.length;
  if (n === 1) {
    const c = m.commits[0];
    const ci = c.ci ?? null;
    return (
      <>
        <p className="line-clamp-2 font-medium">{c.subject || "(no message)"}</p>
        <Facts>
          {c.parents.length > 1 ? <span>Merge commit</span> : null}
          <span>{c.author}</span>
          <span>{relativeTime(c.at, now)}</span>
          <span className="font-mono">{short(c.sha)}</span>
        </Facts>
        {ci ? (
          <p className="flex items-center gap-1.5 pt-0.5 text-2xs">
            <CommitCiMark state={ci.state} />
            <span className={cx(ci.state === "failed" && "text-err", ci.state === "passed" && "text-ok", (ci.state === "running" || ci.state === "pending") && "text-warn", (ci.state === "cancelled" || ci.state === "neutral") && "text-muted")}>
              {ciSummaryText(ci)}
            </span>
          </p>
        ) : null}
        <Hint>
          {ci
            ? by === "keys"
              ? "Enter shows checks and commit"
              : "Click to see checks and commit"
            : by === "keys"
              ? "Enter shows it on the Code page"
              : "Click to see it on the Code page"}
        </Hint>
      </>
    );
  }
  const authors = [...new Set(m.commits.map((c) => c.author))];
  const who = authors.length > 2 ? `${authors.slice(0, 2).join(", ")} and ${authors.length - 2} more` : authors.join(" and ");
  const latest = [...m.commits].reverse().slice(0, 4);
  return (
    <>
      <p className="font-medium">
        {n} commits on <BranchName inline name={branch} size={13} />
      </p>
      <Facts>
        <span>{dayLabel(m.commits[0].at, m.commits[n - 1].at, now)}</span>
        <span>by {who}</span>
      </Facts>
      <ul className="flex flex-col pt-0.5">
        {latest.map((c) => (
          <li key={c.sha} className="flex min-w-0 items-center gap-2 text-2xs">
            {c.ci ? <CommitCiMark state={c.ci.state} /> : null}
            <span className="shrink-0 font-mono text-faint">{short(c.sha)}</span>
            <span className="min-w-0 truncate">{c.subject || "(no message)"}</span>
          </li>
        ))}
        {n > latest.length ? <li className="text-2xs text-muted">and {n - latest.length} older</li> : null}
      </ul>
      <Hint>{by === "keys" ? "Enter lists them" : "Click to list them"}</Hint>
    </>
  );
}

function mergePeek(l: TimelineLayout, i: number, now: number) {
  const g = l.merges[i];
  if (!g) return null;
  const m = g.merge;
  return (
    <>
      <p className="font-medium">
        <span className="font-mono">{l.lanes[g.from].lane.branch}</span> merged into <span className="font-mono">{l.lanes[g.to].lane.branch}</span>
      </p>
      <Facts>
        <span>{relativeTime(m.merged_at, now)}</span>
        <span className="font-mono">{short(m.commit)}</span>
      </Facts>
    </>
  );
}
