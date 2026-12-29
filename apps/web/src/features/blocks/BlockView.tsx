// A branch's Chat place. The top bar carries the breadcrumb (project › branch › Chat › this chat) and the chat's facts
// (status, ports, uncommitted work, Commit, changes); the node is in the message bar. Then the conversation with its
// in-flow approval + plan gates, and the docked message bar, which also starts, stops and retries.
// Beside the conversation, one at a time (`?side=`, toggled at the end of the place row, replacing the address so Back
// moves between places, not panes): the agent's Screen or Browser, or a file. The pane can be widened, narrowed, taken
// to full size (the full Screen or Browser view) or closed. The branch's Terminal and App are places only.
// OWNER: W5 (Team B — session workspace). UI copy says chat / session — never "block".
import { NEEDS_HUB, useHubLink } from "../../api/hub";
import { useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { Block, BlockAction, BlockDetail, Node, Project, UncommittedInfo } from "../../bindings";
import { errorMessage } from "../../api/client";
import { requestRename } from "./RenameChat";
import { blockAction, continueFamily, loadBlock, loadEvents, loadNodes, loadProjects, pinChat, useApp } from "../../store/app";
import { useSettled } from "../../store/settled";
import { useFamily, useProjectChats } from "../../store/chats";
import { harnessLabel } from "../../lib/format";
import { buildTimeline, waitingForUser, withLive, type TimelineItem } from "../../lib/timeline";
import { nextMove, stepOutcomes } from "../../lib/steps";
import { href, navigate, replaceRoute, type BlockTab, type SidePane } from "../../lib/router";
import { Button, cx, EmptyState, ErrorLine, IconButton, Menu, Skeleton, Spinner, Tooltip, type MenuItem } from "../../components/ui";
import { HeaderSlot, PageHeader } from "../../components/Layout";
import { PaneSlot, PhoneRowSlot } from "../../components/PageBranch";
import { createPortal } from "react-dom";
import { PrBadge, StatusDot } from "../../components/status";
import { SyncNote } from "../../components/SyncNote";
import { IconBranch, IconEdit, IconGlobe, IconGraph, IconMaximize, IconMerge, IconMonitor, IconPaneRight, IconPin, IconRebase, IconScreenshot, IconSettle, IconX } from "../../components/icons";
import { SETTLE, settleTone, UNSETTLE } from "../../components/Settle";
import { EventStream, Gate } from "./EventStream";
import { Composer } from "./Composer";
import { MoveToBranch } from "./MoveControls";
import { StartedBy, StartedChats } from "./ChatFamily";
import { PlanPanel } from "./Plan";
import { BackgroundBar } from "./BackgroundBar";
import type { Revising } from "./MessageActions";
import { BringTogetherDialog } from "../graph/BringTogether";
import { branchNames } from "../graph/NewChatView";
import { ArtifactPane } from "../artifacts/ArtifactPane";
import { attach as attachTo, quote } from "./drafts";
import { CommitWidget, useLane } from "../commit/Commit";
import { TaskEnd } from "../tasks/Task";
import { MediaScope } from "./Media";
import { BrowserPanel } from "./BrowserPanel";
import { DesktopPanel } from "./DesktopPanel";
import { ChatPorts } from "./ChatPorts";
import { Rounds } from "../tasks/Rounds";
import { SidePaneFrame } from "./SidePane";
import { taskState } from "../../lib/tasks";

const EMPTY: never[] = [];

export function BlockView({ blockId, tab, side, artifact, attach }: { blockId: string; tab: BlockTab; side?: SidePane; artifact?: string; attach?: string[] }) {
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
  const [sentSeq, setSentSeq] = useState(0);
  const onSent = useCallback(() => setSentSeq((n) => n + 1), []);

  // `?attach=`: into the message bar, and out of the address, so that Back or a reload doesn't add them again.
  const attaching = attach?.join("\n");
  useEffect(() => {
    if (!attach?.length) return;
    attachTo(blockId, attach);
    replaceRoute({ name: "block", blockId, tab, ...(side ? { side } : {}), ...(artifact ? { artifact } : {}) });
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
  // Beside the conversation: a file, else what the address asks for (the screen and browser while the agent has them).
  const pane: SidePane | "artifact" | null =
    tab !== "session" ? null : artifact ? "artifact" : side === "browser" ? (detail.browser ? "browser" : null) : side === "screen" ? (detail.desktop ? "screen" : null) : null;
  // Toggling the pane replaces the address: Back goes to the place before, not the pane before.
  const show = (which: SidePane | null) => replaceRoute({ name: "block", blockId, tab: "session", ...(which ? { side: which } : {}) });
  const full = (which: SidePane) => navigate({ name: "block", blockId, tab: which });
  // The bar of a pane: to full size, or away. The full screen and browser go back into split view.
  const paneActions = (which: SidePane) =>
    tab === which ? (
      <IconButton label="Split view" className="max-lg:hidden" onClick={() => navigate({ name: "block", blockId, tab: "session", side: which })}>
        <IconPaneRight size={15} />
      </IconButton>
    ) : (
      <>
        <IconButton label="Full size" onClick={() => full(which)}>
          <IconMaximize size={14} />
        </IconButton>
        <IconButton label="Close" onClick={() => show(null)}>
          <IconX size={14} />
        </IconButton>
      </>
    );
  return (
    <div className="flex h-full min-h-0 flex-col bg-bg">
      {/* Before the page's actions: both go to the end of the top bar, in this order. */}
      <ChatFacts detail={detail} project={project} lane={lane} dirty={dirty} />
      <PageHeader title={b.title} actions={<SessionActions detail={detail} project={project} node={node} />} />
      <PaneToggles side={pane === "artifact" ? null : pane} screen={!!detail.desktop} browser={!!detail.browser} onShow={show} />

      {b.started_by ? <StartedBy block={b} parent={chats.find((c) => c.id === b.started_by!.chat)} /> : null}
      {error ? <ErrorLine error={error} className="mx-4 mt-3 mb-0" /> : null}

      {tab === "screen" ? (
        detail.desktop ? (
          <div className="min-h-0 flex-1">
            <DesktopPanel blockId={blockId} projectId={b.project_id} desktop={detail.desktop} actions={paneActions("screen")} />
          </div>
        ) : (
          <Gone what="screen" blockId={blockId} />
        )
      ) : tab === "browser" ? (
        detail.browser ? (
          <div className="min-h-0 flex-1">
            <BrowserPanel blockId={blockId} browser={detail.browser} actions={paneActions("browser")} />
          </div>
        ) : (
          <Gone what="browser" blockId={blockId} />
        )
      ) : (
      <div className="flex min-h-0 flex-1">
        <div className="flex min-w-0 flex-1 flex-col">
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
                followSignal={sentSeq}
              />
              </MediaScope>
              <StartedChats block={b} family={family} />
              <PlanPanel key={blockId} block={b} events={events} />
              <BackgroundBar blockId={blockId} commands={detail.bg_commands ?? EMPTY} timeline={timeline} />
              <Composer detail={detail} working={working} writing={writing} canSteer={canSteer} onEditLast={mine ? editLast : undefined} onSent={onSent} next={outcomes ? nextMove(outcomes) : null} />
        </div>
        {pane === "artifact" && artifact ? (
          <SidePaneFrame label="File">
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
          </SidePaneFrame>
        ) : pane === "browser" && detail.browser ? (
          <SidePaneFrame label="Browser">
            <BrowserPanel blockId={blockId} browser={detail.browser} actions={paneActions("browser")} />
          </SidePaneFrame>
        ) : pane === "screen" && detail.desktop ? (
          <SidePaneFrame label="Screen">
            <DesktopPanel blockId={blockId} projectId={b.project_id} desktop={detail.desktop} actions={paneActions("screen")} />
          </SidePaneFrame>
        ) : null}
      </div>
      )}
    </div>
  );
}

function Centered({ children }: { children: ReactNode }) {
  return <div className="flex flex-1 items-center justify-center p-6 text-center text-xs text-muted">{children}</div>;
}

/** A screen or browser tab whose agent closed it. */
function Gone({ what, blockId }: { what: SidePane; blockId: string }) {
  return (
    <Centered>
      <EmptyState title={what === "screen" ? "No screen" : "No browser"} className="max-w-md border-none">
        {what === "screen" ? "The agent's screen is closed. It opens again when the agent uses it." : "The agent's browser is closed. It opens again when the agent browses."}{" "}
        <a className="text-fg underline underline-offset-2" href={href({ name: "block", blockId, tab: "session" })}>
          Back to the chat
        </a>
      </EmptyState>
    </Centered>
  );
}

/** What there is to know about the chat at a glance: in the top bar on a desk, after the branch in the phone's row
 * under it. Most important first: on a phone the end of this line is what you scroll to. */

function ChatFacts({
  detail,
  project,
  lane,
  dirty,
}: {
  detail: BlockDetail;
  project: Project | undefined;
  lane: ReturnType<typeof useLane>;
  dirty: UncommittedInfo | null | undefined;
}) {
  const row = useContext(PhoneRowSlot);
  const phone = !!row;
  const header = useContext(HeaderSlot);
  const b = detail.block;
  const facts = (
    <div
      data-testid="chat-facts"
      className={cx(
        "scrollbar-none flex min-w-0 items-center gap-4 overflow-x-auto overscroll-x-contain text-xs text-muted",
        // On a phone it shares the row under the bar with the chat's title, which comes first.
        phone ? "order-1 flex-1" : "shrink",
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
      <ChatPorts block={b} ports={detail.ports} project={project} node={detail.lease?.holder_node_id ?? detail.workspace?.node_id ?? b.target_node_id} />
      <CommitWidget project={project} lane={lane} dirty={dirty} projectId={b.project_id} branch={b.branch} size="full" />
      <SyncNote projectId={b.project_id} branch={b.branch} size="short" className="shrink-0 text-xs" />
      {detail.pr ? <PrBadge pr={detail.pr} /> : null}
      {b.files_changed > 0 ? (
        <a
          href={href({ name: "code", projectId: b.project_id, branch: b.branch, view: "changes" })}
          className="shrink-0 tabular-nums underline-offset-2 hover:text-fg hover:underline"
          title={`See the changes on ${b.branch}`}
        >
          {b.files_changed} file{b.files_changed === 1 ? "" : "s"} <span className="text-ok">+{b.lines_added}</span>{" "}
          <span className="text-err">−{b.lines_deleted}</span>
        </a>
      ) : null}
    </div>
  );
  if (row) return createPortal(facts, row);
  if (header) return createPortal(facts, header);
  return <div className="flex justify-end px-4 pt-2">{facts}</div>;
}

const PANES: { which: SidePane; label: string; icon: ReactNode }[] = [
  { which: "screen", label: "Screen", icon: <IconMonitor size={14} /> },
  { which: "browser", label: "Browser", icon: <IconGlobe size={14} /> },
];

/** Split-pane toggles at the end of the place row (on a phone, the row under the bar): the agent's
 * Screen and Browser while available. One at a time; pressing again closes it. */
function PaneToggles({ side, screen, browser, onShow }: { side: SidePane | null; screen: boolean; browser: boolean; onShow: (which: SidePane | null) => void }) {
  const el = useContext(PaneSlot);
  const shown = PANES.filter((p) => (p.which === "screen" ? screen : browser));
  if (!shown.length) return null;
  const toggles = (
    <span role="group" aria-label="Split view panes" className="order-2 inline-flex shrink-0 items-center gap-0.5 rounded-xl bg-fg/[0.045] p-[3px]">
      {shown.map((p) => {
        const active = side === p.which;
        const tip = active ? `Close ${p.label.toLowerCase()} pane` : `Open ${p.label.toLowerCase()} in split view`;
        return (
          <Tooltip key={p.which} content={tip} side="bottom">
            <button
              type="button"
              aria-label={tip}
              aria-pressed={active}
              onClick={() => onShow(active ? null : p.which)}
              className={cx(
                "inline-flex h-7 items-center gap-1.5 rounded-lg px-2 text-xs font-medium whitespace-nowrap select-none @min-[42rem]/places:pr-2.5 pointer-coarse:h-10 pointer-coarse:px-2.5",
                active
                  ? "bg-overlay text-fg shadow-[0_1px_2px_oklch(0_0_0/0.08)] outline -outline-offset-1 outline-line-soft"
                  : "text-muted hover:bg-fg/[0.045] hover:text-fg",
              )}
            >
              <span className={cx("shrink-0", active ? "text-fg" : "text-faint")}>{p.icon}</span>
              <span className="hidden @min-[42rem]/places:inline">{p.label}</span>
            </button>
          </Tooltip>
        );
      })}
    </span>
  );
  return el ? createPortal(toggles, el) : null;
}

function Loading({ error }: { error: string | null }) {
  return (
    <div className="chat flex h-full flex-col">
      <div className="h-11 shrink-0 border-b border-line" />
      <div className="chat-col pt-8">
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

// --- actions ----------------------------------------------------------------------------

function SessionActions({ detail, project, node }: { detail: BlockDetail; project: Project | undefined; node: Node | undefined }) {
  const b = detail.block;
  const graph = useApp((s) => s.graphs[b.project_id]);
  const { isSettled, settle, unsettle } = useSettled();
  const [merging, setMerging] = useState(false);
  const [moving, setMoving] = useState(false);
  const lane = graph?.lanes.find((l) => l.branch === b.branch);
  const base = lane?.parent_branch ?? b.parent_branch ?? project?.default_branch;
  const { busy, run } = useAction(b.id);

  const offline = useHubLink().state === "offline";
  const isSubagent = !!b.started_by && !b.started_by.detached;
  const pinned = b.pinned_at != null;
  const canMerge = !!project && !!base && base !== b.branch && b.branch !== project.default_branch && !lane?.merged_into && (b.status === "completed" || b.status === "stopped");

  const items: MenuItem[] = [
    {
      label: "Show on timeline",
      icon: <IconGraph size={14} />,
      onSelect: () => navigate({ name: "project", projectId: b.project_id, branch: b.branch }),
    },
    ...(isSubagent
      ? []
      : [
          {
            label: pinned ? "Unpin chat" : "Pin chat",
            icon: <IconPin size={14} fill={pinned ? "currentColor" : "none"} />,
            disabled: offline,
            onSelect: () => void pinChat(b.id, !pinned).catch(() => {}),
          },
        ]),
    isSettled(b.id)
      ? { label: UNSETTLE, icon: <IconSettle size={14} />, onSelect: () => unsettle(b.id) }
      : { label: SETTLE, icon: <IconSettle size={14} />, onSelect: () => settle(b.id) },
    { label: "Rename chat", icon: <IconEdit size={14} />, disabled: offline, onSelect: () => requestRename(b.id) },
    // A chat that reconciles a branch has no business on another.
    { label: "Move to another branch…", icon: <IconBranch size={14} />, disabled: offline || !!b.reconciling, onSelect: () => setMoving(true) },
    "separator",
    ...(b.status === "running" || b.status === "needs_approval"
      ? [{ label: "Snapshot workspace", icon: <IconScreenshot size={14} />, onSelect: () => void run("snapshot", { action: "snapshot" }) }]
      : []),
    { label: "Rebase onto origin", icon: <IconRebase size={14} />, onSelect: () => void run("rebase", { action: "rebase" }) },
  ];

  return (
    <div className="flex shrink-0 items-center gap-1.5">
      {!isSubagent ? (
        <span className="inline-flex max-sm:hidden">
          <PinButton blockId={b.id} pinned={pinned} offline={offline} />
        </span>
      ) : null}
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

      {moving ? <MoveToBranch block={b} node={node} onClose={() => setMoving(false)} /> : null}
      {merging && project && base ? (
        <BringTogetherDialog project={project} heads={[b.branch]} base={base} branches={graph ? branchNames(graph) : [b.branch, base]} onClose={() => setMerging(false)} />
      ) : null}
    </div>
  );
}

/** Pin / unpin this chat (synced on the Hub): keeps it at the top of the sidebar and its branch. */
function PinButton({ blockId, pinned, offline }: { blockId: string; pinned: boolean; offline: boolean }) {
  return (
    <IconButton
      label={pinned ? "Unpin chat" : "Pin chat"}
      tooltip={false}
      title={offline ? NEEDS_HUB : pinned ? "Pinned to the top of the sidebar. Click to unpin" : "Pin this chat to the top of the sidebar"}
      aria-pressed={pinned}
      disabled={offline}
      onClick={() => void pinChat(blockId, !pinned).catch(() => {})}
      className={pinned ? "bg-fg/[0.08] text-fg" : undefined}
    >
      <IconPin size={15} fill={pinned ? "currentColor" : "none"} />
    </IconButton>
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
