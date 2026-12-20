// Session workspace. The top bar carries the branch (whose list also goes to the chat's terminal and the branch's
// code) and the chat's facts (status, browser, ports, uncommitted work, Commit, changes); the node is in the message
// bar. Then the conversation with its in-flow approval + plan gates, and the docked message bar, which also starts,
// stops and retries.
// OWNER: W5 (Team B — session workspace). UI copy says chat / session — never "block".
import { NEEDS_HUB, useHubLink } from "../../api/hub";
import { lazy, Suspense, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { Block, BlockAction, BlockDetail, Project, UncommittedInfo } from "../../bindings";
import { errorMessage } from "../../api/client";
import { requestRename } from "./RenameChat";
import { blockAction, continueFamily, loadBlock, loadEvents, loadNodes, loadProjects, useApp } from "../../store/app";
import { useSettled } from "../../store/settled";
import { useFamily, useProjectChats } from "../../store/chats";
import { harnessLabel } from "../../lib/format";
import { buildTimeline, waitingForUser, withLive, type TimelineItem } from "../../lib/timeline";
import { nextMove, stepOutcomes } from "../../lib/steps";
import { href, navigate, replaceRoute, type BlockTab } from "../../lib/router";
import { Button, cx, EmptyState, ErrorLine, IconButton, Menu, Skeleton, Spinner, type MenuItem } from "../../components/ui";
import { HeaderSlot, PageHeader } from "../../components/Layout";
import { BranchSlot } from "../../components/PageBranch";
import { createPortal } from "react-dom";
import { PrBadge, StatusDot, StatusMark, Uncommitted } from "../../components/status";
import { SyncNote } from "../../components/SyncNote";
import { IconCamera, IconEdit, IconGraph, IconMerge, IconRebase, IconSettle } from "../../components/icons";
import { SETTLE, settleTone, UNSETTLE } from "../../components/Settle";
import { EventStream, Gate } from "./EventStream";
import { Composer } from "./Composer";
import { BranchSwitcher } from "./MoveControls";
import { StartedBy, StartedChats } from "./ChatFamily";
import { PlanPanel } from "./Plan";
import type { Revising } from "./MessageActions";
import { BringTogetherDialog } from "../graph/BringTogether";
import { branchNames } from "../graph/NewChatView";
import { ArtifactPane } from "../artifacts/ArtifactPane";
import { attach as attachTo, quote } from "./drafts";
import { CommitButton, useLane } from "../commit/Commit";
import { TaskEnd } from "../tasks/Task";
import { MediaScope } from "./Media";
import { BrowserPanel } from "./BrowserPanel";
import { browserLine } from "./browserView";
import { DesktopPanel } from "./DesktopPanel";
import { screenLine } from "./desktopView";
import { ChatPorts } from "./ChatPorts";
import { Rounds } from "../tasks/Rounds";
import { taskState } from "../../lib/tasks";

// xterm.js is heavy; load it only when the Terminal tab opens.
const TerminalPane = lazy(() => import("./TerminalPane").then((m) => ({ default: m.TerminalPane })));

const EMPTY: never[] = [];

export function BlockView({ blockId, tab, artifact, attach }: { blockId: string; tab: BlockTab; artifact?: string; attach?: string[] }) {
  const detail = useApp((s) => s.details[blockId]);
  const events = useApp((s) => s.events[blockId] ?? EMPTY);
  const lane = useLane(detail?.block.project_id, detail?.block.branch);
  const family = useFamily(detail?.block.project_id);
  const chats = useProjectChats(detail?.block.project_id);
  const dirty = lane?.dirty;
  const projects = useApp((s) => s.projects);
  const nodes = useApp((s) => s.nodes);
  const [error, setError] = useState<string | null>(null);
  const [revising, setRevising] = useState<Revising | null>(null);
  // One side panel at a time: the agent's browser or its screen.
  const [side, setSide] = useState<"browser" | "screen" | null>(null);
  const showBrowser = side === "browser";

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
  // The agent takes a message into the turn it is on, if it is the one the message is for.
  const canSteer = working && work?.can_steer === true && writing === b.harness;
  // A task's rounds say themselves what came of them.
  const outcomes = b.task || b.reviewer ? undefined : stepOutcomes(stored, working || b.status === "queued_for_lease");
  return (
    <div className="flex h-full min-h-0 flex-col bg-bg">
      {/* Before the page's actions: both go to the end of the top bar, in this order. */}
      <ChatFacts detail={detail} project={project} lane={lane} dirty={dirty} browserOpen={showBrowser} onBrowser={() => setSide((v) => (v === "browser" ? null : "browser"))} screenOpen={side === "screen"} onScreen={() => setSide((v) => (v === "screen" ? null : "screen"))} />
      <PageHeader title={b.title} actions={<SessionActions detail={detail} project={project} />} />
      <BranchSwitcher block={b} node={node} view={tab} />

      {b.started_by ? <StartedBy block={b} parent={chats.find((c) => c.id === b.started_by!.chat)} /> : null}
      {b.status === "needs_approval" && tab !== "session" ? <ApprovalBanner blockId={blockId} /> : null}
      {error ? <ErrorLine error={error} className="mx-4 mt-3 mb-0" /> : null}

      <div className="flex min-h-0 flex-1">
        <div className="flex min-w-0 flex-1 flex-col">
          {tab === "session" ? (
            <>
              <MediaScope projectId={b.project_id} blockId={blockId}>
              <EventStream
                projectId={b.project_id}
                blockId={blockId}
                items={timeline}
                thought={thought}
                running={b.status === "running"}
                working={working}
                since={work?.since}
                waiting={waiting}
                canSteer={canSteer}
                waitingFor={`Sent ${writing === b.harness ? "" : `to ${harnessLabel(b.harness)} `}when ${harnessLabel(writing)} is done`}
                pins={detail.pins}
                revising={revising}
                onRevise={setRevising}
                tail={b.task ? <TaskEnd block={b} task={b.task} /> : gate ? <GateCard block={b} /> : b.family_paused ? <FamilyPaused block={b} /> : null}
                task={b.task}
                outcomes={outcomes}
              />
              </MediaScope>
              <StartedChats block={b} family={family} />
              <PlanPanel key={blockId} block={b} events={events} />
              <Composer detail={detail} working={working} writing={writing} canSteer={canSteer} onEditLast={mine ? editLast : undefined} next={outcomes ? nextMove(outcomes) : null} />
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
          <aside className="flex min-h-0 flex-col bg-bg max-lg:inset-view max-lg:px-safe max-lg:z-40 lg:w-[min(46rem,50%)] lg:shrink-0 lg:border-l lg:border-line">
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
        ) : detail.browser && showBrowser && tab === "session" ? (
          <aside className="flex min-h-0 flex-col bg-bg max-lg:inset-view max-lg:px-safe max-lg:z-40 lg:w-[min(46rem,50%)] lg:shrink-0 lg:border-l lg:border-line">
            <BrowserPanel blockId={blockId} browser={detail.browser} onClose={() => setSide(null)} />
          </aside>
        ) : detail.desktop && side === "screen" && tab === "session" ? (
          <aside className="flex min-h-0 flex-col bg-bg max-lg:inset-view max-lg:px-safe max-lg:z-40 lg:w-[min(46rem,50%)] lg:shrink-0 lg:border-l lg:border-line">
            <DesktopPanel blockId={blockId} desktop={detail.desktop} onClose={() => setSide(null)} />
          </aside>
        ) : null}
      </div>
    </div>
  );
}

/** What there is to know about the chat at a glance: in the top bar on a desk, after the branch in the phone's row
 * under it. Most important first: on a phone the end of this line is what you scroll to. */
function ChatFacts({
  detail,
  project,
  lane,
  dirty,
  browserOpen,
  onBrowser,
  screenOpen,
  onScreen,
}: {
  detail: BlockDetail;
  project: Project | undefined;
  lane: ReturnType<typeof useLane>;
  dirty: UncommittedInfo | null | undefined;
  browserOpen: boolean;
  onBrowser: () => void;
  screenOpen: boolean;
  onScreen: () => void;
}) {
  const { el, phone } = useContext(BranchSlot);
  const header = useContext(HeaderSlot);
  const hubOffline = useHubLink().state === "offline";
  const b = detail.block;
  const facts = (
    <div
      data-testid="chat-facts"
      className={cx(
        "scrollbar-none flex min-w-0 items-center gap-4 overflow-x-auto overscroll-x-contain text-xs text-muted",
        // On a phone it shares the row under the bar with the branch, which comes first.
        phone ? "order-1 flex-1 pl-3" : "shrink",
      )}
    >
      <span className="shrink-0">
        <StatusDot status={b.status} showLabel />
      </span>
      {b.task ? (
        <span className="inline-flex shrink-0 items-center gap-2 text-fg">
          <Rounds task={b.task} />
          {b.task.state !== "needs_you" ? taskState(b.task) : null}
        </span>
      ) : null}
      {b.reviewer ? <span className="shrink-0">Turnout's reviewer</span> : null}
      {detail.browser ? (
        <button
          type="button"
          disabled={hubOffline}
          title={hubOffline ? NEEDS_HUB : "Watch the agent's browser"}
          aria-expanded={browserOpen}
          onClick={onBrowser}
          className="shrink-0 underline-offset-2 transition-colors hover:text-fg hover:underline disabled:opacity-50"
        >
          Browser: {browserLine(detail.browser)}
        </button>
      ) : null}
      {detail.desktop ? (
        <button
          type="button"
          disabled={hubOffline}
          title={hubOffline ? NEEDS_HUB : "Watch the agent's screen"}
          aria-expanded={screenOpen}
          onClick={onScreen}
          className="shrink-0 underline-offset-2 transition-colors hover:text-fg hover:underline disabled:opacity-50"
        >
          {screenLine(detail.desktop)}
        </button>
      ) : null}
      <ChatPorts block={b} ports={detail.ports} project={project} node={detail.lease?.holder_node_id ?? detail.workspace?.node_id ?? b.target_node_id} />
      <Uncommitted dirty={dirty} projectId={b.project_id} branch={b.branch} className="text-xs font-normal" />
      <SyncNote projectId={b.project_id} branch={b.branch} size="short" className="shrink-0 text-xs" />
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
      ) : null}
    </div>
  );
  if (phone && el) return createPortal(facts, el);
  if (header) return createPortal(facts, header);
  return <div className="flex justify-end px-4 pt-2">{facts}</div>;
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
function sessionGate(block: Block, hasPendingRequest: boolean): boolean {
  return block.status === "needs_approval" && !hasPendingRequest;
}

/** The approval a session waits for at the end of the conversation. */
function GateCard({ block }: { block: Block }) {
  const { busy, run } = useAction(block.id);
  const title = block.reconciling
    ? "The conflicts are resolved. Approving commits the merge; if something is off, reply below instead."
    : "This session is paused until you give the go-ahead.";

  return (
    <Gate
      label="Needs you"
      title={title}
      actions={
        <>
          <Button variant="primary" busy={busy === "approve"} onClick={() => run("approve", { action: "approve", request_id: null, choice: null })}>
            {block.reconciling ? "Approve and merge" : "Approve and continue"}
          </Button>
          <Button variant="ghost" busy={busy === "reject"} onClick={() => run("reject", { action: "reject", request_id: null })}>
            Reject
          </Button>
        </>
      }
    />
  );
}

/** The chats that agents started under this one used up their turns: nothing goes on until the user says so. */
function FamilyPaused({ block }: { block: Block }) {
  const [busy, setBusy] = useState(false);
  return (
    <Gate
      label="Needs you"
      title="This chat and the subagents it started have used up their turns since you last wrote. They are paused until you let them go on, or write to one of them."
      actions={
        <Button
          variant="primary"
          busy={busy}
          onClick={async () => {
            setBusy(true);
            await continueFamily(block.id).catch(() => {});
            setBusy(false);
          }}
        >
          Continue
        </Button>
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

  const offline = useHubLink().state === "offline";
  const canMerge = !!project && !!base && base !== b.branch && b.branch !== project.default_branch && !lane?.merged_into && (b.status === "completed" || b.status === "stopped");

  const items: MenuItem[] = [
    {
      label: "Show on timeline",
      icon: <IconGraph size={14} />,
      onSelect: () => navigate({ name: "project", projectId: b.project_id, branch: b.branch }),
    },
    isSettled(b.id)
      ? { label: UNSETTLE, icon: <IconSettle size={14} />, onSelect: () => unsettle(b.id) }
      : { label: SETTLE, icon: <IconSettle size={14} />, onSelect: () => settle(b.id) },
    { label: "Rename chat", icon: <IconEdit size={14} />, disabled: offline, onSelect: () => requestRename(b.id) },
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
        <Button size="sm" icon={<IconMerge size={14} />} title={offline ? NEEDS_HUB : `Merge ${b.branch} into ${base}`} disabled={offline} onClick={() => setMerging(true)}>
          {/* A phone's bar has room for the mark only. */}
          <span className="max-sm:hidden">Merge</span>
        </Button>
      ) : null}
      {busy === "snapshot" || busy === "rebase" ? <Spinner className="text-muted" /> : null}
      <Menu label="Session actions" items={items} />

      {merging && project && base ? (
        <BringTogetherDialog project={project} heads={[b.branch]} base={base} branches={graph ? branchNames(graph) : [b.branch, base]} onClose={() => setMerging(false)} />
      ) : null}
    </div>
  );
}

/** Settle (out of the sidebar and onto the timeline as a hollow mark) / bring back this chat: the settle mark, held down
 * while settled. Purely client-side (`store/settled`). */
function SettleButton({ blockId }: { blockId: string }) {
  const { isSettled, toggle } = useSettled();
  const on = isSettled(blockId);
  return (
    <IconButton
      label={on ? UNSETTLE : SETTLE}
      tooltip={false}
      title={on ? "Settled. Bring this chat back into the sidebar" : "Done with it: take this chat out of the sidebar"}
      aria-pressed={on}
      onClick={() => toggle(blockId)}
      className={settleTone(on)}
    >
      <IconSettle size={15} />
    </IconButton>
  );
}
