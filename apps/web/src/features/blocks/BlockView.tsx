// Session workspace: context bar (branch, status, node), Chat / Terminal switcher, in-flow approval + plan
// gates, and the docked message bar, which also starts, stops and retries.
// OWNER: W5 (Team B — session workspace). UI copy says chat / session — never "block".
import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { Block, BlockAction, BlockDetail, Project } from "../../bindings";
import { errorMessage } from "../../api/client";
import { blockAction, loadBlock, loadEvents, loadNodes, loadProjects, useApp } from "../../store/app";
import { useSettled } from "../../store/settled";
import { harnessLabel, KIND_LABEL } from "../../lib/format";
import { buildTimeline, waitingForUser, withLive, type TimelineItem } from "../../lib/timeline";
import { href, navigate, replaceRoute, type BlockTab } from "../../lib/router";
import { Button, EmptyState, ErrorLine, Menu, Skeleton, Spinner, TabBar, type MenuItem } from "../../components/ui";
import { PageHeader } from "../../components/Layout";
import { PrBadge, StatusDot, StatusMark, Uncommitted } from "../../components/status";
import {
  IconCamera,
  IconCheck,
  IconGraph,
  IconRebase,
  IconRefresh,
} from "../../components/icons";
import { EventStream, Gate } from "./EventStream";
import { Composer } from "./Composer";
import { MoveControls } from "./MoveControls";
import type { Revising } from "./MessageActions";
import { MergeDialog } from "../graph/MergeDialog";
import { branchNames } from "../graph/NewChatView";
import { ArtifactPane } from "../artifacts/ArtifactPane";
import { attach as attachTo, quote } from "./drafts";
import { CommitButton, useLane } from "../commit/Commit";

// xterm.js is heavy; load it only when the Terminal tab opens.
const TerminalPane = lazy(() => import("./TerminalPane").then((m) => ({ default: m.TerminalPane })));

const EMPTY: never[] = [];

export function BlockView({ blockId, tab, artifact, attach }: { blockId: string; tab: BlockTab; artifact?: string; attach?: string[] }) {
  const detail = useApp((s) => s.details[blockId]);
  const events = useApp((s) => s.events[blockId] ?? EMPTY);
  const lane = useLane(detail?.block.project_id, detail?.block.branch);
  const dirty = lane?.dirty;
  const projects = useApp((s) => s.projects);
  const nodes = useApp((s) => s.nodes);
  const [error, setError] = useState<string | null>(null);
  const [revising, setRevising] = useState<Revising | null>(null);

  // `?attach=`: into the message bar, and out of the address, so that Back or a reload doesn't add them again.
  const attaching = attach?.join("\n");
  useEffect(() => {
    if (!attach?.length) return;
    attachTo(blockId, attach);
    replaceRoute({ name: "block", blockId, tab, ...(artifact ? { artifact } : {}) });
  }, [attaching]);

  useEffect(() => {
    setError(null);
    loadBlock(blockId).catch((e) => setError(errorMessage(e)));
    loadEvents(blockId).catch((e) => setError(errorMessage(e)));
    if (!projects) loadProjects().catch(() => {});
    if (!nodes) loadNodes().catch(() => {});
  }, [blockId]);

  const live = useApp((s) => s.live[blockId] ?? EMPTY);
  const last = useRef<TimelineItem[]>([]);
  const stored = useMemo(() => (last.current = buildTimeline(events, last.current)), [events]);
  const work = detail?.block.work ?? null;
  const { items: timeline, thought, waiting } = useMemo(() => withLive(stored, live, events, work), [stored, live, events, work]);
  const mine = stored.filter((i) => i.kind === "user").at(-1)?.id;
  const editLast = useCallback(() => mine && setRevising({ id: mine, mode: "edit" }), [mine]);

  if (!detail) return <Loading error={error} />;

  const b = detail.block;
  const project = projects?.find((p) => p.id === b.project_id);
  const node = nodes?.find((n) => n.id === (detail.workspace?.node_id ?? b.target_node_id));
  const pending = waitingForUser(timeline);
  // A finished turn that waits for review also needs approval, but then nobody works.
  const writing = work?.harness ?? b.harness;
  const working = b.status === "running" || (b.status === "needs_approval" && pending.length > 0);
  const gate = sessionGate(b, pending.length > 0);
  return (
    <div className="flex h-full min-h-0 flex-col bg-bg">
      <PageHeader title={b.title} actions={<SessionActions detail={detail} project={project} />} />
      <header className="flex shrink-0 flex-wrap items-center gap-x-5 border-b border-line px-1 md:min-h-11 md:px-2">
        <TabBar
          className="-mb-px self-end border-transparent! max-md:order-last [&>a]:h-11"
          tabs={[
            {
              label: "Chat",
              active: tab === "session",
              href: href({ name: "block", blockId, tab: "session" }),
              badge: pending.length && tab !== "session" ? <StatusMark status="needs_approval" /> : null,
            },
            { label: "Terminal", active: tab === "terminal", href: href({ name: "block", blockId, tab: "terminal" }) },
          ]}
        />
        {/* Most important first: on a phone the end of this line is what you scroll to. */}
        <div className="scrollbar-none flex min-h-10 min-w-0 items-center gap-4 overflow-x-auto px-2 text-xs text-muted max-md:w-full max-md:border-b max-md:border-line-soft md:ml-auto">
          <span className="shrink-0">
            <StatusDot status={b.status} showLabel />
          </span>
          {b.kind !== "chat" ? <span className="shrink-0">{KIND_LABEL[b.kind]}</span> : null}
          <MoveControls block={b} node={node} />
          <Uncommitted dirty={dirty} projectId={b.project_id} branch={b.branch} className="text-xs font-normal" />
          <CommitButton project={project} lane={lane} />
          {detail.pr ? <PrBadge pr={detail.pr} /> : null}
          {b.files_changed > 0 ? (
            <a
              href={href({ name: "code", projectId: b.project_id, branch: b.branch, view: "changes" })}
              className="shrink-0 tabular-nums underline-offset-2 transition-colors hover:text-fg hover:underline"
              title={`See the changes on ${b.branch}`}
            >
              {b.files_changed} file{b.files_changed === 1 ? "" : "s"} <span className="text-ok">+{b.lines_added}</span>{" "}
              <span className="text-err">−{b.lines_deleted}</span>
            </a>
          ) : (
            <a
              href={href({ name: "code", projectId: b.project_id, branch: b.branch })}
              className="shrink-0 underline-offset-2 transition-colors hover:text-fg hover:underline"
              title={`Browse the code on ${b.branch}`}
            >
              Code
            </a>
          )}
        </div>
      </header>

      {b.status === "needs_approval" && tab !== "session" ? <ApprovalBanner blockId={blockId} /> : null}
      {error ? <ErrorLine error={error} className="mx-4 mt-3 mb-0" /> : null}

      <div className="flex min-h-0 flex-1">
        <div className="flex min-w-0 flex-1 flex-col">
          {tab === "session" ? (
            <>
              <EventStream
                projectId={b.project_id}
                blockId={blockId}
                items={timeline}
                thought={thought}
                running={b.status === "running"}
                working={working}
                since={work?.since}
                waiting={waiting}
                waitingFor={`Sent ${writing === b.harness ? "" : `to ${harnessLabel(b.harness)} `}when ${harnessLabel(writing)} is done`}
                readOnly={b.status === "merged"}
                pins={detail.pins}
                revising={revising}
                onRevise={setRevising}
                tail={gate ? <GateCard block={b} planReady={gate === "plan"} /> : null}
              />
              <Composer detail={detail} working={working} writing={writing} onEditLast={mine ? editLast : undefined} />
            </>
          ) : working || b.status === "queued_for_lease" || detail.workspace ? (
            <Suspense fallback={<Centered><Spinner /></Centered>}>
              <TerminalPane blockId={blockId} />
            </Suspense>
          ) : (
            <Centered>
              <EmptyState title="No shell yet" className="max-w-md border-none">
                The terminal attaches to this session's workspace as soon as it's running on a node.
              </EmptyState>
            </Centered>
          )}
        </div>
        {artifact && tab === "session" ? (
          // Beside the conversation where there is room; over everything on a phone.
          <aside className="flex min-h-0 flex-col bg-bg max-lg:fixed max-lg:inset-0 max-lg:z-40 lg:w-[min(46rem,50%)] lg:shrink-0 lg:border-l lg:border-line">
            <ArtifactPane
              projectId={b.project_id}
              path={artifact}
              onClose={() => navigate({ name: "block", blockId, tab })}
              onQuote={(text) => {
                // The agent should know where the quote is from.
                attachTo(blockId, [artifact]);
                quote(blockId, text);
              }}
            />
          </aside>
        ) : null}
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
      label={planReady ? "Plan ready for review" : "Needs you"}
      title={title}
      actions={
        <>
          {planReady ? (
            <>
              <Button variant="primary" busy={busy === "run_here"} onClick={() => run("run_here", { action: "run_here" })}>
                Approve and continue
              </Button>
              <Button busy={busy === "explode"} onClick={() => run("explode", { action: "explode_to_graph" })}>
                Split into branch steps
              </Button>
            </>
          ) : (
            <Button variant="primary" busy={busy === "approve"} onClick={() => run("approve", { action: "approve", request_id: null, choice: null })}>
              {block.kind === "merge" ? "Approve and merge" : "Approve and continue"}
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

/** Slim banner on the terminal while the session waits for approval. */
function ApprovalBanner({ blockId }: { blockId: string }) {
  return (
    <div className="flex min-h-10 shrink-0 items-center gap-2 border-b border-line bg-warn/10 px-4 text-xs">
      <StatusMark status="needs_approval" label={false} />
      <span className="font-medium text-warn">Needs you</span>
      <span className="hidden text-muted sm:inline">The agent waits for your answer in the chat.</span>
      <a href={href({ name: "block", blockId, tab: "session" })} className="ml-auto text-fg underline underline-offset-2">
        Answer
      </a>
    </div>
  );
}

// --- actions ----------------------------------------------------------------------------

function SessionActions({ detail, project }: { detail: BlockDetail; project: Project | undefined }) {
  const b = detail.block;
  const graph = useApp((s) => s.graphs[b.project_id]);
  const { isSettled, settle, unsettle } = useSettled();
  const [merging, setMerging] = useState(false);
  const lane = graph?.lanes.find((l) => l.branch === b.branch);
  const base = lane?.parent_branch ?? b.parent_branch ?? project?.default_branch;
  const { busy, run } = useAction(b.id);

  const canMerge = !!project && !!base && base !== b.branch && b.branch !== project.default_branch && !lane?.merged_into && (b.status === "completed" || b.status === "stopped" || b.status === "merged");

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
    ...(b.status === "running" || b.status === "needs_approval"
      ? [{ label: "Snapshot workspace", icon: <IconCamera size={14} />, onSelect: () => void run("snapshot", { action: "snapshot" }) }]
      : []),
    { label: "Rebase onto origin", icon: <IconRebase size={14} />, onSelect: () => void run("rebase", { action: "rebase" }) },
  ];

  return (
    <div className="flex shrink-0 items-center gap-1.5">
      <span className="inline-flex max-sm:hidden">
        <SettleButton blockId={b.id} />
      </span>
      {canMerge ? (
        <Button size="sm" title={`Merge ${b.branch} into ${base}`} onClick={() => setMerging(true)}>
          Merge
        </Button>
      ) : null}
      {busy === "snapshot" || busy === "rebase" ? <Spinner className="text-muted" /> : null}
      <Menu label="Session actions" items={items} />

      {merging && project && base ? (
        <MergeDialog project={project} head={b.branch} base={base} branches={graph ? branchNames(graph) : [b.branch, base]} onClose={() => setMerging(false)} />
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
        <span className="hidden text-xs text-faint sm:inline">Settled</span>
        <Button
          size="sm"
          variant="ghost"
          title="Show this chat in the sidebar again"
          onClick={() => unsettle(blockId)}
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
      title="Done with it: take this chat out of the sidebar"
      onClick={() => settle(blockId)}
    >
      Settle
    </Button>
  );
}
