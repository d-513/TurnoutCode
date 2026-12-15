// The project timeline. Read it from the right: every branch that is worked on ends at Now, with what can be
// done next in the column behind it. To the left is how it got there; scroll, drag or zoom to go back.
// Where things are is decided in lib/graph, moving through it in useTimeline.ts. The pointer only ever changes
// ink here: boxes move when the user scrolls, zooms or clicks, or when there is news.
import { useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent, type PointerEvent as ReactPointerEvent } from "react";
import type { BranchGraph as Graph, Node, Project } from "../../bindings";
import {
  buildModel,
  COMPOSER_H,
  COMPOSER_W,
  dayLabel,
  dayTicks,
  hitTest,
  isDeleted,
  MARK_BAND,
  neighbour,
  NOW_COLUMN,
  placeTags,
  TERMINUS_W,
  TOP_PAD,
  type Hit,
  type LaneLayout,
  type MarkLayout,
} from "../../lib/graph";
import { href, navigate } from "../../lib/router";
import { useSettled } from "../../store/settled";
import { cx, IconButton } from "../../components/ui";
import { IconArrowRight, IconMerge, IconPlus } from "../../components/icons";
import { StatusMark } from "../../components/status";
import { BranchLabel } from "./BranchLabel";
import { BranchPanel, type PanelScope } from "./BranchPanel";
import { useBranchActions } from "./branchActions";
import { ChatComposer } from "./ChatComposer";
import { ChatSheet, SettledChat } from "./ChatSheet";
import { branchNames } from "./NewChatView";
import { laneColor, Rails, TIP_X } from "./Rails";
import { Ruler } from "./Ruler";
import { TimelineBar } from "./TimelineBar";
import { inView, useTimeline } from "./useTimeline";

/** Which branch the composer is open on; bump `nonce` to re-focus it. */
export type ComposerState = { branch: string; nonce: number };

/** Below this there is no room for the message bar on the canvas; the New chat page opens instead. */
const COMPOSER_MIN_VIEW = 700;

const coarsePointer = () => window.matchMedia("(pointer: coarse)").matches;
const isTyping = (t: EventTarget | null) => !!(t as Element | null)?.closest?.("input,textarea,select,[contenteditable=true],[role=dialog],[role=menu],[role=listbox]");
const sameHit = (a: Hit | null, b: Hit | null) => a?.lane === b?.lane && a?.chat === b?.chat;

export function BranchGraph({
  project,
  graph,
  nodes,
  hideSettled = false,
  composer: controlled,
  onComposerChange,
  branch,
  panel = false,
  onPanelChange,
  className,
}: {
  project: Project;
  graph: Graph;
  nodes: Node[];
  hideSettled?: boolean;
  /** Controlled composer state (omit to let the graph manage it). */
  composer?: ComposerState | null;
  onComposerChange?: (c: ComposerState | null) => void;
  /** Branch to open at, from the URL. */
  branch?: string;
  /** All branches panel. */
  panel?: boolean;
  onPanelChange?: (open: boolean) => void;
  className?: string;
}) {
  const [inner, setInner] = useState<ComposerState | null>(null);
  const composer = controlled !== undefined ? controlled : inner;
  const setComposer = (c: ComposerState | null) => (onComposerChange ? onComposerChange(c) : setInner(c));
  const composing = composer?.branch ?? null;
  const [fork, setFork] = useState<string | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [hover, setHover] = useState<Hit | null>(null);
  /** The chat the arrow keys are at, on the selected branch (or the spine). */
  const [cursor, setCursor] = useState<{ branch: string; chat: string | null } | null>(null);
  const [scope, setScope] = useState<PanelScope | null>(null);
  const { settled, settle, unsettle } = useSettled();
  const now = useMinute();
  const coarse = useMemo(coarsePointer, []);

  // --- layout -------------------------------------------------------------------------------
  const tracks = useRef<Map<string, number>>(new Map());
  const model = useMemo(
    () =>
      buildModel(graph, {
        defaultBranch: project.default_branch,
        settled,
        hideSettled,
        pinned: new Set([selected, composing].filter((b): b is string => !!b)),
        composing,
        previous: tracks.current,
        now,
      }),
    [graph, project.default_branch, settled, hideSettled, selected, composing, now],
  );
  useEffect(() => {
    tracks.current = new Map(model.lanes.map((l) => [l.lane.branch, l.track]));
  }, [model]);

  const onTap = (x: number, y: number, e: { ctrlKey: boolean; metaKey: boolean }) => {
    setCursor(null);
    const hit = hitTest(layout, x, y);
    if (!hit) return setSelected(null);
    const chat = hit.chat === null ? null : layout.chats[hit.chat].block.id;
    if (chat && (e.ctrlKey || e.metaKey)) window.open(href({ name: "block", blockId: chat, tab: "session" }));
    else if (chat) navigate({ name: "block", blockId: chat, tab: "session" });
    else setSelected(hit.lane === 0 ? null : layout.lanes[hit.lane].lane.branch);
  };
  const { scrollerRef, view, layout, dragging, atNow, fit, zoomBy, zoomTo, zoomStart, zoomAll, toNow, scrollToX, reveal, toCanvas, panHandlers } = useTimeline(model, {
    project: project.id,
    composing,
    coarse,
    onTap,
  });
  const ticks = useMemo(() => dayTicks(layout), [layout]);

  // --- selection ----------------------------------------------------------------------------
  const pending = useRef<string | null>(branch ?? null);
  const show = useCallback((b: string) => {
    pending.current = b;
    setSelected(b);
    setCursor(null);
  }, []);
  useEffect(() => {
    if (branch) show(branch);
  }, [branch, show]);
  useEffect(() => {
    const i = pending.current === null ? undefined : layout.model.byBranch.get(pending.current);
    if (i === undefined || !view.width) return;
    const l = layout.lanes[i];
    pending.current = null;
    if (l.state === "current" || l.state === "spine") toNow();
    else scrollToX((l.spanStart + l.spanEnd) / 2);
    const el = scrollerRef.current!;
    if (l.top < el.scrollTop || l.bottom > el.scrollTop + el.clientHeight - 60) el.scrollTop = Math.max(0, l.top - el.clientHeight / 3);
  });
  const family = useMemo(() => {
    const i = selected === null ? undefined : model.byBranch.get(selected);
    if (!i) return null;
    const own = model.lanes[i];
    const out = new Set([i, own.parent ?? 0, own.mergeTo ?? 0]);
    for (const l of model.lanes) if (l.parent === i || l.mergeTo === i) out.add(l.index);
    return out;
  }, [model, selected]);

  const cursorHit = useMemo((): Hit | null => {
    const lane = cursor ? model.byBranch.get(cursor.branch) : undefined;
    if (!cursor || lane === undefined) return null;
    const chat = model.lanes[lane].chats.find((i) => model.chats[i].block.id === cursor.chat);
    return { lane, chat: chat ?? null };
  }, [cursor, model]);

  // --- pointer ------------------------------------------------------------------------------
  const onHover = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (e.pointerType !== "mouse" || e.buttons) return;
    const label = (e.target as Element).closest("[data-lane]")?.getAttribute("data-lane");
    const hit = label != null ? { lane: Number(label), chat: null } : (e.target as Element).closest("[data-composer]") ? null : hitTest(layout, ...toCanvas(e));
    if (!sameHit(hit, hover)) setHover(hit);
  };
  const onDouble = (e: React.MouseEvent) => {
    const hit = (e.target as Element).closest("a,button,[data-no-pan]") ? null : hitTest(layout, ...toCanvas(e));
    if (!hit || hit.lane === 0) return;
    const l = layout.lanes[hit.lane];
    zoomTo(l.spanStart, l.spanEnd);
  };

  // --- keyboard -----------------------------------------------------------------------------
  const keys = useRef<(e: globalThis.KeyboardEvent) => void>(() => {});
  useEffect(() => {
    keys.current = (e) => {
      if (e.ctrlKey || e.metaKey || e.altKey || isTyping(e.target)) return;
      if (e.key === "+" || e.key === "=") zoomBy(1.6);
      else if (e.key === "-" || e.key === "_") zoomBy(1 / 1.6);
      else if (e.key === "0") zoomStart();
      else if (e.key === "Escape" && (cursor || selected)) {
        setCursor(null);
        setSelected(null);
      }
      else return;
      e.preventDefault();
    };
  });
  useEffect(() => {
    const on = (e: globalThis.KeyboardEvent) => keys.current(e);
    window.addEventListener("keydown", on);
    return () => window.removeEventListener("keydown", on);
  }, []);
  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.target !== e.currentTarget || e.ctrlKey || e.metaKey || e.altKey) return;
    const el = e.currentTarget;
    const arrow = ({ ArrowUp: "up", ArrowDown: "down", ArrowLeft: "left", ArrowRight: "right" } as const)[e.key];
    if (arrow && !e.shiftKey) {
      e.preventDefault();
      const next = neighbour(layout, cursorHit, arrow, { left: view.left, right: view.left + (view.width || layout.width) });
      if (!next) return;
      const l = layout.lanes[next.lane];
      const c = next.chat === null ? null : layout.chats[next.chat];
      setHover(null); // a resting mouse doesn't count until it moves again
      setCursor({ branch: l.lane.branch, chat: c?.block.id ?? null });
      if (c) reveal({ left: c.x, right: Math.min(c.x + c.w, c.x + 240), top: Math.min(l.top, c.y - 60), bottom: c.y + 30 });
      else reveal({ left: view.left + 24, right: view.left + 25, top: l.top, bottom: l.bottom });
      return;
    }
    if (e.key === "Enter" && cursor && cursorHit) {
      e.preventDefault();
      if (cursor.chat) navigate({ name: "block", blockId: cursor.chat, tab: "session" });
      else if (!isDeleted(layout.lanes[cursorHit.lane].lane)) newChat(cursor.branch);
      return;
    }
    const step = { ArrowLeft: -120, ArrowRight: 120, PageUp: -el.clientWidth * 0.8, PageDown: el.clientWidth * 0.8 }[e.key];
    if (e.key === "End") toNow();
    else if (e.key === "Home") scrollToX(0);
    else if (step) scrollToX(view.left + view.width / 2 + step);
    else return;
    e.preventDefault();
  };

  // --- actions ------------------------------------------------------------------------------
  const newChat = (b: string) => {
    if (view.width && view.width < COMPOSER_MIN_VIEW) navigate({ name: "new-chat", projectId: project.id, branch: b });
    else setComposer({ branch: b, nonce: (composer?.nonce ?? 0) + 1 });
  };
  // An open message bar moves along to the new branch, with what was typed in it.
  const onCreated = (b: string) => {
    show(b);
    if (composer) setComposer({ branch: b, nonce: composer.nonce + 1 });
  };
  const { actions, dialogs } = useBranchActions({ project, graph, nodes, onNewChat: newChat, onCreated });
  const branches = useMemo(() => branchNames(graph), [graph]);
  const onSelect = useCallback((lane: number) => {
    const b = model.lanes[lane].lane.branch;
    setCursor(null);
    setSelected((s) => (s === b || lane === 0 ? null : b));
  }, [model]);
  const openMark = (m: MarkLayout) => {
    if (m.lanes.length === 1) return show(m.lanes[0].branch);
    setScope({
      branches: m.lanes.map((l) => l.branch),
      label: `${m.lanes.length} quiet branches, last touched ${dayLabel(m.from, m.to, now).replace(/^(Today|Yesterday)$/, (s) => s.toLowerCase())}`,
    });
    onPanelChange?.(true);
  };

  // --- composer -------------------------------------------------------------------------------
  const anchor = composing === null ? undefined : layout.lanes[layout.model.byBranch.get(composing) ?? 0];
  const composerW = Math.min(COMPOSER_W, (view.width || COMPOSER_W + 40) - 40);
  const composerX = layout.nowX + TIP_X + 44;
  const width = Math.max(layout.width, anchor ? composerX + composerW + 24 : 0);
  const height = Math.max(layout.bottom + 16, anchor ? anchor.top + COMPOSER_H + 24 : 0);

  // --- what is near the view ------------------------------------------------------------------
  const nearY = useCallback((top: number, bottom: number) => !view.height || (bottom > view.top - 160 && top < view.top + view.height + 160), [view]);
  const tagPlaces = useMemo(() => placeTags(layout, graph.tags ?? []), [layout, graph.tags]);
  const drawn = useMemo(
    () =>
      layout.lanes.filter((l) => {
        const ends = [l.parent, l.mergeTo].flatMap((i) => (i === null ? [] : [layout.lanes[i].railY]));
        return inView({ left: l.spanStart - layout.forkW, right: Math.max(l.spanEnd + layout.forkW, Math.min(l.free, l.spanStart + 240)) }, view) && nearY(Math.min(l.top, ...ends), Math.max(l.bottom, ...ends));
      }),
    [layout, view, nearY],
  );
  const marks = layout.chatH < 20;
  // Far out, names stand at the end of the line: behind the +, or on a phone above the rail just before it.
  const behind = layout.width - layout.nowX - TIP_X - 48;
  const terminus = behind > 90 ? { x: layout.nowX + TIP_X + 44, width: behind, above: false } : { x: layout.nowX + TIP_X - 8 - TERMINUS_W, width: TERMINUS_W, above: true };
  const lit = hover?.lane ?? cursorHit?.lane ?? null;
  const on = (c: number) => cursorHit?.chat === c;

  return (
    <div className={cx("flex min-h-0", className)} data-testid="branch-graph">
      <div className="relative flex min-h-0 min-w-0 flex-1 flex-col">
        <div
          ref={scrollerRef}
          role="region"
          aria-label="Branch timeline"
          tabIndex={0}
          className={cx(
            "min-h-0 flex-1 touch-pan-x touch-pan-y overflow-auto overscroll-contain focus-visible:shadow-none",
            dragging ? "cursor-grabbing select-none" : hover ? "cursor-pointer" : "cursor-grab",
          )}
          {...panHandlers}
          onPointerMove={(e) => {
            panHandlers.onPointerMove(e);
            onHover(e);
          }}
          onPointerLeave={() => setHover(null)}
          onDoubleClick={onDouble}
          onKeyDown={onKeyDown}
        >
          <div className="relative flex min-h-full flex-col" style={{ width, minWidth: "100%" }}>
            <Ruler layout={layout} ticks={ticks} view={view} />
            <div className="relative flex-1" style={{ minHeight: height }}>
              <Rails
                layout={layout}
                drawn={drawn}
                ticks={ticks}
                view={view}
                lit={lit}
                family={family}
                height={height}
                composer={anchor ? { lane: anchor, x: composerX, fork: !!fork?.trim() && !branches.includes(fork) } : null}
              />

              {layout.marks.map((m) => (inView({ left: m.x, right: m.x }, view) ? <Mark key={m.lanes[0].branch} mark={m} now={now} onOpen={() => openMark(m)} /> : null))}

              {tagPlaces.map((t) =>
                inView({ left: t.x, right: t.x }, view) ? (
                  <span
                    key={t.name}
                    data-testid="tag"
                    className="pointer-events-none absolute z-10 -translate-x-1/2 font-mono text-2xs leading-none whitespace-nowrap text-faint"
                    style={{ left: t.x, top: t.y + layout.chatH / 2 + 3 }}
                  >
                    {t.name}
                  </span>
                ) : null,
              )}

              {drawn.map((l) => {
                if (!nearY(l.top, l.bottom)) return null;
                const goesOn = l.state === "spine" || l.state === "current";
                // Names may go on above the +, except where that needs the height for fingers.
                const limit = layout.nowX + (coarse ? TIP_X - 12 : NOW_COLUMN - 4);
                const right = Math.min(l.free, limit, goesOn ? limit : Math.max(l.spanEnd, l.spanStart + 320));
                const seen = view.width || 4000;
                return (
                  <BranchLabel
                    key={l.lane.branch}
                    project={project}
                    lane={l}
                    nameH={layout.nameH}
                    right={right}
                    end={marks && goesOn ? terminus : null}
                    maxRoom={goesOn ? Math.min(seen - 16, Math.max(120, right - (width - seen) - 14)) : seen - 16}
                    nodes={nodes}
                    lit={lit === l.index}
                    selected={selected === l.lane.branch}
                    actions={actions}
                    onSelect={onSelect}
                  />
                );
              })}

              {drawn.flatMap((l) =>
                l.chats.map((i) => {
                  const c = layout.chats[i];
                  if (!c.sheet || !inView({ left: c.x, right: c.x + c.w }, view) || !nearY(c.y - 20, c.y + 20)) {
                    return on(i) ? <span key={c.block.id} className="absolute z-20 outline-2 outline-fg" style={{ left: c.x - 3, width: c.w + 6, top: c.y - layout.chatH / 2 - 3, height: layout.chatH + 6 }} /> : null;
                  }
                  return c.settled && !c.live ? (
                    <SettledChat key={c.block.id} chat={c} focused={on(i)} onUnsettle={unsettle} />
                  ) : (
                    <ChatSheet
                      key={c.block.id}
                      chat={c}
                      height={layout.chatH}
                      now={now}
                      focused={on(i)}
                      dim={!!family && !family.has(l.index)}
                      viewWidth={view.width}
                      onSettle={settle}
                    />
                  );
                }),
              )}

              {drawn.map((l) =>
                l.state === "current" || l.state === "spine" ? (
                  <Tip
                    key={l.lane.branch}
                    lane={l}
                    x={layout.nowX + TIP_X}
                    lit={lit === l.index}
                    marks={marks}
                    coarse={coarse}
                    active={composing === l.lane.branch}
                    target={actions.mergeTarget(l.lane)}
                    onMerge={actions.merge}
                    onClick={() => (composing === l.lane.branch ? setComposer(null) : newChat(l.lane.branch))}
                  />
                ) : null,
              )}

              {anchor ? (
                <div data-no-pan className="absolute z-30" style={{ left: composerX, top: anchor.top, width: composerW, height: COMPOSER_H }}>
                  <ChatComposer
                    variant="inline"
                    project={project}
                    branch={anchor.lane.branch}
                    branches={branches}
                    nodes={nodes}
                    color={laneColor(anchor)}
                    focusKey={composer?.nonce}
                    onForkChange={setFork}
                    onClose={() => setComposer(null)}
                    className="shadow-pop"
                  />
                </div>
              ) : null}
            </div>
          </div>
        </div>

        <TimelineBar
          layout={layout}
          view={view}
          fit={fit}
          hit={hover ?? cursorHit}
          nodes={nodes}
          now={now}
          onJump={(x) => scrollerRef.current && (scrollerRef.current.scrollLeft = x - view.width / 2)}
          onZoom={zoomBy}
          onAll={zoomAll}
          onStart={zoomStart}
        />

        {!atNow ? (
          <button
            type="button"
            onClick={toNow}
            className="absolute right-4 bottom-13 z-40 inline-flex h-8 animate-pop-in items-center gap-1.5 rounded-md bg-overlay px-3 text-xs font-medium text-fg shadow-pop transition-colors hover:bg-hover pointer-coarse:h-10"
          >
            Now
            <IconArrowRight size={13} />
          </button>
        ) : null}
      </div>

      {panel ? (
        <div className="max-lg:absolute max-lg:inset-0 max-lg:z-50 lg:w-[380px] lg:shrink-0 lg:border-l lg:border-line">
          <BranchPanel
            project={project}
            graph={graph}
            actions={actions}
            scope={scope}
            selected={selected}
            onScope={setScope}
            onShow={(b) => {
              show(b);
              if (window.matchMedia("(max-width: 1023px)").matches) onPanelChange?.(false);
            }}
            onClose={() => {
              setScope(null);
              onPanelChange?.(false);
            }}
          />
        </div>
      ) : null}
      {dialogs}
    </div>
  );
}

/** The current time, once a minute: branches age and the ruler moves on while the page stays open. */
function useMinute(): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const t = setInterval(() => setNow(Date.now()), 60_000);
    return () => clearInterval(t);
  }, []);
  return now;
}

/** Quiet branches that share a moment. */
function Mark({ mark: m, now, onOpen }: { mark: MarkLayout; now: number; onOpen: () => void }) {
  const n = m.lanes.length;
  const when = dayLabel(m.from, m.to, now);
  const label = n === 1 ? `${m.lanes[0].branch}, last touched ${when}` : `${n} quiet branches, last touched ${when}`;
  return (
    <div className="absolute z-20 flex w-0 justify-center" style={{ left: m.x, top: TOP_PAD - 6 }}>
      <button
        type="button"
        data-testid="mark"
        aria-label={label}
        title={n === 1 ? label : `${label}\n${m.lanes.slice(0, 6).map((l) => l.branch).join("\n")}${n > 6 ? `\nand ${n - 6} more` : ""}`}
        onClick={onOpen}
        className="grid h-7 min-w-6 shrink-0 place-items-center text-2xs text-muted tabular-nums transition-colors hover:text-fg"
        style={{ maxHeight: MARK_BAND }}
      >
        <span className={cx("grid place-items-center rounded-sm bg-bg border border-ghost", n === 1 ? "size-2" : "h-4 min-w-4 px-1")}>{n === 1 ? null : n}</span>
      </button>
    </div>
  );
}

/** Where the branch is now, and how to go on from there. Dashed when there is uncommitted work. */
function Tip({
  lane: l,
  x,
  lit,
  marks,
  coarse,
  active,
  target,
  onMerge,
  onClick,
}: {
  lane: LaneLayout;
  x: number;
  lit: boolean;
  /** Chats are only marks at this zoom, so the branch itself says what is going on. */
  marks: boolean;
  coarse: boolean;
  active: boolean;
  target: string | null;
  onMerge: (head: string, base: string) => void;
  onClick: () => void;
}) {
  const { lane } = l;
  const dirty = !!lane.dirty?.files;
  const color = dirty ? "var(--color-warn)" : laneColor(l);
  const live = marks ? (lane.blocks.find((b) => b.status === "needs_approval") ?? lane.blocks.find((b) => b.status === "running")) : undefined;
  return (
    <div data-lane={l.index} data-no-pan className="group/tip absolute z-20 flex h-0 items-center" style={{ left: x - 5, top: l.railY, width: NOW_COLUMN - TIP_X + 5 }}>
      <button
        type="button"
        aria-label={`New chat on ${lane.branch}`}
        title={`New chat on ${lane.branch}`}
        aria-expanded={active}
        onClick={onClick}
        className={cx("grid shrink-0 place-items-center rounded-md", coarse ? "size-10" : "size-7")}
        style={{ color }}
      >
        <span
          className={cx("grid size-[18px] place-items-center border-2 transition-colors duration-100", dirty && "border-dashed", active ? "" : "bg-bg group-hover/tip:bg-hover")}
          style={{ borderColor: color, background: active ? color : undefined, color: active ? "var(--color-bg)" : undefined }}
        >
          <IconPlus size={11} />
        </span>
      </button>
      {live ? <StatusMark status={live.status} className="mx-1" /> : null}
      {target && !coarse && !marks ? (
        <IconButton
          label={`Merge ${lane.branch} into ${target}`}
          title={`Merge into ${target}`}
          tooltip={false}
          onClick={() => onMerge(lane.branch, target)}
          className={cx("focus-visible:opacity-100 group-hover/tip:opacity-100", lit ? "opacity-100" : "opacity-0")}
        >
          <IconMerge size={14} />
        </IconButton>
      ) : null}
    </div>
  );
}
