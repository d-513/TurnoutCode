// The project timeline. Read it from the right: every branch that is worked on ends at Now, with what can be
// done next in the column behind it. To the left is how it got there; scroll, drag or zoom to go back.
// Where things are is decided in lib/graph, moving through it in useTimeline.ts. The pointer only ever changes
// ink here: boxes move when the user scrolls, zooms or clicks, or when there is news.
import { useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent, type PointerEvent as ReactPointerEvent } from "react";
import type { BranchGraph as Graph, Node, Project } from "../../bindings";
import {
  buildModel,
  trackKey,
  dayLabel,
  dayTicks,
  hitMerge,
  hitTest,
  isDeleted,
  isMerged,
  MARK_BAND,
  neighbour,
  NOW_COLUMN,
  placeTags,
  splitBranches,
  TERMINUS_W,
  TOP_PAD,
  type ChatLayout,
  type Hit,
  type LaneLayout,
  type MarkLayout,
} from "../../lib/graph";
import { href, navigate } from "../../lib/router";
import { useSettled } from "../../store/settled";
import { cx, IconButton, PeekHints, type MenuItem } from "../../components/ui";
import { Popover } from "../../components/Popover";
import { IconArrowRight, IconChat, IconEdit, IconMerge, IconPin, IconPlus, IconSettle } from "../../components/icons";
import { SETTLE, UNSETTLE } from "../../components/Settle";
import { useHubLink } from "../../api/hub";
import { pinChat } from "../../store/app";
import { requestRename } from "../blocks/RenameChat";
import { StatusMark } from "../../components/status";
import { BranchLabel } from "./BranchLabel";
import { BranchPanel, type PanelScope } from "./BranchPanel";
import { useBranchActions } from "./branchActions";
import { ChatComposer } from "./ChatComposer";
import { ChatSheet, SettledChat } from "./ChatSheet";
import { CommitMarkButton, useLaneCommits } from "./CommitMarks";
import { Peek, type PeekBy, type PeekWhat } from "./Peek";
import { FloatingComposer } from "./FloatingComposer";
import { branchNames } from "./NewChatView";
import { laneColor, Rails, TIP_X } from "./Rails";
import { Ruler } from "./Ruler";
import { TimelineBar } from "./TimelineBar";
import { inView, useTimeline } from "./useTimeline";
import { BranchName } from "../../components/BranchName";

/** Which branch the composer is open on; bump `nonce` to re-focus it. */
export type ComposerState = { branch: string; nonce: number };

/** Below this there is no room for the message bar on the canvas; the New chat page opens instead. */
const COMPOSER_MIN_VIEW = 700;

const coarsePointer = () => window.matchMedia("(pointer: coarse)").matches;
const isTyping = (t: EventTarget | null) => !!(t as Element | null)?.closest?.("input,textarea,select,[contenteditable=true],[role=dialog],[role=menu],[role=listbox]");
const sameHit = (a: Hit | null, b: Hit | null) => a?.lane === b?.lane && a?.chat === b?.chat;
const samePeek = (a: PeekWhat | null, b: PeekWhat | null) => JSON.stringify(a) === JSON.stringify(b);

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
  /** Right-click or long-press on a chat: what can be done with it without hovering. */
  const hubOffline = useHubLink().state === "offline";
  const [chatMenu, setChatMenu] = useState<{ chat: string; x: number; y: number } | null>(null);
  const menuAnchor = useRef<HTMLSpanElement>(null);
  const [scope, setScope] = useState<PanelScope | null>(null);
  const { settled, settle, unsettle, toggle } = useSettled();
  const now = useMinute();
  const coarse = useMemo(coarsePointer, []);

  // --- layout -------------------------------------------------------------------------------
  const tracks = useRef<Map<string, number>>(new Map());
  const pinned = useMemo(() => new Set([selected, composing].filter((b): b is string => !!b)), [selected, composing]);
  const shown = useMemo(() => splitBranches(graph.lanes, { defaultBranch: project.default_branch, pinned, now }).shown, [graph, project.default_branch, pinned, now]);
  const commits = useLaneCommits(project.id, shown);
  const model = useMemo(
    () =>
      buildModel(graph, {
        defaultBranch: project.default_branch,
        settled,
        hideSettled,
        pinned,
        composing,
        previous: tracks.current,
        now,
        commits,
      }),
    [graph, project.default_branch, settled, hideSettled, pinned, composing, now, commits],
  );
  useEffect(() => {
    tracks.current = new Map(model.lanes.map((l) => [trackKey(l), l.track]));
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
    const out = new Set([i, own.parent ?? 0]);
    for (const l of model.lanes) if (l.parent === i) out.add(l.index);
    for (const g of model.merges) {
      if (g.lane === i) out.add(g.to);
      if (g.to === i) out.add(g.lane);
    }
    return out;
  }, [model, selected]);

  const cursorHit = useMemo((): Hit | null => {
    const lane = cursor ? model.byBranch.get(cursor.branch) : undefined;
    if (!cursor || lane === undefined) return null;
    const chat = model.lanes[lane].chats.find((i) => model.chats[i].block.id === cursor.chat);
    return { lane, chat: chat ?? null };
  }, [cursor, model]);

  // --- pointer ------------------------------------------------------------------------------
  const canvasRef = useRef<HTMLDivElement>(null);
  /** What the read-out says, from the pointer and from the keyboard's focus. */
  const [pointed, setPointed] = useState<PeekWhat | null>(null);
  const [focused, setFocused] = useState<PeekWhat | null>(null);
  /** A thing on the canvas that says what it is, or nothing. */
  const peekOf = (target: Element | null): PeekWhat | null => {
    const mark = target?.closest("[data-commit]")?.getAttribute("data-commit");
    if (mark != null && layout.commits[Number(mark)]) return { kind: "commit", mark: Number(mark) };
    const el = target?.closest<HTMLElement>("[data-peek]");
    const canvas = canvasRef.current;
    if (!el || !canvas) return null;
    const r = el.getBoundingClientRect();
    const c = canvas.getBoundingClientRect();
    return { kind: "text", text: el.dataset.peek ?? "", box: { x: r.left - c.left, y: r.top - c.top, w: r.width, h: r.height } };
  };
  const onHover = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (e.pointerType !== "mouse" || e.buttons) return;
    const target = e.target as Element;
    const label = target.closest("[data-lane]")?.getAttribute("data-lane");
    const peek = peekOf(target);
    const at = toCanvas(e);
    const hit =
      peek?.kind === "commit"
        ? { lane: layout.commits[peek.mark].lane, chat: null }
        : label != null
          ? { lane: Number(label), chat: null }
          : hitTest(layout, ...at);
    const merge = peek || hit?.chat != null ? null : hitMerge(layout, ...at);
    const next: PeekWhat | null = peek ?? (hit?.chat != null ? { kind: "chat", chat: hit.chat } : merge !== null ? { kind: "merge", merge } : null);
    if (!samePeek(next, pointed)) setPointed(next);
    if (!sameHit(hit, hover)) setHover(hit);
  };
  const onDouble = (e: React.MouseEvent) => {
    const hit = (e.target as Element).closest("a,button,[data-no-pan]") ? null : hitTest(layout, ...toCanvas(e));
    if (!hit || hit.lane === 0) return;
    const l = layout.lanes[hit.lane];
    zoomTo(l.spanStart, l.spanEnd);
  };

  // Dragging a branch's end onto another branch brings it in there (the same dialog as Bring together).
  // A mouse drags at once; a finger holds still for a moment first, so that swiping still scrolls.
  const [carry, setCarry] = useState<Carry | null>(null);
  const carrying = useRef<{ from: number; x0: number; id: number; x: number; y: number; moved: boolean; held: boolean; timer?: number } | null>(null);
  /** The click that ends a drag isn't one on the button it started from. */
  const carried = useRef(false);
  const laneAt = (x: number, y: number) => {
    const hit = hitTest(layout, x, y);
    return hit && hit.lane !== carrying.current?.from && !isDeleted(layout.lanes[hit.lane].lane) ? hit.lane : null;
  };
  const drop = () => {
    const c = carrying.current;
    if (c?.timer) clearTimeout(c.timer);
    carrying.current = null;
    setCarry(null);
  };
  const endDrag = (lane: number, x0: number) => ({
    onPointerDown: (e: ReactPointerEvent<HTMLElement>) => {
      if (e.button !== 0) return;
      const touch = e.pointerType !== "mouse";
      const c = { from: lane, x0, id: e.pointerId, x: e.clientX, y: e.clientY, moved: false, held: !touch, timer: undefined as number | undefined };
      carrying.current = c;
      e.currentTarget.setPointerCapture?.(e.pointerId);
      if (touch) {
        const [x, y] = toCanvas(e);
        c.timer = window.setTimeout(() => {
          c.held = c.moved = true;
          navigator.vibrate?.(10);
          setCarry({ from: lane, x0, x, y, over: null, touch: true });
        }, LONG_PRESS_MS);
      }
    },
    onPointerMove: (e: ReactPointerEvent<HTMLElement>) => {
      const c = carrying.current;
      if (!c || c.id !== e.pointerId) return;
      const far = Math.hypot(e.clientX - c.x, e.clientY - c.y) >= 6;
      if (!c.held) {
        if (far) drop(); // a swipe, not a hold
        return;
      }
      if (!c.moved && !far) return;
      c.moved = true;
      const [x, y] = toCanvas(e);
      setCarry({ from: c.from, x0: c.x0, x, y, over: laneAt(x, y), touch: e.pointerType !== "mouse" });
    },
    onPointerUp: (e: ReactPointerEvent<HTMLElement>) => {
      const c = carrying.current;
      if (!c || c.id !== e.pointerId) return;
      drop();
      if (!c.moved) return;
      carried.current = true;
      setTimeout(() => (carried.current = false));
      const over = laneAt(...toCanvas(e));
      if (over !== null) actions.merge([layout.lanes[c.from].lane.branch], layout.lanes[over].lane.branch);
    },
    onPointerCancel: drop,
    onClickCapture: (e: React.MouseEvent) => {
      if (carried.current) e.stopPropagation();
    },
    onContextMenu: (e: React.MouseEvent) => e.preventDefault(),
  });

  /** The menu of the chat at this point, if there is one there. */
  const menuAt = (e: { clientX: number; clientY: number; target: EventTarget | null }) => {
    const [x, y] = toCanvas(e);
    const drawnChat = (e.target as Element | null)?.closest?.("[data-chat]")?.getAttribute("data-chat");
    const i = drawnChat != null ? Number(drawnChat) : hitTest(layout, x, y)?.chat;
    if (i == null || !layout.chats[i]) return false;
    setChatMenu({ chat: layout.chats[i].block.id, x, y });
    return true;
  };
  // iOS has no right click for a finger (Android's long press is one): holding a chat still opens its menu there too.
  const hold = useLongPress((at) => {
    if (menuAt(at)) navigator.vibrate?.(10);
  });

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
    if ((e.key === "s" || e.key === "S") && !e.shiftKey && cursorHit?.chat != null) {
      const c = layout.chats[cursorHit.chat];
      if (c.live || c.sub) return;
      e.preventDefault();
      toggle(c.block.id);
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
  const width = layout.width;
  const height = layout.bottom + 16;
  // Opening it shows where it belongs: the branch's "+" at Now.
  useEffect(() => {
    if (anchor) reveal({ left: layout.nowX, right: layout.nowX + TIP_X + 24, top: anchor.top - 8, bottom: anchor.bottom + 8 });
  }, [composing, composer?.nonce]);
  const closeComposer = () => {
    const b = composing;
    setComposer(null);
    // Back to the "+" it came from, for the keyboard.
    requestAnimationFrame(() => scrollerRef.current?.querySelector<HTMLElement>(`[data-tip="${CSS.escape(b ?? "")}"] button`)?.focus());
  };

  // --- what is near the view ------------------------------------------------------------------
  const nearY = useCallback((top: number, bottom: number) => !view.height || (bottom > view.top - 160 && top < view.top + view.height + 160), [view]);
  const tagPlaces = useMemo(() => placeTags(layout, graph.tags ?? []), [layout, graph.tags]);
  const drawn = useMemo(
    () =>
      layout.lanes.filter((l) => {
        const ends = [l.parent, ...layout.merges.flatMap((g) => (g.from === l.index ? [g.to] : g.to === l.index ? [g.from] : []))].flatMap((i) => (i === null ? [] : [layout.lanes[i].railY]));
        return inView({ left: l.fork?.x ?? l.spanStart, right: Math.max(l.spanEnd + layout.forkW, Math.min(l.free, l.spanStart + 240)) }, view) && nearY(Math.min(l.top, ...ends), Math.max(l.bottom, ...ends));
      }),
    [layout, view, nearY],
  );
  const marks = layout.chatH < 20;
  // Far out, names stand at the end of the line: behind the +, or on a phone above the rail just before it.
  const behind = layout.width - layout.nowX - TIP_X - 48;
  const terminus = behind > 90 ? { x: layout.nowX + TIP_X + 44, width: behind, above: false } : { x: layout.nowX + TIP_X - 8 - TERMINUS_W, width: TERMINUS_W, above: true };
  const lit = carry ? carry.over : (hover?.lane ?? cursorHit?.lane ?? null);
  // The pointer first, then what has the focus, then the chat the arrow keys are at.
  const peek: { what: PeekWhat; by: PeekBy } | null = pointed
    ? { what: pointed, by: "pointer" }
    : focused
      ? { what: focused, by: "keys" }
      : cursorHit?.chat != null
        ? { what: { kind: "chat", chat: cursorHit.chat }, by: "keys" }
        : null;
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
            // Touch: holding a chat opens its menu, not iOS's link preview or a text selection.
            "min-h-0 flex-1 touch-pan-x touch-pan-y overflow-auto overscroll-contain focus-visible:shadow-none pointer-coarse:select-none pointer-coarse:[-webkit-touch-callout:none]",
            dragging ? "cursor-grabbing select-none" : hover ? "cursor-pointer" : "cursor-grab",
          )}
          {...panHandlers}
          onPointerDown={(e) => {
            panHandlers.onPointerDown(e);
            hold.onPointerDown(e);
          }}
          onPointerMove={(e) => {
            panHandlers.onPointerMove(e);
            hold.onPointerMove(e);
            onHover(e);
          }}
          onPointerUp={(e) => {
            panHandlers.onPointerUp(e);
            hold.cancel();
          }}
          onPointerCancel={(e) => {
            panHandlers.onPointerCancel(e);
            hold.cancel();
          }}
          onPointerLeave={() => {
            setHover(null);
            setPointed(null);
          }}
          // Only focus the keyboard moved: a click focuses a button too, and that read-out would stay behind.
          onFocus={(e) => setFocused(e.target === e.currentTarget || !e.target.matches(":focus-visible") ? null : peekOf(e.target))}
          onBlur={() => setFocused(null)}
          onDoubleClick={onDouble}
          onContextMenu={(e) => {
            hold.cancel();
            if (hold.held.current) return e.preventDefault(); // the long press has opened it already
            if (menuAt(e)) e.preventDefault();
          }}
          onClickCapture={hold.onClickCapture}
          onKeyDown={onKeyDown}
        >
          {/* Clipped: a name at the end of its line may not make the canvas wider than the layout says */}
          <div className="relative flex min-h-full flex-col overflow-x-clip" style={{ width, minWidth: "100%" }}>
            <Ruler layout={layout} ticks={ticks} view={view} />
            <PeekHints.Provider value={true}>
            <div ref={canvasRef} className="relative flex-1" style={{ minHeight: height }}>
              <Rails
                layout={layout}
                drawn={drawn}
                ticks={ticks}
                view={view}
                lit={lit}
                family={family}
                height={height}
                composer={anchor ? { lane: anchor, fork: !!fork?.trim() && !branches.includes(fork) } : null}
              />

              {layout.marks.map((m) => (inView({ left: m.x, right: m.x }, view) ? <Mark key={m.lanes[0].branch} mark={m} now={now} onOpen={() => openMark(m)} /> : null))}

              {tagPlaces.map((t) =>
                inView({ left: t.x, right: t.x }, view) ? (
                  <span
                    key={t.name}
                    data-testid="tag"
                    className="pointer-events-none absolute z-10 -translate-x-1/2 font-mono text-2xs leading-none whitespace-nowrap text-faint"
                    style={{ left: t.x, top: t.y + 2 }}
                  >
                    {t.name}
                  </span>
                ) : null,
              )}

              {layout.commits.map((m, i) => {
                const l = layout.lanes[m.lane];
                if (!inView({ left: m.x, right: m.x + m.w }, view, 40) || !nearY(m.y - 10, m.y + 10)) return null;
                return (
                  <CommitMarkButton
                    key={`${l.lane.branch} ${m.commits[0].sha}`}
                    mark={m}
                    index={i}
                    lane={l}
                    projectId={project.id}
                    now={now}
                    lit={lit === m.lane}
                    dim={!!family && !family.has(m.lane)}
                    coarse={coarse}
                    onZoom={(from, to) => zoomTo(from - 40, to + 40)}
                  />
                );
              })}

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
                    end={marks && goesOn ? (terminus.above ? aboveEnd(terminus, l.spanStart) : terminus) : null}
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
                    return on(i) ? <span key={c.block.id} className="absolute z-20 rounded-md outline-2 outline-fg" style={{ left: c.x - 3, width: c.w + 6, top: c.y - layout.chatH / 2 - 3, height: layout.chatH + 6 }} /> : null;
                  }
                  return c.compact ? (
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

              {chatMenu ? <ChatMenu offline={hubOffline} at={chatMenu} anchor={menuAnchor} isSettled={settled.has(chatMenu.chat)} chat={layout.chats.find((c) => c.block.id === chatMenu.chat)} onToggle={toggle} onClose={() => setChatMenu(null)} /> : null}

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
                    onMerge={(head, base) => actions.merge([head], base)}
                    drag={endDrag(l.index, layout.nowX + TIP_X)}
                    menu={actions.next(l.lane)}
                    onClose={() => setComposer(null)}
                  />
                ) : null,
              )}

              {drawn.map((l) =>
                l.state === "idle" && !isDeleted(l.lane) && !isMerged(l.lane) ? (
                  <EndHandle
                    key={l.lane.branch}
                    lane={l}
                    coarse={coarse}
                    drag={endDrag(l.index, l.spanEnd)}
                    onOpen={() => actions.merge([l.lane.branch], actions.mergeTarget(l.lane) ?? project.default_branch)}
                  />
                ) : null,
              )}

              {carry ? <Carried layout={layout} carry={carry} /> : null}

              {peek && !dragging && !carry ? <Peek layout={layout} what={peek.what} by={peek.by} view={view} now={now} /> : null}
            </div>
            </PeekHints.Provider>
          </div>
        </div>

        {anchor ? (
          <FloatingComposer scroller={scrollerRef} at={{ x: layout.nowX + TIP_X, y: anchor.railY }} onClose={closeComposer}>
            <ChatComposer
              variant="inline"
              project={project}
              branch={anchor.lane.branch}
              branches={branches}
              nodes={nodes}
              color={laneColor(anchor)}
              focusKey={composer?.nonce}
              onForkChange={setFork}
              onClose={closeComposer}
              className="shadow-pop"
            />
          </FloatingComposer>
        ) : null}

        <TimelineBar
          layout={layout}
          view={view}
          fit={fit}
          hit={hover ?? cursorHit}
          nodes={nodes}
          onJump={(x) => scrollerRef.current && (scrollerRef.current.scrollLeft = x - view.width / 2)}
          onZoom={zoomBy}
          onAll={zoomAll}
          onStart={zoomStart}
        />

        {!atNow ? (
          <button
            type="button"
            onClick={toNow}
            className="absolute right-4 bottom-13 z-40 inline-flex h-8 animate-pop-in items-center gap-1.5 rounded-full bg-overlay px-3.5 text-xs font-medium text-fg shadow-pop hover:bg-hover pointer-coarse:h-11"
          >
            Now
            <IconArrowRight size={13} />
          </button>
        ) : null}
      </div>

      {panel ? (
        <div className="max-lg:absolute max-lg:inset-0 max-lg:z-50 lg:w-[380px] lg:shrink-0 lg:border-l lg:border-line-soft">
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

/** A name above the end of its line never reaches back over the line before it on the same track. */
const aboveEnd = (t: { x: number; width: number; above: boolean }, start: number) => {
  const x = Math.max(t.x, start);
  return { ...t, x, width: t.x + t.width - x };
};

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
        data-peek={n === 1 ? `${label}\nClick to show it` : `${label}\n${m.lanes.slice(0, 6).map((l) => l.branch).join("\n")}${n > 6 ? `\nand ${n - 6} more` : ""}\nClick to list them`}
        onClick={onOpen}
        className="grid h-7 min-w-6 shrink-0 place-items-center text-2xs text-muted tabular-nums hover:text-fg"
        style={{ maxHeight: MARK_BAND }}
      >
        <span className={cx("grid place-items-center border bg-overlay shadow-sheet", n === 1 ? "size-2 rounded-[3px] border-ghost" : "h-4.5 min-w-4.5 rounded-md border-line-strong px-1.5")}>{n === 1 ? null : n}</span>
      </button>
    </div>
  );
}

/** Where the branch is now, and how to go on from there. Amber when there is uncommitted work. */
function Tip({
  lane: l,
  x,
  lit,
  marks,
  coarse,
  active,
  target,
  onMerge,
  menu,
  onClose,
  drag,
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
  /** How to go on from here (`BranchActions.next`). */
  menu: MenuItem[];
  /** Close the message bar that is open on this branch. */
  onClose: () => void;
  /** Pointer handlers that carry this end onto another branch. */
  drag: EndDrag;
}) {
  const [open, setOpen] = useState(false);
  const button = useRef<HTMLButtonElement>(null);
  const { lane } = l;
  const dirty = !!lane.dirty?.files;
  const color = dirty ? "var(--color-warn)" : laneColor(l);
  const live = marks ? (lane.blocks.find((b) => b.status === "needs_approval") ?? lane.blocks.find((b) => b.status === "running")) : undefined;
  return (
    <div data-lane={l.index} data-tip={lane.branch} data-no-pan className="group/tip absolute z-20 flex h-0 items-center" style={{ left: x - 5, top: l.railY, width: NOW_COLUMN - TIP_X + 5 }}>
      <button
        ref={button}
        type="button"
        aria-label={active ? `Close the message bar on ${lane.branch}` : `Go on with ${lane.branch}`}
        data-peek={active ? "Close the message bar (Esc)" : `Go on with ${lane.branch}: new chat, new branch, commit, merge\nDrag it onto another branch to bring ${lane.branch} in there`}
        aria-haspopup={active ? undefined : "menu"}
        aria-expanded={active || open}
        onClick={() => (active ? onClose() : setOpen((o) => !o))}
        {...drag}
        className={cx("grid shrink-0 touch-none place-items-center rounded-lg select-none", coarse ? "size-11" : "size-7")}
        style={{ color }}
      >
        <span
          className={cx("grid size-5 place-items-center rounded-[6px] border-[1.75px]", active ? "" : "bg-overlay shadow-sheet group-hover/tip:bg-hover")}
          style={{ borderColor: color, background: active ? color : undefined, color: active ? "var(--color-bg)" : undefined }}
        >
          <IconPlus size={11} />
        </span>
      </button>
      {open ? <TipMenu anchor={button} items={menu} label={`Go on with ${lane.branch}`} onClose={() => setOpen(false)} /> : null}
      {live ? <StatusMark status={live.status} className="mx-1" /> : null}
      {target && !coarse && !marks ? (
        <IconButton
          label={`Merge ${lane.branch} into ${target}`}
          data-peek={`Merge ${lane.branch} into ${target}`}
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

/** The end of a branch on its way to another one: a line from where it was to the pointer, and the
 *  branch it would go into, named where a finger doesn't hide it. */
function Carried({ layout, carry }: { layout: { lanes: LaneLayout[] }; carry: Carry }) {
  const from = layout.lanes[carry.from];
  const over = carry.over === null ? null : layout.lanes[carry.over];
  const y1 = over ? over.railY : carry.y;
  const left = Math.min(carry.x0, carry.x) - 6;
  const top = Math.min(from.railY, y1) - 6;
  const color = laneColor(from);
  return (
    <>
      <svg
        aria-hidden
        className="pointer-events-none absolute z-30 overflow-visible"
        style={{ left, top, width: Math.abs(carry.x - carry.x0) + 12, height: Math.abs(y1 - from.railY) + 12 }}
      >
        <line x1={carry.x0 - left} y1={from.railY - top} x2={carry.x - left} y2={y1 - top} stroke={color} strokeWidth={2} strokeLinecap="round" />
        {over ? <rect x={carry.x - left - 5} y={y1 - top - 5} width={10} height={10} rx={2.5} fill={laneColor(over)} /> : null}
      </svg>
      <div
        role="status"
        className="pointer-events-none absolute z-40 rounded-lg bg-overlay px-2.5 py-1.5 text-xs whitespace-nowrap text-fg shadow-pop"
        style={{ left: carry.x + 12, top: y1 - (carry.touch ? 64 : 34) }}
      >
        {over ? (
          <>
            Bring <BranchName inline name={from.lane.branch} color={laneColor(from)} /> into <BranchName inline name={over.lane.branch} color={laneColor(over)} />
          </>
        ) : (
          <span className="text-muted">Drop on a branch</span>
        )}
      </div>
    </>
  );
}

type Carry = { from: number; x0: number; x: number; y: number; over: number | null; touch: boolean };
/** Pointer handlers that carry a branch's end onto another branch. */
type EndDrag = Partial<Pick<React.DOMAttributes<HTMLElement>, "onPointerDown" | "onPointerMove" | "onPointerUp" | "onPointerCancel" | "onClickCapture" | "onContextMenu">>;
const LONG_PRESS_MS = 400;

/**
 * A finger held still on the canvas (not on an end being dragged or another control that takes the pointer).
 * `held` stays set until the click that ends the press, which then doesn't count.
 */
function useLongPress(fire: (at: { clientX: number; clientY: number; target: EventTarget | null }) => void) {
  const timer = useRef<number | undefined>(undefined);
  const start = useRef({ x: 0, y: 0 });
  const held = useRef(false);
  const run = useRef(fire);
  useEffect(() => {
    run.current = fire;
  });
  const cancel = () => window.clearTimeout(timer.current);
  useEffect(() => cancel, []);
  return {
    held,
    cancel,
    onPointerDown: (e: ReactPointerEvent<HTMLElement>) => {
      held.current = false;
      cancel();
      if (e.pointerType !== "touch" || (e.target as Element).closest("[data-no-pan]")) return;
      start.current = { x: e.clientX, y: e.clientY };
      const target = e.target;
      timer.current = window.setTimeout(() => {
        held.current = true;
        run.current({ clientX: start.current.x, clientY: start.current.y, target });
      }, LONG_PRESS_MS + 100);
    },
    onPointerMove: (e: ReactPointerEvent<HTMLElement>) => {
      if (Math.hypot(e.clientX - start.current.x, e.clientY - start.current.y) > 10) cancel();
    },
    onClickCapture: (e: React.MouseEvent) => {
      if (!held.current) return;
      held.current = false;
      e.preventDefault();
      e.stopPropagation();
    },
  };
}

/** The end of a branch that isn't worked on now: drag it onto another branch, or click to bring it into `target`. */
function EndHandle({ lane: l, coarse, drag, onOpen }: { lane: LaneLayout; coarse: boolean; drag: EndDrag; onOpen: () => void }) {
  const size = coarse ? 32 : 16;
  return (
    <button
      type="button"
      data-no-pan
      aria-label={`Bring ${l.lane.branch} into another branch`}
      data-peek={`Bring ${l.lane.branch} into another branch\nDrag this end onto it, or click`}
      onClick={onOpen}
      {...drag}
      className="group/end absolute z-20 grid cursor-grab touch-none place-items-center select-none"
      style={{ left: l.spanEnd - size / 2, top: l.railY - size / 2, width: size, height: size }}
    >
      <span className="size-2.5 rounded-[3px] border-[1.75px] bg-overlay opacity-0 transition-opacity group-hover/end:opacity-100 group-focus-visible/end:opacity-100" style={{ borderColor: laneColor(l) }} />
    </button>
  );
}

/** What a chat offers on the timeline without hovering: open it, settle it or bring it back. Not for what still works. */
function ChatMenu({ offline, at, anchor, chat, isSettled, onToggle, onClose }: { offline: boolean; at: { chat: string; x: number; y: number }; anchor: React.RefObject<HTMLSpanElement | null>; chat?: ChatLayout; isSettled: boolean; onToggle: (id: string) => void; onClose: () => void }) {
  if (!chat) return null;
  const pinned = chat.block.pinned_at != null;
  const items: MenuItem[] = [{ label: "Open chat", icon: <IconChat size={14} />, shortcut: "O", onSelect: () => navigate({ name: "block", blockId: at.chat, tab: "session" }) }];
  if (!chat.sub) {
    items.push({
      label: pinned ? "Unpin chat" : "Pin chat",
      icon: <IconPin size={14} fill={pinned ? "currentColor" : "none"} />,
      shortcut: "P",
      disabled: offline,
      onSelect: () => void pinChat(at.chat, !pinned).catch(() => {}),
    });
    items.push({ label: "Rename chat", icon: <IconEdit size={14} />, shortcut: "R", disabled: offline, onSelect: () => requestRename(at.chat) });
  }
  if (!chat.live && !chat.sub) items.push({ label: isSettled ? UNSETTLE : SETTLE, icon: <IconSettle size={14} />, shortcut: "S", onSelect: () => onToggle(at.chat) });
  return (
    <>
      <span ref={anchor} aria-hidden className="pointer-events-none absolute size-px" style={{ left: at.x, top: at.y }} />
      <TipMenu anchor={anchor} items={items} label={`${chat.block.title}`} onClose={onClose} />
    </>
  );
}

/** What the "+" offers. Arrow keys move, the letter of an item picks it, Esc closes (Popover). */
function TipMenu({ anchor, items, label, onClose }: { anchor: React.RefObject<HTMLElement | null>; items: MenuItem[]; label: string; onClose: () => void }) {
  const menu = useRef<HTMLDivElement>(null);
  useEffect(() => {
    menu.current?.querySelector<HTMLElement>('[role="menuitem"]:not(:disabled)')?.focus();
  }, []);
  const pick = (it: Exclude<MenuItem, "separator">) => {
    onClose();
    it.onSelect();
  };
  const onKey = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.key === "Tab") return onClose();
    const it = items.find((x): x is Exclude<MenuItem, "separator"> => x !== "separator" && !x.disabled && !!x.shortcut && x.shortcut.toLowerCase() === e.key.toLowerCase());
    if (it && !e.ctrlKey && !e.metaKey && !e.altKey) {
      e.preventDefault();
      return pick(it);
    }
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
    e.preventDefault();
    const els = [...(menu.current?.querySelectorAll<HTMLElement>('[role="menuitem"]:not(:disabled)') ?? [])];
    const i = els.indexOf(document.activeElement as HTMLElement);
    els[(i + (e.key === "ArrowDown" ? 1 : -1) + els.length) % els.length]?.focus();
  };
  return (
    <Popover anchor={anchor} onClose={onClose} className="min-w-52">
      <div ref={menu} role="menu" aria-label={label} onKeyDown={onKey}>
        {items.map((it, i) =>
          it === "separator" ? (
            <div key={i} className="my-1 border-t border-line-soft" />
          ) : (
            <button
              key={i}
              type="button"
              role="menuitem"
              disabled={it.disabled}
              onClick={() => pick(it)}
              className="flex h-8 w-full items-center gap-2 rounded-lg px-2.5 text-left text-sm text-fg outline-none hover:bg-fg/[0.06] focus-visible:bg-fg/[0.06] focus-visible:shadow-none disabled:opacity-40 pointer-coarse:h-11"
            >
              {it.icon ? <span className="text-muted">{it.icon}</span> : null}
              <span className="flex-1 truncate">{it.label}</span>
              {it.shortcut ? <span className="text-2xs text-faint pointer-coarse:hidden">{it.shortcut}</span> : null}
            </button>
          ),
        )}
      </div>
    </Popover>
  );
}
