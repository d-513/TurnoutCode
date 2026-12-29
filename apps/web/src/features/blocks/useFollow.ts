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
import { bottom, DOWN_KEYS, hold, intendDown, intendUp, jump, keep, NEAR, resized, scrolled, showJump, start, UP_KEYS, withWrite, type Follow, type Metrics } from "../../lib/follow";

type Anchor = { el: Element; at: number };
type PendingExpand = { el: Element; at: number; wasFollowing: boolean };

export function useFollow(view: RefObject<HTMLDivElement | null>, content: RefObject<HTMLElement | null>, key: string, followSignal = 0) {
  const s = useRef<Follow>(start());
  const anchor = useRef<Anchor | null>(null);
  const pendingExpand = useRef<PendingExpand | null>(null);
  const height = useRef(0);
  const scrolling = useRef(false);
  const [jumpShown, setJump] = useState(false);
  const jumpRef = useRef(false);

  /** Clamp `top` to `[0, bottom]` so macOS rubber-band overscroll never poisons `s.top` or looks like an upward scroll. */
  const metrics = (el: HTMLElement): Metrics => {
    const max = Math.max(0, el.scrollHeight - el.clientHeight);
    return { top: Math.max(0, Math.min(max, el.scrollTop)), height: el.scrollHeight, client: el.clientHeight };
  };
  /** Write `to` (if any) and read back the browser's actual clamped `scrollTop` so fractional-DPR clamping never looks
   *  like a user scroll up, and a no-op write never leaves a stale `wrote` behind. */
  const apply = (el: HTMLElement, r: { next: Follow; to: number | null }): Follow => {
    if (r.to === null) return r.next;
    const before = el.scrollTop;
    el.scrollTop = r.to;
    const actual = el.scrollTop;
    const moved = Math.abs(actual - before) > 0.01;
    return { ...r.next, top: actual, wrote: moved ? withWrite(s.current.wrote, actual) : s.current.wrote };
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
  const update = (el: HTMLElement, next: Follow, m?: Metrics) => {
    s.current = next;
    const show = showJump(next, m ?? metrics(el));
    if (show !== jumpRef.current) {
      jumpRef.current = show;
      setJump(show);
    }
  };

  // A new chat starts at its end. Also re-snap on the first animation frame in case container queries,
  // fonts, Composer autosize, or async panels settle after the synchronous mount layout pass.
  useLayoutEffect(() => {
    const el = view.current;
    if (!el) return;
    anchor.current = null;
    height.current = el.scrollHeight;
    update(el, apply(el, { next: start(), to: el.scrollHeight }));
    let raf = 0;
    if (typeof requestAnimationFrame === "function") {
      raf = requestAnimationFrame(() => {
        if (!s.current.following || s.current.held) return;
        const m = metrics(el);
        height.current = m.height;
        const r = resized(s.current, m, true);
        if (r.to !== null) update(el, apply(el, r));
      });
    }
    return () => {
      if (raf) cancelAnimationFrame(raf);
    };
  }, [key]);

  useEffect(() => {
    const el = view.current;
    const inner = content.current;
    if (!el || !inner) return;
    height.current = el.scrollHeight;

    const release = () => {
      if (s.current.held) update(el, hold(s.current, false, metrics(el)));
    };

    const onResize = () => {
      const m = metrics(el);
      const grew = m.height > height.current + 0.5;
      height.current = m.height;

      const exp = pendingExpand.current;
      if (exp) {
        pendingExpand.current = null;
        if (exp.wasFollowing && !s.current.held) {
          // Reveal the newly opened tool body toward the bottom without scrolling the clicked header off the top.
          const wantBottom = bottom(m);
          const btnTop = exp.el.isConnected ? exp.el.getBoundingClientRect().top - el.getBoundingClientRect().top : null;
          const maxForHeader = btnTop !== null ? m.top + Math.max(0, btnTop - 16) : wantBottom;
          const clamped = Math.min(wantBottom, maxForHeader);
          const remaining = wantBottom - clamped;
          if (remaining <= NEAR) {
            const next = apply(el, { next: { ...s.current, following: true, unseen: false }, to: wantBottom });
            update(el, next);
          } else {
            const next = apply(el, { next: { ...s.current, following: false, unseen: false }, to: clamped });
            update(el, next);
            anchor.current = exp.el.isConnected ? { el: exp.el, at: exp.el.getBoundingClientRect().top - el.getBoundingClientRect().top } : null;
          }
          return;
        }
        // User expanded a tool while already scrolled up: keep the button pinned and don't mark as `unseen`.
        const after = exp.el.isConnected ? exp.el.getBoundingClientRect().top - el.getBoundingClientRect().top : null;
        const afterKeep = apply(el, keep(s.current, m, exp.at, after));
        const r = resized(afterKeep, metrics(el), false);
        update(el, apply(el, r));
        mark(el);
        return;
      }

      if (s.current.following) {
        const r = resized(s.current, m, grew);
        update(el, apply(el, r), r.to === null ? m : undefined);
        return;
      }
      // Never write `scrollTop` or read layout geometry while the user is actively scrolling:
      // any programmatic `scrollTop` write immediately cancels Chromium/WebKit's compositor
      // smooth-scroll animation. Anchor compensation resumes once scrolling settles.
      if (scrolling.current) {
        const r = resized(s.current, m, grew);
        update(el, apply(el, r), r.to === null ? m : undefined);
        return;
      }
      const a = anchor.current;
      const after = a && a.el.isConnected ? a.el.getBoundingClientRect().top - el.getBoundingClientRect().top : null;
      const k = keep(s.current, m, a?.at ?? null, after);
      const afterKeep = apply(el, k);
      const mAfter = k.to === null ? m : metrics(el);
      const r = resized(afterKeep, mAfter, grew);
      update(el, apply(el, r), r.to === null ? mAfter : undefined);
      mark(el);
    };
    const ro = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(onResize);
    ro?.observe(el);
    ro?.observe(inner);

    let scrollIdle: ReturnType<typeof setTimeout> | undefined;
    const settleScroll = () => {
      if (scrollIdle !== undefined) {
        clearTimeout(scrollIdle);
        scrollIdle = undefined;
      }
      if (!scrolling.current) return;
      scrolling.current = false;
      if (!s.current.following) mark(el);
    };
    const bumpScrolling = () => {
      scrolling.current = true;
      anchor.current = null;
      if (scrollIdle !== undefined) clearTimeout(scrollIdle);
      scrollIdle = setTimeout(settleScroll, 120);
    };

    const onScroll = () => {
      const m = metrics(el);
      const own = s.current.wrote !== null && m.top >= s.current.wrote[0] - 1 && m.top <= s.current.wrote[1] + 1;
      const next = scrolled(s.current, m);
      update(el, next, m);
      if (!own) bumpScrolling();
    };
    const up = () => {
      if (!s.current.following && !s.current.held && !pendingExpand.current) return;
      release();
      pendingExpand.current = null;
      const m = metrics(el);
      const wasFollowing = s.current.following;
      const next = intendUp(s.current, m);
      update(el, next, m);
      if (wasFollowing && !next.following) mark(el);
    };
    const down = () => {
      if (s.current.following && !s.current.held) return;
      release();
      const m = metrics(el);
      const next = intendDown(s.current, m);
      if (next !== s.current) {
        update(el, next, m);
        if (!next.following) mark(el);
        else anchor.current = null;
      }
    };
    const onWheel = (e: WheelEvent) => {
      if (e.deltaY <= -0.5) {
        if ((s.current.following || s.current.held || pendingExpand.current) && !innerScroll(e.target, el, -1)) up();
      } else if (e.deltaY >= 0.5) {
        if ((!s.current.following || s.current.held) && !innerScroll(e.target, el, 1)) down();
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (typing(e.target)) return;
      if (UP_KEYS.has(e.key) || (e.key === " " && e.shiftKey)) up();
      else if (DOWN_KEYS.has(e.key) || (e.key === " " && !e.shiftKey)) down();
    };
    let touchY: number | null = null;
    const onTouchStart = (e: TouchEvent) => {
      release();
      touchY = e.touches[0]?.clientY ?? null;
    };
    const onTouchMove = (e: TouchEvent) => {
      const y = e.touches[0]?.clientY;
      if (y === undefined || touchY === null) return;
      // The finger pulls the page down: the view goes up.
      if (y > touchY + 2) {
        if ((s.current.following || s.current.held || pendingExpand.current) && !innerScroll(e.target, el, -1)) up();
      } else if (y < touchY - 2) {
        if ((!s.current.following || s.current.held) && !innerScroll(e.target, el, 1)) down();
      }
      touchY = y;
    };
    // The scrollbar is part of the scroller and outside its client box. Native scrollbars often swallow `pointerup`
    // when dragged, so we also release on `mouseup`, `blur`, and any `pointermove` with the primary button no longer
    // pressed — otherwise `held` stays true forever and manually scrolling back to the bottom never re-anchors.
    const onPointerDown = (e: PointerEvent) => {
      if (e.target === el && e.offsetX >= el.clientWidth) update(el, hold(s.current, true, metrics(el)));
      else release();
    };
    const onPointerMove = (e: PointerEvent) => {
      if (s.current.held && (e.buttons & 1) === 0) release();
    };
    // Opening a tool call (`aria-expanded="false"`) or inline expander (`[data-expand]`):
    // - While following: reveal the newly opened body (clamped so the header stays in view) and stay following if it fits.
    // - While scrolled up: pin the clicked button and don't flag its own growth as unseen.
    // Closing (`aria-expanded="true"`) never detaches `following`.
    const onOpen = (e: Event) => {
      const t = (e.target as Element | null)?.closest?.("[aria-expanded], [data-expand]");
      if (!t || !inner.contains(t)) return;
      const top = el.getBoundingClientRect().top;
      const at = t.getBoundingClientRect().top - top;
      if (at < 0) return;
      const expanded = t.getAttribute("aria-expanded");
      if (expanded === "true") {
        // Collapsing: if scrolled up, keep this row anchored; if following, stay following.
        if (!s.current.following) anchor.current = { el: t, at };
        return;
      }
      pendingExpand.current = { el: t, at, wasFollowing: s.current.following };
      if (!s.current.following) anchor.current = { el: t, at };
    };

    const snapIfFollowing = () => {
      if (!s.current.following || s.current.held) return;
      const m = metrics(el);
      height.current = m.height;
      const r = resized(s.current, m, true);
      if (r.to !== null) update(el, apply(el, r));
    };
    let visRaf = 0;
    const onVisibility = () => {
      if (document.visibilityState !== "visible") return;
      snapIfFollowing();
      if (typeof requestAnimationFrame === "function") {
        if (visRaf) cancelAnimationFrame(visRaf);
        visRaf = requestAnimationFrame(() => {
          visRaf = 0;
          snapIfFollowing();
        });
      }
    };

    el.addEventListener("scroll", onScroll, { passive: true });
    el.addEventListener("scrollend", settleScroll, { passive: true });
    el.addEventListener("wheel", onWheel, { passive: true });
    el.addEventListener("keydown", onKey);
    el.addEventListener("touchstart", onTouchStart, { passive: true });
    el.addEventListener("touchmove", onTouchMove, { passive: true });
    el.addEventListener("pointerdown", onPointerDown);
    inner.addEventListener("click", onOpen, { capture: true });
    window.addEventListener("pointerup", release);
    window.addEventListener("pointercancel", release);
    window.addEventListener("mouseup", release);
    window.addEventListener("pointermove", onPointerMove, { passive: true });
    window.addEventListener("blur", release);
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      if (scrollIdle !== undefined) clearTimeout(scrollIdle);
      if (visRaf) cancelAnimationFrame(visRaf);
      ro?.disconnect();
      el.removeEventListener("scroll", onScroll);
      el.removeEventListener("scrollend", settleScroll);
      el.removeEventListener("wheel", onWheel);
      el.removeEventListener("keydown", onKey);
      el.removeEventListener("touchstart", onTouchStart);
      el.removeEventListener("touchmove", onTouchMove);
      el.removeEventListener("pointerdown", onPointerDown);
      inner.removeEventListener("click", onOpen, { capture: true });
      window.removeEventListener("pointerup", release);
      window.removeEventListener("pointercancel", release);
      window.removeEventListener("mouseup", release);
      window.removeEventListener("pointermove", onPointerMove);
      window.removeEventListener("blur", release);
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, []);

  /** Back to the end, following. */
  const toEnd = useCallback(() => {
    const el = view.current;
    if (!el) return;
    anchor.current = null;
    pendingExpand.current = null;
    update(el, apply(el, jump(s.current, metrics(el))));
  }, []);

  // Sending a message jumps back to the end and resumes following.
  useEffect(() => {
    if (followSignal > 0) toEnd();
  }, [followSignal, toEnd]);

  /** To an element (a pinned message), its top a little below the view's, no longer following. */
  const toElement = useCallback((target: HTMLElement) => {
    const el = view.current;
    if (!el) return;
    const margin = parseFloat(getComputedStyle(target).scrollMarginTop) || 0;
    const m = metrics(el);
    const to = Math.max(0, Math.min(m.height - m.client, m.top + target.getBoundingClientRect().top - el.getBoundingClientRect().top - margin));
    const next = apply(el, { next: { ...s.current, following: false, wrote: withWrite(s.current.wrote, to), top: to }, to });
    update(el, next);
    mark(el);
  }, []);

  return { jumpShown, toEnd, toElement, scrolling };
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
