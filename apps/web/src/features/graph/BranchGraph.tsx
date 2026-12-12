// Branch & block DAG canvas: lanes per branch, blocks sized by visual weight, dependency edges.
// OWNER: W5.
import { useMemo, useState } from "react";
import type { Block, BranchGraph as Graph, BranchLane, Node, Project } from "../../bindings";
import { layoutGraph, LANE_H, type NodeLayout } from "../../lib/graphLayout";
import { harnessLabel, isQuarantineBranch, KIND_LABEL, STATUS_LABEL, STATUS_TONE } from "../../lib/format";
import { href } from "../../lib/router";
import { blockAction, createBlock, forceUnlock } from "../../store/app";
import { Button, cx, Dot, Modal, toneBg, toneText } from "../../components/ui";
import { BehindBadge, LeaseBadge, PrBadge, QuarantineBadge, StatusBadge } from "../../components/status";
import { IconRebase, IconUnlock } from "../../components/icons";
import { PrActions } from "../projects/PrActions";

const KIND_GLYPH: Record<Block["kind"], string> = { chat: "C", task: "T", plan: "P", merge: "M" };

export function BranchGraph({
  project,
  graph,
  nodes,
  collapseDots,
}: {
  project: Project;
  graph: Graph;
  nodes: Node[];
  collapseDots: boolean;
}) {
  const layout = useMemo(() => layoutGraph(graph, { collapseDots }), [graph, collapseDots]);
  const nodeName = (id?: string | null) => nodes.find((n) => n.id === id)?.name;

  return (
    <div className="flex min-h-0 overflow-auto" data-testid="branch-graph">
      {/* Lane headers (sticky left) */}
      <div className="sticky left-0 z-10 w-44 shrink-0 border-r border-line bg-surface sm:w-72">
        {layout.lanes.map((l) => (
          <LaneHeader key={l.lane.branch} project={project} lane={l.lane} depth={l.depth} hiddenDots={l.hiddenDots} nodeName={nodeName} />
        ))}
      </div>
      {/* Canvas */}
      <div className="relative shrink-0" style={{ width: layout.width, height: layout.height }}>
        {layout.lanes.map((l) => (
          <div
            key={l.lane.branch}
            className={cx("absolute inset-x-0 border-b border-line/60", l.index % 2 ? "bg-surface/30" : "")}
            style={{ top: l.index * LANE_H, height: LANE_H }}
          />
        ))}
        <svg className="pointer-events-none absolute inset-0" width={layout.width} height={layout.height} aria-hidden>
          <defs>
            <marker id="arrow" viewBox="0 0 8 8" refX="7" refY="4" markerWidth="6" markerHeight="6" orient="auto">
              <path d="M0,0 L8,4 L0,8 z" fill="var(--color-line-strong)" />
            </marker>
            <marker id="arrow-gate" viewBox="0 0 8 8" refX="7" refY="4" markerWidth="6" markerHeight="6" orient="auto">
              <path d="M0,0 L8,4 L0,8 z" fill="var(--color-warn)" />
            </marker>
          </defs>
          {layout.lanes.map((l) => (
            <line
              key={l.lane.branch}
              x1={l.startX}
              x2={l.endX}
              y1={l.y}
              y2={l.y}
              stroke={isQuarantineBranch(l.lane.branch) ? "var(--color-err)" : "var(--color-line-strong)"}
              strokeDasharray={isQuarantineBranch(l.lane.branch) ? "4 4" : undefined}
              strokeWidth={1.5}
            />
          ))}
          {layout.forks.map((f) => (
            <path key={`${f.from}-${f.to}`} d={f.path} fill="none" stroke="var(--color-line-strong)" strokeWidth={1.5} />
          ))}
          {layout.edges.map((e) => (
            <path
              key={`${e.dep.parent_block_id}-${e.dep.child_block_id}`}
              data-testid="dep-edge"
              d={e.path}
              fill="none"
              stroke={e.dep.require_approval ? "var(--color-warn)" : "var(--color-muted)"}
              strokeDasharray={e.dep.require_approval ? "5 4" : undefined}
              strokeWidth={1.5}
              markerEnd={e.dep.require_approval ? "url(#arrow-gate)" : "url(#arrow)"}
            />
          ))}
        </svg>
        {layout.nodes.map((n) => (
          <BlockNode key={n.block.id} n={n} />
        ))}
      </div>
    </div>
  );
}

function BlockNode({ n }: { n: NodeLayout }) {
  const b = n.block;
  const tone = STATUS_TONE[b.status];
  const style = { left: n.x, top: n.y, width: n.w, height: n.h };
  const label = `${KIND_LABEL[b.kind]}: ${b.title} — ${STATUS_LABEL[b.status]}`;
  const link = href({ name: "block", blockId: b.id, tab: "session" });

  if (n.weight === "micro_dot") {
    return (
      <a
        href={link}
        aria-label={label}
        title={label}
        data-weight="micro_dot"
        style={style}
        className={cx(
          "absolute rounded-full border-2 border-bg ring-1 ring-line-strong transition-transform hover:scale-125",
          toneBg(tone),
          b.status === "running" && "animate-pulse",
        )}
      />
    );
  }

  if (n.weight === "pill") {
    return (
      <a
        href={link}
        title={label}
        data-weight="pill"
        style={style}
        className="absolute flex items-center gap-1.5 rounded-full border border-line-strong bg-raised pr-3 pl-1 text-xs hover:border-accent/60"
      >
        <span className={cx("grid size-5 shrink-0 place-items-center rounded-full font-mono text-[10px] font-semibold text-bg", toneBg(tone))}>
          {KIND_GLYPH[b.kind]}
        </span>
        <span className="truncate">{b.title}</span>
        {b.files_changed > 0 ? <span className="ml-auto shrink-0 font-mono text-[10px] text-muted">{b.files_changed}f</span> : null}
      </a>
    );
  }

  return (
    <a
      href={link}
      title={label}
      data-weight="card"
      style={style}
      className={cx(
        "absolute flex flex-col justify-between rounded-lg border bg-raised px-2.5 py-1.5 hover:border-accent/60",
        b.status === "needs_approval" ? "border-warn/60" : "border-line-strong",
      )}
    >
      <div className="flex items-center gap-1.5">
        <span className={cx("font-mono text-[10px] font-semibold uppercase", toneText(tone))}>{b.kind}</span>
        <span className="truncate text-xs font-medium">{b.title}</span>
      </div>
      <div className="flex items-center gap-2 text-[10px] text-muted">
        <span className="flex items-center gap-1">
          <Dot tone={tone} pulse={b.status === "running"} className="size-1.5" />
          {STATUS_LABEL[b.status]}
        </span>
        <span className="truncate">{harnessLabel(b.harness)}</span>
        {b.files_changed > 0 ? (
          <span className="ml-auto shrink-0 font-mono">
            <span className="text-ok">+{b.lines_added}</span> <span className="text-err">−{b.lines_deleted}</span>
          </span>
        ) : null}
      </div>
    </a>
  );
}

function LaneHeader({
  project,
  lane,
  depth,
  hiddenDots,
  nodeName,
}: {
  project: Project;
  lane: BranchLane;
  depth: number;
  hiddenDots: number;
  nodeName: (id?: string | null) => string | undefined;
}) {
  const [confirmUnlock, setConfirmUnlock] = useState(false);
  const [busy, setBusy] = useState<string | null>(null);
  const quarantine = isQuarantineBranch(lane.branch);
  const latest = [...lane.blocks].sort((a, b) => b.updated_at - a.updated_at)[0];

  const rebase = async () => {
    if (!latest) return;
    setBusy("rebase");
    await blockAction(latest.id, { action: "rebase" }).catch(() => {});
    setBusy(null);
  };
  const mergeBack = async () => {
    setBusy("merge");
    const target = lane.parent_branch ?? lane.branch.replace(/-offline-[^/]+$/, "");
    await createBlock(project.id, {
      title: `Merge quarantined ${lane.branch} into ${target}`,
      kind: "merge",
      branch: target,
      parent_branch: null,
      harness: latest?.harness ?? "claude_code",
      permission_mode: null,
      target_node_id: null,
      plan_mode: false,
      prompt: `Merge the quarantined offline work from \`${lane.branch}\` into \`${target}\`.`,
      depends_on: [],
    }).catch(() => {});
    setBusy(null);
  };

  return (
    <div
      className="flex flex-col justify-center gap-1 border-b border-line/60 px-2 sm:px-3"
      style={{ height: LANE_H, paddingLeft: 8 + Math.min(depth, 4) * 10 }}
      data-testid="lane"
    >
      <div className="flex min-w-0 items-center gap-1.5">
        {depth > 0 ? <span className="text-faint">└</span> : null}
        <span
          className={cx("truncate font-mono text-xs", quarantine ? "text-err" : "text-fg")}
          title={lane.branch}
        >
          {lane.branch}
        </span>
        {hiddenDots ? (
          <span className="shrink-0 text-[10px] text-faint" title={`${hiddenDots} chat blocks collapsed`}>
            +{hiddenDots}
          </span>
        ) : null}
      </div>
      <div className="flex min-w-0 flex-wrap items-center gap-1 overflow-hidden" style={{ maxHeight: 44 }}>
        {quarantine ? <QuarantineBadge /> : null}
        {lane.lease ? <LeaseBadge lease={lane.lease} nodeName={nodeName(lane.lease.holder_node_id)} /> : null}
        {lane.pr ? <PrBadge pr={lane.pr} /> : null}
        <BehindBadge lane={lane} />
        <span className="hidden sm:contents">
          {lane.lease?.holder_node_id ? (
            <button
              type="button"
              onClick={() => setConfirmUnlock(true)}
              className="inline-flex h-5 items-center gap-1 rounded px-1 text-[11px] text-muted hover:bg-hover hover:text-warn"
              title="Force unlock lease"
            >
              <IconUnlock size={11} /> Unlock
            </button>
          ) : null}
          {lane.behind_origin > 0 && latest ? (
            <button
              type="button"
              onClick={rebase}
              disabled={busy === "rebase"}
              className="inline-flex h-5 items-center gap-1 rounded px-1 text-[11px] text-muted hover:bg-hover hover:text-fg"
              title="Agent-Managed Rebase onto origin"
            >
              <IconRebase size={11} /> Rebase
            </button>
          ) : null}
          {quarantine ? (
            <button
              type="button"
              onClick={mergeBack}
              disabled={busy === "merge"}
              className="inline-flex h-5 items-center gap-1 rounded px-1 text-[11px] text-merge hover:bg-hover"
            >
              Merge back
            </button>
          ) : null}
          <PrActions projectId={project.id} lane={lane} compact />
        </span>
      </div>
      {confirmUnlock && lane.lease ? (
        <Modal
          title={`Force unlock ${lane.branch}?`}
          onClose={() => setConfirmUnlock(false)}
          footer={
            <>
              <Button variant="ghost" onClick={() => setConfirmUnlock(false)}>
                Cancel
              </Button>
              <Button
                variant="danger"
                busy={busy === "unlock"}
                onClick={async () => {
                  setBusy("unlock");
                  await forceUnlock(project.id, lane.branch).catch(() => {});
                  setBusy(null);
                  setConfirmUnlock(false);
                }}
              >
                Force unlock
              </Button>
            </>
          }
        >
          <p className="text-[13px] text-muted">
            The lease is held by <span className="text-fg">{nodeName(lane.lease.holder_node_id) ?? lane.lease.holder_node_id}</span>{" "}
            at epoch {lane.lease.lease_epoch}. Unlocking bumps the epoch to {lane.lease.lease_epoch + 1} and hands the branch to the
            next queued node from snapshot seq {lane.lease.latest_seq}.
          </p>
          <p className="mt-2 text-[13px] text-muted">
            If the holder comes back with newer offline work it is never discarded — it gets quarantined into{" "}
            <code className="font-mono text-fg">{lane.branch}-offline-&lt;node&gt;</code>.
          </p>
        </Modal>
      ) : null}
    </div>
  );
}

/** Compact list rendering of the same data (default on narrow screens). */
export function BranchList({ graph, project }: { graph: Graph; project: Project }) {
  const lanes = useMemo(() => layoutGraph(graph).lanes, [graph]);
  return (
    <div className="divide-y divide-line">
      {lanes.map(({ lane, depth }) => (
        <section key={lane.branch} className="px-4 py-3">
          <header className="mb-2 flex flex-wrap items-center gap-1.5" style={{ paddingLeft: depth * 10 }}>
            <span className={cx("font-mono text-xs", isQuarantineBranch(lane.branch) ? "text-err" : "")}>{lane.branch}</span>
            {isQuarantineBranch(lane.branch) ? <QuarantineBadge /> : null}
            {lane.lease ? <LeaseBadge lease={lane.lease} /> : null}
            {lane.pr ? <PrBadge pr={lane.pr} /> : null}
            <BehindBadge lane={lane} />
            <PrActions projectId={project.id} lane={lane} compact />
          </header>
          <ul className="flex flex-col gap-1">
            {[...lane.blocks]
              .sort((a, b) => b.updated_at - a.updated_at)
              .map((b) => (
                <li key={b.id}>
                  <a
                    href={href({ name: "block", blockId: b.id, tab: "session" })}
                    className="flex items-center gap-2 rounded-md border border-line bg-raised px-2.5 py-2 hover:border-accent/50"
                  >
                    <span className="w-9 shrink-0 font-mono text-[10px] uppercase text-muted">{b.kind}</span>
                    <span className="min-w-0 flex-1 truncate text-xs">{b.title}</span>
                    {b.files_changed > 0 ? (
                      <span className="hidden font-mono text-[10px] sm:inline">
                        <span className="text-ok">+{b.lines_added}</span> <span className="text-err">−{b.lines_deleted}</span>
                      </span>
                    ) : null}
                    <StatusBadge status={b.status} />
                  </a>
                </li>
              ))}
          </ul>
        </section>
      ))}
    </div>
  );
}
