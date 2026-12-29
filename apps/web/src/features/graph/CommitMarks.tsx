// Commits on the timeline: loading them for the lines that are shown, and their marks below the rails.
// A mark is a square stop (or a crisp CI check/cross/bar when the commit has forge CI); a gathering of
// commits too close to tell apart is a box with their count, which opens the list. Hovering only adds
// ink; what a mark is, the read-out next to it says (Peek.tsx).
import { memo, useEffect, useMemo, useRef, useState } from "react";
import type { BranchLane, CommitCi, CommitCiCheck, CommitCiState, GraphCommit, LaneCommits } from "../../bindings";
import { api } from "../../api/client";
import { dayLabel, type CommitMark, type LaneLayout } from "../../lib/graph";
import { aggregateCommitsCi, CHECK_STATE_LABEL, ciSummaryText, formatCheckDuration, overlayCommitCi, safeHttpUrl } from "../../lib/ci";
import { relativeTime } from "../../lib/format";
import { navigate } from "../../lib/router";
import { cx } from "../../components/ui";
import { Popover } from "../../components/Popover";
import { CommitCiMark } from "../../components/status";
import { IconBack, IconCode, IconExternal } from "../../components/icons";
import { useApp } from "../../store/app";
import { laneColor } from "./Rails";

const short = (sha: string) => sha.slice(0, 7);

/** What a commit is, in one line: for a label. */
export function commitWords(c: GraphCommit, now: number): string {
  const base = `${c.subject || "(no message)"}, ${c.author}, ${relativeTime(c.at, now)}, ${short(c.sha)}`;
  return c.ci ? `${base}, ${ciSummaryText(c.ci)}` : base;
}

/** What a mark holds, in words. */
export function markWords(m: CommitMark, branch: string, now: number): string {
  const n = m.commits.length;
  if (n === 1) return `Commit on ${branch}: ${commitWords(m.commits[0], now)}`;
  const authors = [...new Set(m.commits.map((c) => c.author))];
  const who = authors.length > 2 ? `${authors.slice(0, 2).join(", ")} and ${authors.length - 2} more` : authors.join(" and ");
  return `${n} commits on ${branch}, ${dayLabel(m.commits[0].at, m.commits[n - 1].at, now)}, by ${who}`;
}

function ciBorderColor(state: CommitCiState | null, fallback: string): string {
  if (state === "failed") return "var(--color-err)";
  if (state === "running" || state === "pending") return "var(--color-warn)";
  if (state === "passed") return "var(--color-ok)";
  return fallback;
}

function ciToneClass(state: CommitCiState): string {
  if (state === "failed") return "text-err";
  if (state === "passed") return "text-ok";
  if (state === "running" || state === "pending") return "text-warn";
  return "text-muted";
}

/**
 * The commits of the branches that have a line, newest first. Only lines whose tip moved are asked for again; until an
 * answer comes the last one stays, so nothing jumps back and forth. Live `commit_ci_updated` events overlay immediately.
 */
export function useLaneCommits(projectId: string, shown: BranchLane[]): ReadonlyMap<string, GraphCommit[]> {
  const [known, setKnown] = useState<{ project: string; lanes: Map<string, { tip: string; commits: GraphCommit[] }> }>({ project: projectId, lanes: new Map() });
  const liveCi = useApp((s) => s.commitCi[projectId]);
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

  return useMemo(() => {
    const map = new Map<string, GraphCommit[]>();
    for (const [b, v] of lanes) {
      if (!v.commits.length) continue;
      map.set(b, overlayCommitCi(v.commits, liveCi));
    }
    return map;
  }, [lanes, liveCi]);
}

function CheckRow({ check, autoFocus }: { check: CommitCiCheck; autoFocus?: boolean }) {
  const dur = formatCheckDuration(check.started_at, check.finished_at);
  const right = dur ?? CHECK_STATE_LABEL[check.state];
  const linkUrl = safeHttpUrl(check.url);
  const inner = (
    <>
      <CommitCiMark state={check.state} />
      <span className="min-w-0 flex-1">
        <span className="block truncate text-fg">{check.name}</span>
        {check.title ? <span className="block truncate text-2xs text-muted">{check.title}</span> : null}
      </span>
      <span className={cx("shrink-0 text-2xs tabular-nums", dur ? "text-faint" : ciToneClass(check.state))}>{right}</span>
      {linkUrl ? <IconExternal size={12} className="shrink-0 text-faint" /> : null}
    </>
  );
  if (linkUrl) {
    return (
      <a
        href={linkUrl}
        target="_blank"
        rel="noopener noreferrer"
        autoFocus={autoFocus}
        className="flex min-h-8 w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-sm outline-none hover:bg-fg/[0.06] focus-visible:bg-fg/[0.06]"
      >
        {inner}
      </a>
    );
  }
  return (
    <div className="flex min-h-8 w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-sm">
      {inner}
    </div>
  );
}

function CommitChecksPanel({
  commit,
  ci,
  now,
  onBack,
  backLabel,
  onOpenCode,
}: {
  commit: GraphCommit;
  ci: CommitCi;
  now: number;
  onBack?: () => void;
  backLabel?: string;
  onOpenCode: () => void;
}) {
  return (
    <div className="flex flex-col">
      {onBack ? (
        <button
          type="button"
          onClick={onBack}
          className="mb-1 flex h-7 items-center gap-1.5 rounded-lg px-2 text-left text-xs text-muted outline-none hover:bg-fg/[0.06] hover:text-fg focus-visible:bg-fg/[0.06]"
        >
          <IconBack size={13} />
          <span>{backLabel ?? "Back"}</span>
        </button>
      ) : null}
      <div className="px-2.5 pt-1 pb-2">
        <p className="line-clamp-2 text-sm font-medium text-fg">{commit.subject || "(no message)"}</p>
        <p className="mt-0.5 flex flex-wrap items-baseline gap-x-2 text-2xs text-muted">
          <span className="font-mono text-faint">{short(commit.sha)}</span>
          <span>{commit.author}</span>
          <span>{relativeTime(commit.at, now)}</span>
        </p>
        <p className="mt-1.5 flex items-center gap-1.5 text-xs">
          <CommitCiMark state={ci.state} />
          <span className={cx("font-medium", ciToneClass(ci.state))}>{ciSummaryText(ci)}</span>
        </p>
      </div>
      <div className="border-t border-line-soft" />
      <div className="flex max-h-64 flex-col overflow-y-auto py-1" data-testid="commit-ci-checks">
        {ci.checks.map((check, idx) => (
          <CheckRow key={`${check.name}-${idx}`} check={check} autoFocus={idx === 0 && !!safeHttpUrl(check.url)} />
        ))}
      </div>
      <div className="my-1 border-t border-line-soft" />
      <button
        type="button"
        role="menuitem"
        autoFocus={!ci.checks.some((c, i) => i === 0 && !!safeHttpUrl(c.url))}
        onClick={onOpenCode}
        className="flex h-8 w-full items-center gap-2 rounded-lg px-2.5 text-left text-sm text-fg outline-none hover:bg-fg/[0.06] focus-visible:bg-fg/[0.06]"
      >
        <IconCode size={14} className="shrink-0 text-faint" />
        <span>View commit in Code</span>
      </button>
    </div>
  );
}

export const CommitMarkButton = memo(function CommitMarkButton({
  mark: m,
  index,
  lane,
  projectId,
  now,
  lit,
  dim,
  coarse,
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
  /** Touch: a tap lists what it is first, even for one commit, since there is no pointer to show it. */
  coarse: boolean;
  /** Zoom in on the run of commits it gathers. */
  onZoom: (from: number, to: number) => void;
}) {
  const [open, setOpen] = useState(false);
  const [inspectSha, setInspectSha] = useState<string | null>(null);
  const ref = useRef<HTMLButtonElement>(null);
  const branch = lane.lane.branch;
  const n = m.commits.length;
  const single = n === 1 ? m.commits[0] : null;
  const singleCi = single?.ci ?? null;
  const groupCi = n > 1 ? aggregateCommitsCi(m.commits) : null;
  const hasPopover = n > 1 || coarse || !!singleCi;
  const color = laneColor(lane);
  const words = markWords(m, branch, now);
  const show = (c: GraphCommit) => navigate({ name: "code", projectId, branch, commit: c.sha });
  const close = () => {
    setOpen(false);
    setInspectSha(null);
  };
  const h = lane.band - 2;
  const hit = Math.max(h, 14);
  const inspected = inspectSha ? m.commits.find((c) => c.sha === inspectSha && c.ci) : undefined;
  return (
    <>
      <button
        ref={ref}
        type="button"
        data-commit={index}
        data-no-pan
        data-testid={n === 1 ? "commit" : "commits"}
        data-ci={singleCi?.state ?? groupCi ?? undefined}
        aria-label={words}
        aria-haspopup={hasPopover ? "menu" : undefined}
        aria-expanded={hasPopover ? open : undefined}
        onClick={() => (hasPopover ? setOpen((o) => !o) : show(m.commits[0]))}
        className={cx("group/commit absolute z-10 flex items-center justify-center rounded", dim && "opacity-25")}
        style={{ left: m.x - (hit - Math.min(hit, m.w)) / 2, width: Math.max(m.w, hit), top: m.y - hit / 2, height: hit }}
      >
        {n === 1 ? (
          singleCi ? (
            <span
              className="flex size-3.5 items-center justify-center rounded group-hover/commit:bg-fg/[0.08] group-focus-visible/commit:bg-fg/[0.08]"
              style={{ opacity: lit || lane.state === "spine" || lane.state === "current" ? 1 : 0.85 }}
            >
              <CommitCiMark state={singleCi.state} />
            </span>
          ) : (
            <span
              className={cx("block size-[7px] rounded-[2px] border group-hover/commit:border-fg group-hover/commit:bg-fg group-focus-visible/commit:bg-fg", m.merge && "bg-bg")}
              style={{ borderColor: color, background: m.merge ? undefined : color, opacity: lit || lane.state === "spine" || lane.state === "current" ? 1 : 0.7 }}
            />
          )
        ) : (
          <span
            className="flex items-center justify-center gap-0.5 rounded-sm border bg-overlay font-mono text-[10px] leading-none text-muted tabular-nums shadow-sheet group-hover/commit:border-fg group-hover/commit:text-fg"
            style={{ width: m.w, height: h, borderColor: ciBorderColor(groupCi, color) }}
          >
            {m.w >= String(n).length * 7 + 4 ? n : null}
          </span>
        )}
      </button>
      {open ? (
        <Popover anchor={ref} onClose={close} className="w-[min(26rem,calc(100vw-16px))]">
          {single && singleCi ? (
            <div role="menu" aria-label={`Checks for commit ${short(single.sha)} on ${branch}`}>
              <CommitChecksPanel
                commit={single}
                ci={singleCi}
                now={now}
                onOpenCode={() => {
                  close();
                  show(single);
                }}
              />
            </div>
          ) : inspected && inspected.ci ? (
            <div role="menu" aria-label={`Checks for commit ${short(inspected.sha)} on ${branch}`}>
              <CommitChecksPanel
                commit={inspected}
                ci={inspected.ci}
                now={now}
                onBack={() => setInspectSha(null)}
                backLabel={`${n} commits on ${branch}`}
                onOpenCode={() => {
                  close();
                  show(inspected);
                }}
              />
            </div>
          ) : (
            <div role="menu" aria-label={n === 1 ? `Commit on ${branch}` : `${n} commits on ${branch}`} className="flex flex-col">
              <p className="px-2 pt-1 pb-1.5 text-xs text-muted">{words}</p>
              {[...m.commits].reverse().map((c, i) => (
                <div key={c.sha} className="flex items-center gap-1 rounded-lg hover:bg-fg/[0.06]">
                  <button
                    type="button"
                    role="menuitem"
                    autoFocus={i === 0}
                    onClick={() => {
                      close();
                      show(c);
                    }}
                    className="flex min-h-8 min-w-0 flex-1 items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-sm outline-none focus-visible:bg-fg/[0.06]"
                  >
                    <span className="shrink-0 font-mono text-2xs text-faint">{short(c.sha)}</span>
                    <span className="min-w-0 flex-1 truncate text-fg">{c.subject || "(no message)"}</span>
                    <span className="shrink-0 text-2xs text-muted">
                      {c.author}, {relativeTime(c.at, now)}
                    </span>
                  </button>
                  {c.ci ? (
                    <button
                      type="button"
                      aria-label={`Checks for ${short(c.sha)}: ${ciSummaryText(c.ci)}`}
                      onClick={() => setInspectSha(c.sha)}
                      className="mr-1 inline-flex size-7 shrink-0 items-center justify-center rounded-md outline-none hover:bg-fg/[0.08] focus-visible:bg-fg/[0.08]"
                    >
                      <CommitCiMark state={c.ci.state} />
                    </button>
                  ) : null}
                </div>
              ))}
              {m.commits[n - 1].at > m.commits[0].at ? (
                <>
                  <div className="my-1 border-t border-line-soft" />
                  <button
                    type="button"
                    role="menuitem"
                    onClick={() => {
                      close();
                      onZoom(m.x, m.x + m.w);
                    }}
                    className="flex h-8 w-full items-center rounded-lg px-2.5 text-left text-sm text-fg outline-none hover:bg-fg/[0.06] focus-visible:bg-fg/[0.06]"
                  >
                    Zoom in on them
                  </button>
                </>
              ) : null}
            </div>
          )}
        </Popover>
      ) : null}
    </>
  );
});
