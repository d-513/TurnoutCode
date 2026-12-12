// Block workspace: header + actions, session stream / terminal / preview / remote desktop tabs.
// OWNER: W5.
import { lazy, Suspense, useEffect, useMemo, useState, type ReactNode } from "react";
import type { Block, BlockAction, BlockDetail, HarnessKind } from "../../bindings";
import { errorMessage } from "../../api/client";
import { blockAction, loadBlock, loadEvents, loadNodes, loadProjects, updateBlockHarness, useApp } from "../../store/app";
import { HARNESSES, harnessLabel, KIND_LABEL, shortId } from "../../lib/format";
import { buildTimeline, pendingApprovals } from "../../lib/timeline";
import { href, type BlockTab } from "../../lib/router";
import { Badge, Button, cx, ErrorLine, Modal, Select, Spinner } from "../../components/ui";
import { LeaseBadge, PrBadge, StatusBadge } from "../../components/status";
import {
  IconBack,
  IconCamera,
  IconChat,
  IconCheck,
  IconGlobe,
  IconGraph,
  IconMonitor,
  IconPlay,
  IconRebase,
  IconStop,
  IconSwap,
  IconTerminal,
  IconX,
} from "../../components/icons";
import { EventStream } from "./EventStream";
import { Composer } from "./Composer";
import { PreviewPane, VncPane } from "./PreviewPane";

// xterm.js is heavy; load it only when the Terminal tab opens.
const TerminalPane = lazy(() => import("./TerminalPane").then((m) => ({ default: m.TerminalPane })));

const EMPTY: never[] = [];

const TABS: { tab: BlockTab; label: string; icon: ReactNode }[] = [
  { tab: "session", label: "Session", icon: <IconChat size={14} /> },
  { tab: "terminal", label: "Terminal", icon: <IconTerminal size={14} /> },
  { tab: "preview", label: "Preview", icon: <IconGlobe size={14} /> },
  { tab: "desktop", label: "Desktop", icon: <IconMonitor size={14} /> },
];

export function BlockView({ blockId, tab }: { blockId: string; tab: BlockTab }) {
  const detail = useApp((s) => s.details[blockId]);
  const events = useApp((s) => s.events[blockId] ?? EMPTY);
  const projects = useApp((s) => s.projects);
  const nodes = useApp((s) => s.nodes);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    setError(null);
    loadBlock(blockId).catch((e) => setError(errorMessage(e)));
    loadEvents(blockId).catch((e) => setError(errorMessage(e)));
    if (!projects) loadProjects().catch(() => {});
    if (!nodes) loadNodes().catch(() => {});
  }, [blockId]);

  const timeline = useMemo(() => buildTimeline(events), [events]);

  if (!detail) {
    return (
      <div className="p-6">
        {error ? <ErrorLine error={error} /> : <div className="flex items-center gap-2 text-muted"><Spinner /> Loading block…</div>}
      </div>
    );
  }

  const b = detail.block;
  const project = projects?.find((p) => p.id === b.project_id);
  const node = nodes?.find((n) => n.id === (detail.workspace?.node_id ?? b.target_node_id));
  const pending = pendingApprovals(timeline);
  const active = b.status === "running" || b.status === "needs_approval" || b.status === "queued_for_lease";
  const composerDisabled = b.status === "merged";

  return (
    <div className="flex h-full min-h-0 flex-col">
      <header className="border-b border-line px-3 pt-2.5 md:px-6 md:pt-3">
        <a href={href({ name: "project", projectId: b.project_id })} className="mb-1 inline-flex items-center gap-1 text-xs text-muted hover:text-fg">
          <IconBack size={12} /> {project?.name ?? "Project"} <span className="font-mono">/ {b.branch}</span>
        </a>
        <div className="flex flex-wrap items-start justify-between gap-2">
          <div className="min-w-0">
            <h1 className="truncate text-base font-semibold tracking-tight">{b.title}</h1>
            <div className="mt-1 flex flex-wrap items-center gap-1.5">
              <Badge>{KIND_LABEL[b.kind]}</Badge>
              <StatusBadge status={b.status} />
              {b.plan_mode ? <Badge tone="info">plan mode</Badge> : null}
              <Badge title="Permission mode">{b.permission_mode}</Badge>
              {node ? (
                <Badge tone={node.status === "online" ? "ok" : "muted"} title={`Node ${node.id}`}>
                  {node.name}
                </Badge>
              ) : b.target_node_id ? (
                <Badge>{shortId(b.target_node_id)}</Badge>
              ) : null}
              {detail.workspace ? (
                <Badge title={detail.workspace.path}>
                  slot {detail.workspace.slot_id} · :{10000 + detail.workspace.slot_id * 100}
                </Badge>
              ) : null}
              {detail.lease ? <LeaseBadge lease={detail.lease} nodeName={nodes?.find((n) => n.id === detail.lease?.holder_node_id)?.name} /> : null}
              {detail.pr ? <PrBadge pr={detail.pr} /> : null}
              {b.files_changed > 0 ? (
                <span className="font-mono text-[11px] text-muted">
                  {b.files_changed}f <span className="text-ok">+{b.lines_added}</span> <span className="text-err">−{b.lines_deleted}</span>
                </span>
              ) : null}
            </div>
          </div>
          <BlockToolbar detail={detail} hasSession={events.length > 0} />
        </div>
        <nav className="-mb-px mt-2 flex gap-1 overflow-x-auto" aria-label="Block tabs">
          {TABS.map((t) => (
            <a
              key={t.tab}
              href={href({ name: "block", blockId, tab: t.tab })}
              aria-current={tab === t.tab ? "page" : undefined}
              className={cx(
                "flex shrink-0 items-center gap-1.5 border-b-2 px-2.5 py-2 text-xs",
                tab === t.tab ? "border-accent text-fg" : "border-transparent text-muted hover:text-fg",
              )}
            >
              {t.icon}
              {t.label}
              {t.tab === "session" && pending.length ? <span className="size-1.5 rounded-full bg-warn" /> : null}
            </a>
          ))}
        </nav>
      </header>

      <ErrorLine error={error} />

      <div className="flex min-h-0 flex-1 flex-col">
        {tab === "session" ? (
          <>
            <EventStream blockId={blockId} items={timeline} running={b.status === "running"} />
            <GatePanel block={b} hasPendingRequest={pending.length > 0} />
            <Composer
              blockId={blockId}
              disabled={composerDisabled}
              placeholder={b.status === "completed" || b.status === "failed" ? "Follow up to continue this block…" : undefined}
            />
          </>
        ) : tab === "terminal" ? (
          active || detail.workspace ? (
            <Suspense fallback={<Idle><Spinner /></Idle>}>
              <TerminalPane blockId={blockId} />
            </Suspense>
          ) : (
            <Idle>The terminal attaches to the block's workspace once it has been scheduled on a node.</Idle>
          )
        ) : tab === "preview" ? (
          <PreviewPane block={b} project={project} />
        ) : node?.capabilities.runner && !node.capabilities.runner.gui ? (
          <Idle>{node.name} has no headless GUI stack (Xvfb/Weston + WayVNC).</Idle>
        ) : (
          <VncPane blockId={blockId} />
        )}
      </div>
    </div>
  );
}

function Idle({ children }: { children: ReactNode }) {
  return <div className="flex flex-1 items-center justify-center p-6 text-center text-xs text-muted">{children}</div>;
}

/** Block-level gates: dependency/merge approval (no ACP request) and Plan Mode next steps. */
function GatePanel({ block, hasPendingRequest }: { block: Block; hasPendingRequest: boolean }) {
  const [busy, setBusy] = useState<string | null>(null);
  const run = async (key: string, a: BlockAction) => {
    setBusy(key);
    await blockAction(block.id, a).catch(() => {});
    setBusy(null);
  };
  const planReady = (block.kind === "plan" || block.plan_mode) && (block.status === "completed" || block.status === "needs_approval");
  const gate = block.status === "needs_approval" && !hasPendingRequest && !planReady;
  if (!planReady && !gate) return null;

  return (
    <div className="border-t border-warn/40 bg-warn/5 px-3 py-2.5 md:px-6">
      <div className="mx-auto flex max-w-3xl flex-wrap items-center gap-2">
        {planReady ? (
          <>
            <p className="mr-auto text-xs">
              <span className="font-medium text-warn">Plan ready.</span> <span className="text-muted">Execute it here, or explode the checklist into linked blocks.</span>
            </p>
            <Button size="sm" variant="primary" busy={busy === "run_here"} onClick={() => run("run_here", { action: "run_here" })}>
              <IconPlay size={13} /> Run here
            </Button>
            <Button size="sm" busy={busy === "explode"} onClick={() => run("explode", { action: "explode_to_graph" })}>
              <IconGraph size={13} /> Explode to graph
            </Button>
            {block.status === "needs_approval" ? (
              <Button size="sm" variant="danger" busy={busy === "reject"} onClick={() => run("reject", { action: "reject", request_id: null })}>
                <IconX size={13} /> Reject
              </Button>
            ) : null}
          </>
        ) : (
          <>
            <p className="mr-auto text-xs">
              <span className="font-medium text-warn">Waiting for approval.</span>{" "}
              <span className="text-muted">{block.kind === "merge" ? "Merge checks finished — review the result." : "This block is gated on your approval."}</span>
            </p>
            <Button size="sm" variant="primary" busy={busy === "approve"} onClick={() => run("approve", { action: "approve", request_id: null, choice: null })}>
              <IconCheck size={13} /> Approve
            </Button>
            <Button size="sm" variant="danger" busy={busy === "reject"} onClick={() => run("reject", { action: "reject", request_id: null })}>
              <IconX size={13} /> Reject
            </Button>
          </>
        )}
      </div>
    </div>
  );
}

function BlockToolbar({ detail, hasSession }: { detail: BlockDetail; hasSession: boolean }) {
  const b = detail.block;
  const [busy, setBusy] = useState<string | null>(null);
  const [handoffTo, setHandoffTo] = useState<HarnessKind | null>(null);
  const run = async (key: string, a: BlockAction) => {
    setBusy(key);
    await blockAction(b.id, a).catch(() => {});
    setBusy(null);
  };

  const canRun = b.status === "planned" || b.status === "failed" || b.status === "blocked";
  const canCancel = b.status === "running" || b.status === "queued_for_lease" || b.status === "needs_approval";
  const live = b.status === "running" || b.status === "needs_approval";

  const onHarness = async (h: HarnessKind) => {
    if (h === b.harness) return;
    if (hasSession) setHandoffTo(h);
    else {
      setBusy("harness");
      await updateBlockHarness(b.id, h).catch(() => {});
      setBusy(null);
    }
  };

  return (
    <div className="flex flex-wrap items-center gap-1.5">
      <label className="flex items-center gap-1 text-[11px] text-muted">
        <IconSwap size={13} />
        <span className="sr-only">Agent</span>
        <Select
          aria-label="Agent"
          className="h-7 w-auto text-xs"
          value={b.harness}
          disabled={busy === "harness" || b.status === "merged"}
          onChange={(e) => void onHarness(e.target.value as HarnessKind)}
        >
          {HARNESSES.map((h) => (
            <option key={h.kind} value={h.kind}>
              {h.label}
            </option>
          ))}
        </Select>
      </label>
      {canRun ? (
        <Button size="sm" variant="primary" busy={busy === "run"} onClick={() => run("run", { action: "run" })}>
          <IconPlay size={13} /> Run
        </Button>
      ) : null}
      {live ? (
        <Button size="sm" busy={busy === "snapshot"} onClick={() => run("snapshot", { action: "snapshot" })} title="Force Git + CAS snapshot">
          <IconCamera size={13} /> Snapshot
        </Button>
      ) : null}
      <Button size="sm" variant="ghost" busy={busy === "rebase"} onClick={() => run("rebase", { action: "rebase" })} title="Agent-Managed Rebase onto origin">
        <IconRebase size={13} /> Rebase
      </Button>
      {canCancel ? (
        <Button size="sm" variant="danger" busy={busy === "cancel"} onClick={() => run("cancel", { action: "cancel" })}>
          <IconStop size={13} /> Cancel
        </Button>
      ) : null}

      {handoffTo ? (
        <Modal
          title="Hand off session?"
          onClose={() => setHandoffTo(null)}
          footer={
            <>
              <Button variant="ghost" onClick={() => setHandoffTo(null)}>
                Cancel
              </Button>
              <Button
                variant="primary"
                busy={busy === "handoff"}
                onClick={async () => {
                  await run("handoff", { action: "handoff", to: handoffTo });
                  setHandoffTo(null);
                }}
              >
                <IconSwap size={14} /> Hand off to {harnessLabel(handoffTo)}
              </Button>
            </>
          }
        >
          <p className="text-[13px] text-muted">
            The Hub synthesizes a Handoff Context Block — goal, decisions, <code className="font-mono">git diff --stat</code> and recent turns — from{" "}
            <span className="text-fg">{harnessLabel(b.harness)}</span>'s session and starts a fresh{" "}
            <span className="text-fg">{harnessLabel(handoffTo)}</span> ACP session with it. The workspace and dirty files stay put.
          </p>
        </Modal>
      ) : null}
    </div>
  );
}
