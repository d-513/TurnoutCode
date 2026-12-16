// Commits on the timeline: loading them for the lines that are shown, and their marks below the rails.
// A mark is a square stop; a gathering of commits too close to tell apart is a box with their count, which
// opens the list. Hovering only adds ink; what a mark is, the bar below says (and its title).
import { memo, useEffect, useRef, useState } from "react";
import type { BranchLane, GraphCommit, LaneCommits } from "../../bindings";
import { api } from "../../api/client";
import { dayLabel, type CommitMark, type LaneLayout } from "../../lib/graph";
import { relativeTime } from "../../lib/format";
import { navigate } from "../../lib/router";
import { cx } from "../../components/ui";
import { Popover } from "../../components/Popover";
import { laneColor } from "./Rails";

const short = (sha: string) => sha.slice(0, 7);

/** What a commit is, in one line: for a title, a label or the bar. */
export function commitWords(c: GraphCommit, now: number): string {
  return `${c.subject || "(no message)"}, ${c.author}, ${relativeTime(c.at, now)}, ${short(c.sha)}`;
}

/** What a mark holds, in words. */
export function markWords(m: CommitMark, branch: string, now: number): string {
  const n = m.commits.length;
  if (n === 1) return `Commit on ${branch}: ${commitWords(m.commits[0], now)}`;
  const authors = [...new Set(m.commits.map((c) => c.author))];
  const who = authors.length > 2 ? `${authors.slice(0, 2).join(", ")} and ${authors.length - 2} more` : authors.join(" and ");
  return `${n} commits on ${branch}, ${dayLabel(m.commits[0].at, m.commits[n - 1].at, now)}, by ${who}`;
}

/**
 * The commits of the branches that have a line, newest first. Only lines whose tip moved are asked for again; until an
 * answer comes the last one stays, so nothing jumps back and forth.
 */
export function useLaneCommits(projectId: string, shown: BranchLane[]): ReadonlyMap<string, GraphCommit[]> {
  const [known, setKnown] = useState<{ project: string; lanes: Map<string, { tip: string; commits: GraphCommit[] }> }>({ project: projectId, lanes: new Map() });
  const asking = useRef(new Set<string>());
  const lanes = known.project === projectId ? known.lanes : new Map<string, { tip: string; commits: GraphCommit[] }>();
  const wanted = shown.filter((l) => l.tip?.sha && lanes.get(l.branch)?.tip !== l.tip.sha);
  const key = wanted.map((l) => `${l.branch}@${l.tip!.sha}`).join(" ");
  useEffect(() => {
    const ask = wanted.filter((l) => !asking.current.has(`${projectId} ${l.branch}@${l.tip!.sha}`));
    if (!ask.length) return;
    const keys = ask.map((l) => `${projectId} ${l.branch}@${l.tip!.sha}`);
    keys.forEach((k) => asking.current.add(k));
    const tips = new Map(ask.map((l) => [l.branch, l.tip!.sha]));
    api
      .graphCommits(projectId, { branches: [...tips.keys()], limit: null })
      .then((got: LaneCommits[]) =>
        setKnown((k) => {
          const next = new Map(k.project === projectId ? k.lanes : []);
          for (const l of got) next.set(l.branch, { tip: tips.get(l.branch) ?? "", commits: l.commits });
          // Asked for and not there: it has none of its own.
          for (const [b, tip] of tips) if (!got.some((l) => l.branch === b)) next.set(b, { tip, commits: [] });
          return { project: projectId, lanes: next };
        }),
      )
      .catch(() => {})
      .finally(() => keys.forEach((k) => asking.current.delete(k)));
  }, [projectId, key]);
  const out = useRef<{ from: Map<string, { tip: string; commits: GraphCommit[] }> | null; map: Map<string, GraphCommit[]> }>({ from: null, map: new Map() });
  if (out.current.from !== lanes) out.current = { from: lanes, map: new Map([...lanes].filter(([, v]) => v.commits.length).map(([b, v]) => [b, v.commits])) };
  return out.current.map;
}

export const CommitMarkButton = memo(function CommitMarkButton({
  mark: m,
  index,
  lane,
  projectId,
  now,
  lit,
  dim,
  onZoom,
}: {
  mark: CommitMark;
  index: number;
  lane: LaneLayout;
  projectId: string;
  now: number;
  /** Its branch is under the pointer or selected. */
  lit: boolean;
  dim: boolean;
  /** Zoom in on the run of commits it gathers. */
  onZoom: (from: number, to: number) => void;
}) {
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLButtonElement>(null);
  const branch = lane.lane.branch;
  const n = m.commits.length;
  const color = laneColor(lane);
  const words = markWords(m, branch, now);
  const show = (c: GraphCommit) => navigate({ name: "code", projectId, branch, commit: c.sha });
  const h = Math.max(10, lane.band - 2);
  const hit = Math.max(h, 14);
  return (
    <>
      <button
        ref={ref}
        type="button"
        data-commit={index}
        data-no-pan
        data-testid={n === 1 ? "commit" : "commits"}
        aria-label={words}
        aria-haspopup={n > 1 ? "menu" : undefined}
        aria-expanded={n > 1 ? open : undefined}
        title={n === 1 ? `${m.commits[0].subject}\n${m.commits[0].author}, ${relativeTime(m.commits[0].at, now)}\n${short(m.commits[0].sha)}` : `${words}\n${m.commits
          .slice(-6)
          .reverse()
          .map((c) => `${short(c.sha)} ${c.subject}`)
          .join("\n")}${n > 6 ? `\nand ${n - 6} more` : ""}`}
        onClick={() => (n === 1 ? show(m.commits[0]) : setOpen((o) => !o))}
        className={cx("group/commit absolute z-10 flex items-center justify-center", dim && "opacity-25")}
        style={{ left: m.x - (hit - Math.min(hit, m.w)) / 2, width: Math.max(m.w, hit), top: m.y - hit / 2, height: hit }}
      >
        {n === 1 ? (
          <span
            className={cx("block size-1.5 border transition-colors group-hover/commit:border-fg group-hover/commit:bg-fg group-focus-visible/commit:bg-fg", m.merge && "bg-bg")}
            style={{ borderColor: color, background: m.merge ? undefined : color, opacity: lit || lane.state === "spine" || lane.state === "current" ? 1 : 0.7 }}
          />
        ) : (
          <span
            className="flex items-center justify-center rounded-sm border bg-bg font-mono text-2xs leading-none text-muted tabular-nums transition-colors group-hover/commit:border-fg group-hover/commit:text-fg"
            style={{ width: m.w, height: h, borderColor: color }}
          >
            {m.w >= String(n).length * 7 + 4 ? n : null}
          </span>
        )}
      </button>
      {open ? (
        <Popover anchor={ref} onClose={() => setOpen(false)} className="w-[min(26rem,calc(100vw-16px))]">
          <div role="menu" aria-label={`${n} commits on ${branch}`} className="flex flex-col">
            <p className="px-2 pt-1 pb-1.5 text-xs text-muted">{words}</p>
            {[...m.commits].reverse().map((c, i) => (
              <button
                key={c.sha}
                type="button"
                role="menuitem"
                autoFocus={i === 0}
                onClick={() => {
                  setOpen(false);
                  show(c);
                }}
                className="flex min-h-8 w-full items-baseline gap-2 rounded-md px-2 py-1 text-left text-sm outline-none hover:bg-fg/[0.06] focus:bg-fg/[0.06]"
              >
                <span className="shrink-0 font-mono text-2xs text-faint">{short(c.sha)}</span>
                <span className="min-w-0 flex-1 truncate text-fg">{c.subject || "(no message)"}</span>
                <span className="shrink-0 text-2xs text-muted">
                  {c.author}, {relativeTime(c.at, now)}
                </span>
              </button>
            ))}
            {m.commits[n - 1].at > m.commits[0].at ? (
              <>
                <div className="my-1 border-t border-line" />
                <button
                  type="button"
                  role="menuitem"
                  onClick={() => {
                    setOpen(false);
                    onZoom(m.x, m.x + m.w);
                  }}
                  className="flex h-8 w-full items-center rounded-md px-2 text-left text-sm text-fg outline-none hover:bg-fg/[0.06] focus:bg-fg/[0.06]"
                >
                  Zoom in on them
                </button>
              </>
            ) : null}
          </div>
        </Popover>
      ) : null}
    </>
  );
});
