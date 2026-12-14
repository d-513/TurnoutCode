// Session workspace: context bar (branch, status, node, actions), Chat / Terminal / Preview
// switcher, in-flow approval + plan gates, and the docked composer.
// OWNER: W5 (Team B — session workspace). UI copy says chat / session — never "block".
import { lazy, Suspense, useEffect, useMemo, useState, type ReactNode } from "react";
import type { Block, BlockAction, BlockDetail, HarnessKind, Project } from "../../bindings";
import { errorMessage } from "../../api/client";
import { blockAction, forceUnlock, loadBlock, loadEvents, loadNodes, loadProjects, notify, updateBlockHarness, useApp } from "../../store/app";
import { useSettled } from "../../store/settled";
import { HARNESSES, KIND_LABEL } from "../../lib/format";
import { buildTimeline, pendingApprovals, withLive } from "../../lib/timeline";
import { href, navigate, type BlockTab } from "../../lib/router";
import { AgentLogo } from "../../components/AgentLogo";
import { Button, Dot, EmptyState, ErrorLine, Menu, Modal, Skeleton, Spinner, TabBar, type MenuItem } from "../../components/ui";
import { PageHeader } from "../../components/Layout";
import { PrBadge, StatusDot, Uncommitted } from "../../components/status";
import {
  IconCamera,
  IconCheck,
  IconGraph,
  IconMerge,
  IconPlay,
  IconRebase,
  IconRefresh,
  IconStop,
  IconTerminal,
  IconUnlock,
} from "../../components/icons";
import { EventStream, Gate } from "./EventStream";
import { Composer, HandoffModal } from "./Composer";
import { MoveControls } from "./MoveControls";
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

  const live = useApp((s) => s.live[blockId] ?? EMPTY);
  const harness = detail?.block.harness ?? "claude_code";
  const stored = useMemo(() => buildTimeline(events), [events]);
  const { items: timeline, thought } = useMemo(() => withLive(stored, live, events, harness), [stored, live, events, harness]);

  if (!detail) return <Loading error={error} />;

  const b = detail.block;
  const project = projects?.find((p) => p.id === b.project_id);
  const node = nodes?.find((n) => n.id === (detail.workspace?.node_id ?? b.target_node_id));
  const pending = pendingApprovals(timeline);
  const active = b.status === "running" || b.status === "needs_approval" || b.status === "queued_for_lease";
  const view = VIEW_OF[tab];
  const gate = sessionGate(b, pending.length > 0);
  const guiUnavailable =
    node?.capabilities.runner && !node.capabilities.runner.gui ? `${node.name} has no headless GUI stack (Xvfb/Weston + WayVNC).` : null;

  return (
    <div className="flex h-full min-h-0 flex-col bg-bg">
      <PageHeader title={b.title} actions={<SessionActions detail={detail} project={project} hasSession={events.length > 0} />} />
      <header className="flex min-h-11 shrink-0 flex-wrap items-center gap-x-3 border-b border-line px-1 md:px-2">
        <TabBar
          className="-mb-px self-end border-transparent! [&>a]:h-11"
          tabs={[
            {
              label: "Chat",
              active: view === "chat",
              href: href({ name: "block", blockId, tab: TAB_OF.chat }),
              badge: pending.length && view !== "chat" ? <Dot tone="warn" className="size-1.5" label="Waiting for you" /> : null,
            },
            { label: "Terminal", active: view === "terminal", href: href({ name: "block", blockId, tab: TAB_OF.terminal }) },
            { label: "Preview", active: view === "preview", href: href({ name: "block", blockId, tab: TAB_OF.preview }) },
          ]}
        />
        <div className="scrollbar-none ml-auto flex min-h-9 min-w-0 items-center gap-4 overflow-x-auto px-2 text-xs text-muted">
          {b.files_changed > 0 ? (
            <span className="shrink-0 tabular-nums" title={`${b.files_changed} files changed`}>
              {b.files_changed} file{b.files_changed === 1 ? "" : "s"} <span className="text-ok">+{b.lines_added}</span>{" "}
              <span className="text-err">−{b.lines_deleted}</span>
            </span>
          ) : null}
          {detail.pr ? <PrBadge pr={detail.pr} /> : null}
          <MoveControls block={b} node={node} />
          <Uncommitted dirty={dirty} projectId={b.project_id} branch={b.branch} className="text-xs font-normal" />
          <a
            href={href({ name: "code", projectId: b.project_id, branch: b.branch })}
            className="inline-flex shrink-0 items-center transition-colors hover:text-fg"
            title={`Browse the code on ${b.branch}`}
          >
            Code
          </a>
          {b.kind !== "chat" ? <span className="shrink-0">{KIND_LABEL[b.kind]}</span> : null}
          <StatusDot status={b.status} showLabel />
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
              thought={thought}
              running={b.status === "running"}
              tail={gate ? <GateCard block={b} planReady={gate === "plan"} /> : null}
            />
            <Composer
              block={b}
              hasSession={events.length > 0}
              disabled={b.status === "merged"}
              placeholder={
                b.status === "merged"
                  ? "This branch has been merged, so the chat is read-only"
                  : b.status === "completed" || b.status === "failed"
                    ? "Send a follow-up"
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
      <div className="h-11 shrink-0 border-b border-line" />
      <div className="mx-auto w-full max-w-[47rem] px-6 pt-8">
        {error ? (
          <ErrorLine error={error} />
        ) : (
          <div className="flex flex-col gap-4" aria-busy="true" aria-label="Loading session…">
            <Skeleton className="h-11 w-full" />
            <Skeleton className="ml-8 h-4 w-2/3" />
            <Skeleton className="ml-8 h-4 w-1/2" />
          </div>
        )}
      </div>
    </div>
  );
}

function Centered({ children }: { children: ReactNode }) {
  return <div className="flex flex-1 items-center justify-center p-6 text-center text-xs text-muted">{children}</div>;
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

/** What the session itself waits for, apart from requests the agent made in the conversation. */
function sessionGate(block: Block, hasPendingRequest: boolean): "plan" | "approval" | null {
  if ((block.kind === "plan" || block.plan_mode) && (block.status === "completed" || block.status === "needs_approval")) return "plan";
  return block.status === "needs_approval" && !hasPendingRequest ? "approval" : null;
}

/** Session-level gates rendered at the end of the conversation: plan review and approval. */
function GateCard({ block, planReady }: { block: Block; planReady: boolean }) {
  const { busy, run } = useAction(block.id);
  const title = planReady
    ? "Approve to have the agent carry out the plan here, or split its checklist into separate branch steps you can schedule independently."
    : block.kind === "merge"
      ? "The agent is done. Approving finishes the merge; if something is off, reply below instead."
      : "This session is paused until you give the go-ahead.";

  return (
    <Gate
      label={planReady ? "Plan ready for review" : "Waiting for approval"}
      title={title}
      actions={
        <>
          {planReady ? (
            <>
              <Button variant="primary" busy={busy === "run_here"} onClick={() => run("run_here", { action: "run_here" })}>
                Approve &amp; continue
              </Button>
              <Button busy={busy === "explode"} onClick={() => run("explode", { action: "explode_to_graph" })}>
                Split into branch steps
              </Button>
            </>
          ) : (
            <Button variant="primary" busy={busy === "approve"} onClick={() => run("approve", { action: "approve", request_id: null, choice: null })}>
              {block.kind === "merge" ? "Approve & merge" : "Approve & continue"}
            </Button>
          )}
          {block.status === "needs_approval" ? (
            <Button variant="ghost" busy={busy === "reject"} onClick={() => run("reject", { action: "reject", request_id: null })}>
              Reject
            </Button>
          ) : null}
        </>
      }
    />
  );
}

/** Slim banner on Terminal / Preview while the session waits for approval. */
function ApprovalBanner({ blockId }: { blockId: string }) {
  return (
    <div className="flex shrink-0 items-center gap-2 border-b border-line px-4 py-1.5 text-xs">
      <Dot tone="warn" className="size-1.5" />
      <span className="font-medium text-warn">Needs your approval</span>
      <span className="hidden text-muted sm:inline">The agent is paused until you respond.</span>
      <a href={href({ name: "block", blockId, tab: "session" })} className="ml-auto text-fg underline underline-offset-2">
        Review in chat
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
    {
      label: "Show on timeline",
      icon: <IconGraph size={14} />,
      onSelect: () => navigate({ name: "project", projectId: b.project_id, branch: b.branch }),
    },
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
