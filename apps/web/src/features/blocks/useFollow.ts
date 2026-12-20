// The conversation's scroll: follows its end while the user is there, holds still when they are not. The rules are in
// `lib/follow.ts` (pure, tested); this is the glue to the scroller.
//
// - Growth is seen by a ResizeObserver, whose callback runs after layout and before paint: the end is put back in view
//   (or what is read kept in place) in the same frame, so nothing jumps. Nothing is written per chunk or per render.
// - Only `scrollTop` is written (AGENTS.md: `scrollIntoView` moves every ancestor too), never smoothly.
// - The browser's own scroll anchoring is off (`overflow-anchor: none` on the scroller): WebKit, which the desktop app
//   runs on, has none, and two anchors chosen differently would undo each other. We keep our own: the deepest element at
//   the view's top edge, and where it was.
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";
import { hold, intendUp, jump, keep, resized, scrolled, showJump, start, UP_KEYS, type Follow, type Metrics } from "../../lib/follow";

type Anchor = { el: Element; at: number };

export function useFollow(view: RefObject<HTMLDivElement | null>, content: RefObject<HTMLElement | null>, key: string) {
  const s = useRef<Follow>(start());
  const anchor = useRef<Anchor | null>(null);
  const height = useRef(0);
  const [jumpShown, setJump] = useState(false);

  const metrics = (el: HTMLElement): Metrics => ({ top: el.scrollTop, height: el.scrollHeight, client: el.clientHeight });
  const write = (el: HTMLElement, to: number | null) => {
    if (to !== null) el.scrollTop = to;
  };
  /** What is read now: the deepest element under the view's top edge (a paragraph rather than the whole reply). */
  const mark = (el: HTMLElement) => {
    if (s.current.following || !content.current) return void (anchor.current = null);
    const edge = el.getBoundingClientRect().top;
    let at: Element | null = firstBelow(content.current, edge);
    let found: Element | null = null;
    for (let depth = 0; at && depth < 8; depth++) {
      found = at;
      at = firstBelow(at, edge);
    }
    anchor.current = found ? { el: found, at: found.getBoundingClientRect().top - edge } : null;
  };
  const update = (el: HTMLElement, next: Follow) => {
    s.current = next;
    setJump(showJump(next, metrics(el)));
  };

  // A new chat starts at its end.
  useLayoutEffect(() => {
    const el = view.current;
    if (!el) return;
    anchor.current = null;
    el.scrollTop = el.scrollHeight;
    update(el, { ...start(), top: el.scrollTop, wrote: el.scrollTop });
  }, [key]);

  useEffect(() => {
    const el = view.current;
    const inner = content.current;
    if (!el || !inner) return;
    height.current = el.scrollHeight;

    const onResize = () => {
      const m = metrics(el);
      const grew = m.height > height.current + 0.5;
      height.current = m.height;
      if (s.current.following) {
        const r = resized(s.current, m, grew);
        write(el, r.to);
        update(el, r.next);
        return;
      }
      const a = anchor.current;
      const after = a && a.el.isConnected ? a.el.getBoundingClientRect().top - el.getBoundingClientRect().top : null;
      const k = keep(s.current, m, a?.at ?? null, after);
      write(el, k.to);
      const r = resized(k.next, metrics(el), grew);
      write(el, r.to);
      update(el, r.next);
      mark(el);
    };
    const ro = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(onResize);
    ro?.observe(el);
    ro?.observe(inner);

    const onScroll = () => {
      update(el, scrolled(s.current, metrics(el)));
      mark(el);
    };
    const up = () => {
      update(el, intendUp(s.current, metrics(el)));
      mark(el);
    };
    const onWheel = (e: WheelEvent) => {
      if (e.deltaY < 0 && !innerScroll(e.target, el, -1)) up();
    };
    const onKey = (e: KeyboardEvent) => {
      if (typing(e.target)) return;
      if (UP_KEYS.has(e.key) || (e.key === " " && e.shiftKey)) up();
    };
    let touchY: number | null = null;
    const onTouchStart = (e: TouchEvent) => (touchY = e.touches[0]?.clientY ?? null);
    const onTouchMove = (e: TouchEvent) => {
      const y = e.touches[0]?.clientY;
      if (y === undefined || touchY === null) return;
      // The finger pulls the page down: the view goes up.
      if (y > touchY + 2 && !innerScroll(e.target, el, -1)) up();
      touchY = y;
    };
    // The scrollbar is part of the scroller and outside its client box.
    const onPointerDown = (e: PointerEvent) => {
      if (e.target === el && e.offsetX >= el.clientWidth) update(el, hold(s.current, true, metrics(el)));
    };
    const onPointerUp = () => {
      if (s.current.held) update(el, hold(s.current, false, metrics(el)));
    };
    // Opening a tool call (anything with `aria-expanded`) at the end must not scroll it away: what was pressed stays put.
    const onOpen = (e: Event) => {
      const t = (e.target as Element | null)?.closest?.("[aria-expanded]");
      if (!t || !inner.contains(t)) return;
      const top = el.getBoundingClientRect().top;
      const at = t.getBoundingClientRect().top - top;
      if (at < 0) return;
      if (s.current.following) s.current = { ...s.current, following: false };
      anchor.current = { el: t, at };
    };

    el.addEventListener("scroll", onScroll, { passive: true });
    el.addEventListener("wheel", onWheel, { passive: true });
    el.addEventListener("keydown", onKey);
    el.addEventListener("touchstart", onTouchStart, { passive: true });
    el.addEventListener("touchmove", onTouchMove, { passive: true });
    el.addEventListener("pointerdown", onPointerDown);
    inner.addEventListener("click", onOpen, { capture: true });
    window.addEventListener("pointerup", onPointerUp);
    window.addEventListener("pointercancel", onPointerUp);
    return () => {
      ro?.disconnect();
      el.removeEventListener("scroll", onScroll);
      el.removeEventListener("wheel", onWheel);
      el.removeEventListener("keydown", onKey);
      el.removeEventListener("touchstart", onTouchStart);
      el.removeEventListener("touchmove", onTouchMove);
      el.removeEventListener("pointerdown", onPointerDown);
      inner.removeEventListener("click", onOpen, { capture: true });
      window.removeEventListener("pointerup", onPointerUp);
      window.removeEventListener("pointercancel", onPointerUp);
    };
  }, []);

  /** Back to the end, following. */
  const toEnd = useCallback(() => {
    const el = view.current;
    if (!el) return;
    const j = jump(s.current, metrics(el));
    write(el, j.to);
    update(el, j.next);
  }, []);

  /** To an element (a pinned message), its top a little below the view's, no longer following. */
  const toElement = useCallback((target: HTMLElement) => {
    const el = view.current;
    if (!el) return;
    const margin = parseFloat(getComputedStyle(target).scrollMarginTop) || 0;
    const m = metrics(el);
    const to = Math.max(0, Math.min(m.height - m.client, m.top + target.getBoundingClientRect().top - el.getBoundingClientRect().top - margin));
    s.current = { ...s.current, following: false, wrote: to, top: to };
    el.scrollTop = to;
    update(el, s.current);
    mark(el);
  }, []);

  return { jumpShown, toEnd, toElement };
}

/** The first child of `parent` whose bottom is below `edge` (children are in order, top to bottom). */
function firstBelow(parent: Element, edge: number): Element | null {
  const kids = parent.children;
  let lo = 0;
  let hi = kids.length - 1;
  let found: Element | null = null;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    const r = kids[mid].getBoundingClientRect();
    if (r.bottom > edge + 0.5) {
      found = kids[mid];
      hi = mid - 1;
    } else lo = mid + 1;
  }
  // A child that holds no box (`display: contents`, a hidden one) has nothing to keep.
  return found && found.getBoundingClientRect().height > 0 ? found : null;
}

/** Inside a box that scrolls on its own in that direction (the thinking text, a long output): the chat doesn't move. */
function innerScroll(target: EventTarget | null, view: HTMLElement, dir: -1 | 1): boolean {
  for (let n = target as HTMLElement | null; n && n !== view; n = n.parentElement) {
    if (n.scrollHeight > n.clientHeight + 1) {
      const oy = getComputedStyle(n).overflowY;
      if ((oy === "auto" || oy === "scroll") && (dir < 0 ? n.scrollTop > 0 : n.scrollTop + n.clientHeight < n.scrollHeight - 1)) return true;
    }
  }
  return false;
}

const typing = (t: EventTarget | null) => t instanceof HTMLElement && (t.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(t.tagName));
