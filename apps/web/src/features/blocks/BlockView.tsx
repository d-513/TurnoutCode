// Session workspace: context bar (branch, status, node, actions), Chat / Terminal / Preview
// switcher, in-flow approval + plan gates, and the docked composer.
// OWNER: W5 (Team B — session workspace). UI copy says chat / session — never "block".
import { lazy, Suspense, useEffect, useMemo, useState, type ReactNode } from "react";
import type { Block, BlockAction, BlockDetail, HarnessKind, Node, Project } from "../../bindings";
import { errorMessage } from "../../api/client";
import { blockAction, forceUnlock, loadBlock, loadEvents, loadNodes, loadProjects, notify, updateBlockHarness, useApp } from "../../store/app";
import { useSettled } from "../../store/settled";
import { HARNESSES, harnessLabel, KIND_LABEL, NODE_TONE, shortId } from "../../lib/format";
import { buildTimeline, pendingApprovals } from "../../lib/timeline";
import { href, type BlockTab } from "../../lib/router";
import { AgentLogo } from "../../components/AgentLogo";
import { Button, Dot, EmptyState, ErrorLine, Menu, Modal, Segmented, Skeleton, Spinner, type MenuItem } from "../../components/ui";
import { PageHeader } from "../../components/Layout";
import { PrBadge, StatusBadge, Uncommitted } from "../../components/status";
import {
  IconAlert,
  IconBranch,
  IconCamera,
  IconChat,
  IconCheck,
  IconCode,
  IconGlobe,
  IconGraph,
  IconMerge,
  IconPlay,
  IconRebase,
  IconRefresh,
  IconServer,
  IconStop,
  IconTerminal,
  IconUnlock,
  IconX,
} from "../../components/icons";
import { EventStream } from "./EventStream";
import { Composer, HandoffModal } from "./Composer";
import { PreviewPane } from "./PreviewPane";
import { MergeDialog } from "../graph/MergeDialog";
import { branchNames } from "../graph/NewChatView";

// xterm.js is heavy; load it only when the Terminal tab opens.
const TerminalPane = lazy(() => import("./TerminalPane").then((m) => ({ default: m.TerminalPane })));

const EMPTY: never[] = [];

type View = "chat" | "terminal" | "preview";
const VIEW_OF: Record<BlockTab, View> = { session: "chat", terminal: "terminal", preview: "preview", desktop: "preview" };
const TAB_OF: Record<View, BlockTab> = { chat: "session", terminal: "terminal", preview: "preview" };

export function BlockView({ blockId, tab }: { blockId: string; tab: BlockTab }) {
  const detail = useApp((s) => s.details[blockId]);
  const events = useApp((s) => s.events[blockId] ?? EMPTY);
  const dirty = useApp((s) => (detail ? s.graphs[detail.block.project_id]?.lanes.find((l) => l.branch === detail.block.branch)?.dirty : undefined));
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

  if (!detail) return <Loading error={error} />;

  const b = detail.block;
  const project = projects?.find((p) => p.id === b.project_id);
  const node = nodes?.find((n) => n.id === (detail.workspace?.node_id ?? b.target_node_id));
  const pending = pendingApprovals(timeline);
  const active = b.status === "running" || b.status === "needs_approval" || b.status === "queued_for_lease";
  const view = VIEW_OF[tab];
  const guiUnavailable =
    node?.capabilities.runner && !node.capabilities.runner.gui ? `${node.name} has no headless GUI stack (Xvfb/Weston + WayVNC).` : null;

  return (
    <div className="flex h-full min-h-0 flex-col bg-bg">
      <PageHeader title={b.title} actions={<SessionActions detail={detail} project={project} hasSession={events.length > 0} />} />
      <header className="flex min-h-11 shrink-0 flex-wrap items-center gap-x-3 gap-y-1.5 border-b border-line px-3 py-1.5 md:px-4">
        <Segmented<View>
          label="Session views"
          value={view}
          onChange={(v) => {
            location.hash = href({ name: "block", blockId, tab: TAB_OF[v] });
          }}
          options={[
            {
              value: "chat",
              label: "Chat",
              icon: (
                <span className="relative inline-flex">
                  <IconChat size={13} />
                  {pending.length && view !== "chat" ? <Dot tone="warn" className="absolute -top-0.5 -right-1 size-1.5" /> : null}
                </span>
              ),
            },
            { value: "terminal", label: "Terminal", icon: <IconTerminal size={13} /> },
            { value: "preview", label: "Preview", icon: <IconGlobe size={13} /> },
          ]}
        />
        <div className="scrollbar-none ml-auto flex min-w-0 items-center gap-3 overflow-x-auto">
          {b.files_changed > 0 ? (
            <span className="shrink-0 font-mono text-2xs text-faint tabular-nums" title={`${b.files_changed} files changed`}>
              {b.files_changed} file{b.files_changed === 1 ? "" : "s"} <span className="text-ok/80">+{b.lines_added}</span>{" "}
              <span className="text-err/80">−{b.lines_deleted}</span>
            </span>
          ) : null}
          {detail.pr ? <PrBadge pr={detail.pr} /> : null}
          <span className="inline-flex shrink-0 items-center gap-1.5 text-2xs text-muted" title="Agent">
            <AgentLogo agent={b.harness} size={13} />
            <span className="max-sm:sr-only">{harnessLabel(b.harness)}</span>
          </span>
          <a
            href={href({ name: "project", projectId: b.project_id, branch: b.branch })}
            className="inline-flex min-w-0 shrink-0 items-center gap-1.5 font-mono text-2xs text-muted transition-colors hover:text-fg"
            title="Show on the timeline"
          >
            <IconBranch size={12} className="shrink-0 text-faint" />
            <span className="max-w-56 truncate">{b.branch}</span>
          </a>
          <Uncommitted dirty={dirty} projectId={b.project_id} branch={b.branch} />
          <a
            href={href({ name: "code", projectId: b.project_id, branch: b.branch })}
            className="inline-flex shrink-0 items-center gap-1.5 text-2xs text-muted transition-colors hover:text-fg"
            title={`Browse the code on ${b.branch}`}
          >
            <IconCode size={12} className="shrink-0 text-faint" />
            Code
          </a>
          <NodePill node={node} fallbackId={b.target_node_id ?? null} />
          {b.kind !== "chat" ? <span className="shrink-0 text-2xs text-faint">{KIND_LABEL[b.kind]}</span> : null}
          <StatusBadge status={b.status} />
        </div>
      </header>

      {b.status === "needs_approval" && view !== "chat" ? <ApprovalBanner blockId={blockId} /> : null}
      {error ? <ErrorLine error={error} className="mx-4 mt-3 mb-0" /> : null}

      <div className="flex min-h-0 flex-1 flex-col">
        {view === "chat" ? (
          <>
            <EventStream
              blockId={blockId}
              items={timeline}
              running={b.status === "running"}
              tail={<GateCard block={b} hasPendingRequest={pending.length > 0} />}
            />
            <Composer
              block={b}
              hasSession={events.length > 0}
              disabled={b.status === "merged"}
              placeholder={
                b.status === "merged"
                  ? "This branch has been merged — the conversation is read-only."
                  : b.status === "completed" || b.status === "failed"
                    ? "Send a follow-up to keep this chat going…"
                    : undefined
              }
            />
          </>
        ) : view === "terminal" ? (
          active || detail.workspace ? (
            <Suspense fallback={<Centered><Spinner /></Centered>}>
              <TerminalPane blockId={blockId} />
            </Suspense>
          ) : (
            <Centered>
              <EmptyState icon={<IconTerminal size={18} />} title="No shell yet" className="max-w-md border-none">
                The terminal attaches to this session's workspace as soon as it's running on a node.
              </EmptyState>
            </Centered>
          )
        ) : (
          <PreviewPane
            block={b}
            project={project}
            mode={tab === "desktop" ? "desktop" : "web"}
            live={active || !!detail.workspace}
            guiUnavailable={guiUnavailable}
          />
        )}
      </div>
    </div>
  );
}

function Loading({ error }: { error: string | null }) {
  return (
    <div className="flex h-full flex-col">
      <div className="flex h-12 items-center gap-3 border-b border-line px-4">
        <Skeleton className="size-7" />
        <Skeleton className="h-5 w-24" />
        <Skeleton className="h-4 w-56" />
      </div>
      <div className="mx-auto w-full max-w-3xl px-6 py-8">
        {error ? (
          <ErrorLine error={error} />
        ) : (
          <div className="flex flex-col gap-4" aria-busy="true" aria-label="Loading session…">
            <Skeleton className="ml-auto h-10 w-2/3 rounded-xl" />
            <Skeleton className="h-4 w-1/4" />
            <Skeleton className="h-16 w-full" />
            <Skeleton className="h-8 w-full" />
          </div>
        )}
      </div>
    </div>
  );
}

function Centered({ children }: { children: ReactNode }) {
  return <div className="dot-grid flex flex-1 items-center justify-center p-6 text-center text-xs text-muted">{children}</div>;
}

function NodePill({ node, fallbackId }: { node: Node | undefined; fallbackId: string | null }) {
  if (!node && !fallbackId) return null;
  return (
    <span
      className="hidden h-6 shrink-0 items-center gap-1.5 rounded-md px-1.5 text-2xs text-muted md:inline-flex"
      title={node ? `Node ${node.name} · ${node.status}` : `Node ${fallbackId}`}
    >
      <IconServer size={12} className="text-faint" />
      {node ? (
        <>
          <span className="max-w-32 truncate">{node.name}</span>
          <Dot tone={NODE_TONE[node.status]} className="size-1.5" label={node.status} />
        </>
      ) : (
        <span className="font-mono">{shortId(fallbackId)}</span>
      )}
    </span>
  );
}

// --- gates ------------------------------------------------------------------------------

function useAction(blockId: string) {
  const [busy, setBusy] = useState<string | null>(null);
  const run = async (key: string, a: BlockAction) => {
    setBusy(key);
    await blockAction(blockId, a).catch(() => {});
    setBusy(null);
  };
  return { busy, run };
}

/** Session-level gates rendered at the end of the conversation: plan review and approval. */
function GateCard({ block, hasPendingRequest }: { block: Block; hasPendingRequest: boolean }) {
  const { busy, run } = useAction(block.id);
  const planReady = (block.kind === "plan" || block.plan_mode) && (block.status === "completed" || block.status === "needs_approval");
  const gate = block.status === "needs_approval" && !hasPendingRequest && !planReady;
  if (!planReady && !gate) return null;

  const title = planReady ? "Plan ready for review" : "Waiting for approval";
  const body = planReady
    ? "Approve to have the agent carry out the plan here, or split its checklist into separate branch steps you can schedule independently."
    : block.kind === "merge"
      ? "The agent is done. Approving finishes the merge; if something is off, reply below instead."
      : "This session is paused until you give the go-ahead.";

  return (
    <div role="group" aria-label={title} className="overflow-hidden rounded-xl border border-warn/30 bg-warn/[0.05] shadow-card">
      <div className="flex items-center gap-2 border-b border-warn/15 px-3.5 py-2 text-2xs font-medium text-warn">
        {planReady ? <IconGraph size={13} /> : <IconAlert size={13} />}
        {planReady ? "Plan" : "Approval"}
        <Dot tone="warn" pulse={block.status === "needs_approval"} className="ml-auto size-1.5" />
      </div>
      <div className="px-3.5 py-3">
        <p className="text-sm font-medium text-fg">{title}</p>
        <p className="mt-0.5 text-xs leading-relaxed text-muted">{body}</p>
        <div className="mt-3 flex flex-wrap items-center gap-1.5">
          {planReady ? (
            <>
              <Button size="sm" variant="primary" icon={<IconPlay size={13} />} busy={busy === "run_here"} onClick={() => run("run_here", { action: "run_here" })}>
                Approve &amp; continue
              </Button>
              <Button size="sm" icon={<IconGraph size={13} />} busy={busy === "explode"} onClick={() => run("explode", { action: "explode_to_graph" })}>
                Split into branch steps
              </Button>
            </>
          ) : (
            <Button
              size="sm"
              variant="primary"
              icon={<IconCheck size={13} />}
              busy={busy === "approve"}
              onClick={() => run("approve", { action: "approve", request_id: null, choice: null })}
            >
              {block.kind === "merge" ? "Approve & merge" : "Approve & continue"}
            </Button>
          )}
          {block.status === "needs_approval" ? (
            <Button size="sm" variant="danger" icon={<IconX size={13} />} busy={busy === "reject"} onClick={() => run("reject", { action: "reject", request_id: null })}>
              Reject
            </Button>
          ) : null}
        </div>
      </div>
    </div>
  );
}

/** Slim banner on Terminal / Preview while the session waits for approval. */
function ApprovalBanner({ blockId }: { blockId: string }) {
  return (
    <div className="flex shrink-0 items-center gap-2 border-b border-warn/20 bg-warn/[0.06] px-4 py-1.5 text-xs">
      <Dot tone="warn" pulse className="size-1.5" />
      <span className="font-medium text-warn">Needs your approval</span>
      <span className="hidden text-muted sm:inline">The agent is paused until you respond.</span>
      <a href={href({ name: "block", blockId, tab: "session" })} className="ml-auto text-2xs font-medium text-fg hover:underline">
        Review in chat →
      </a>
    </div>
  );
}

// --- actions ----------------------------------------------------------------------------

function SessionActions({ detail, project, hasSession }: { detail: BlockDetail; project: Project | undefined; hasSession: boolean }) {
  const b = detail.block;
  const graph = useApp((s) => s.graphs[b.project_id]);
  const { isSettled, settle, unsettle } = useSettled();
  const [merging, setMerging] = useState(false);
  const lane = graph?.lanes.find((l) => l.branch === b.branch);
  const base = lane?.parent_branch ?? b.parent_branch ?? project?.default_branch;
  const { busy, run } = useAction(b.id);
  const [handoffTo, setHandoffTo] = useState<HarnessKind | null>(null);
  const [confirmUnlock, setConfirmUnlock] = useState(false);
  const [unlocking, setUnlocking] = useState(false);

  const canRun = b.status === "planned" || b.status === "failed" || b.status === "blocked";
  const canCancel = b.status === "running" || b.status === "queued_for_lease" || b.status === "needs_approval";
  const live = b.status === "running" || b.status === "needs_approval";
  const leaseConflict = b.status === "queued_for_lease" && !!detail.lease?.holder_node_id;

  const switchAgent = async (h: HarnessKind) => {
    if (hasSession) setHandoffTo(h);
    else await updateBlockHarness(b.id, h).catch(() => {});
  };

  const canMerge = !!project && !!base && base !== b.branch && b.branch !== project.default_branch && !lane?.merged_into && (b.status === "completed" || b.status === "merged");

  const items: MenuItem[] = [
    isSettled(b.id)
      ? { label: "Reopen chat", icon: <IconRefresh size={14} />, onSelect: () => unsettle(b.id) }
      : { label: "Settle chat", icon: <IconCheck size={14} />, onSelect: () => settle(b.id) },
    "separator",
    ...(live
      ? [{ label: "Snapshot workspace", icon: <IconCamera size={14} />, onSelect: () => void run("snapshot", { action: "snapshot" }) }]
      : []),
    { label: "Rebase onto origin", icon: <IconRebase size={14} />, onSelect: () => void run("rebase", { action: "rebase" }) },
    ...(b.status !== "merged"
      ? [
          "separator" as const,
          ...HARNESSES.filter((h) => h.kind !== b.harness).map((h) => ({
            label: `${hasSession ? "Hand off to" : "Switch to"} ${h.label}`,
            icon: <AgentLogo agent={h.kind} size={14} />,
            onSelect: () => void switchAgent(h.kind),
          })),
        ]
      : []),
  ];

  return (
    <div className="flex shrink-0 items-center gap-1.5">
      <span className="inline-flex max-sm:hidden">
        <SettleButton blockId={b.id} />
      </span>
      {leaseConflict ? (
        <Button size="sm" variant="ghost" icon={<IconUnlock size={13} />} onClick={() => setConfirmUnlock(true)} title="Another session holds this branch">
          Force unlock
        </Button>
      ) : null}
      {canRun ? (
        <Button size="sm" variant="primary" icon={<IconPlay size={13} />} busy={busy === "run"} onClick={() => run("run", { action: "run" })}>
          {b.status === "planned" ? "Start" : "Retry"}
        </Button>
      ) : null}
      {canCancel ? (
        <Button size="sm" variant="danger" icon={<IconStop size={13} />} busy={busy === "cancel"} onClick={() => run("cancel", { action: "cancel" })}>
          Cancel
        </Button>
      ) : null}
      {canMerge ? (
        <Button size="sm" icon={<IconMerge size={13} />} title={`Merge ${b.branch} into ${base}`} onClick={() => setMerging(true)}>
          Merge
        </Button>
      ) : null}
      {busy === "snapshot" || busy === "rebase" ? <Spinner className="text-muted" /> : null}
      <Menu label="Session actions" items={items} />

      {merging && project && base ? (
        <MergeDialog project={project} head={b.branch} base={base} branches={graph ? branchNames(graph) : [b.branch, base]} onClose={() => setMerging(false)} />
      ) : null}
      {handoffTo ? <HandoffModal block={b} to={handoffTo} onClose={() => setHandoffTo(null)} /> : null}
      {confirmUnlock ? (
        <Modal
          title="Force unlock this branch?"
          description={`Another node currently holds ${b.branch}.`}
          size="sm"
          onClose={() => setConfirmUnlock(false)}
          footer={
            <>
              <Button variant="ghost" onClick={() => setConfirmUnlock(false)}>
                Keep waiting
              </Button>
              <Button
                variant="danger"
                busy={unlocking}
                icon={<IconUnlock size={14} />}
                onClick={async () => {
                  setUnlocking(true);
                  await forceUnlock(b.project_id, b.branch).catch(() => {});
                  setUnlocking(false);
                  setConfirmUnlock(false);
                }}
              >
                Force unlock
              </Button>
            </>
          }
        >
          <p className="text-[13px] leading-relaxed text-muted">
            This chat can then take over the branch. If the other node comes back with work that was never synced, that work gets a branch of
            its own for you to merge.
          </p>
        </Modal>
      ) : null}
    </div>
  );
}

/** Settle (hide from the project sidebar) / reopen this chat. Purely client-side (`store/settled`). */
function SettleButton({ blockId }: { blockId: string }) {
  const { isSettled, settle, unsettle } = useSettled();
  if (isSettled(blockId)) {
    return (
      <span className="inline-flex shrink-0 items-center gap-1">
        <span className="hidden h-6 items-center gap-1 rounded-md bg-white/[0.04] px-1.5 text-2xs font-medium text-faint ring-1 ring-inset ring-line sm:inline-flex">
          <IconCheck size={12} />
          Settled
        </span>
        <Button
          size="sm"
          variant="ghost"
          icon={<IconRefresh size={13} />}
          title="Reopen — show this chat in the sidebar again"
          onClick={() => {
            unsettle(blockId);
            notify("info", "Chat reopened");
          }}
        >
          Reopen
        </Button>
      </span>
    );
  }
  return (
    <Button
      size="sm"
      variant="ghost"
      icon={<IconCheck size={13} />}
      title="Settle chat — remove from sidebar"
      onClick={() => {
        settle(blockId);
        notify("info", "Chat settled");
      }}
    >
      Settle
    </Button>
  );
}
