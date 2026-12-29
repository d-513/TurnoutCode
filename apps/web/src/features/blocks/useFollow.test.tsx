import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, render, screen } from "@testing-library/react";
import { useRef } from "react";
import { useFollow } from "./useFollow";

let resizeCallback: ResizeObserverCallback | null = null;

class FakeResizeObserver {
  constructor(cb: ResizeObserverCallback) {
    resizeCallback = cb;
  }
  observe() {}
  unobserve() {}
  disconnect() {
    resizeCallback = null;
  }
}

function Harness({ id = "b1", followSignal = 0 }: { id?: string; followSignal?: number }) {
  const view = useRef<HTMLDivElement>(null);
  const content = useRef<HTMLDivElement>(null);
  const { jumpShown, toEnd } = useFollow(view, content, id, followSignal);
  return (
    <div>
      <div ref={view} data-testid="view">
        <div ref={content} data-testid="content">
          <button type="button" aria-expanded="false">
            Tool
          </button>
          <button type="button" aria-expanded="true">
            OpenTool
          </button>
        </div>
      </div>
      {jumpShown ? (
        <button type="button" onClick={toEnd}>
          Jump to latest
        </button>
      ) : null}
    </div>
  );
}

function makeScrollable(el: HTMLElement, opts: { height: number; client: number; clampDelta?: number }) {
  let scrollHeight = opts.height;
  let clientHeight = opts.client;
  let scrollTop = 0;
  const clampDelta = opts.clampDelta ?? 0;

  Object.defineProperty(el, "scrollHeight", { configurable: true, get: () => scrollHeight });
  Object.defineProperty(el, "clientHeight", { configurable: true, get: () => clientHeight });
  Object.defineProperty(el, "clientWidth", { configurable: true, get: () => 500 });
  Object.defineProperty(el, "scrollTop", {
    configurable: true,
    get: () => scrollTop,
    set: (v: number) => {
      const max = Math.max(0, scrollHeight - clientHeight - clampDelta);
      scrollTop = Math.max(0, Math.min(max, v));
    },
  });

  return {
    setHeight(h: number) {
      scrollHeight = h;
      const max = Math.max(0, scrollHeight - clientHeight - clampDelta);
      if (scrollTop > max) scrollTop = max;
      act(() => {
        resizeCallback?.([], {} as ResizeObserver);
      });
    },
    scrollTo(top: number) {
      scrollTop = top;
      fireEvent.scroll(el);
    },
    get top() {
      return scrollTop;
    },
  };
}

describe("useFollow", () => {
  const origRO = globalThis.ResizeObserver;

  beforeEach(() => {
    resizeCallback = null;
    globalThis.ResizeObserver = FakeResizeObserver as unknown as typeof ResizeObserver;
  });

  afterEach(() => {
    globalThis.ResizeObserver = origRO;
    vi.restoreAllMocks();
  });

  it("re-anchors when manually scrolled back to bottom after scrolling up", () => {
    render(<Harness />);
    const view = screen.getByTestId("view");
    const scroller = makeScrollable(view, { height: 2000, client: 500 });
    // Initial growth puts view at bottom.
    scroller.setHeight(2000);
    expect(scroller.top).toBe(1500);

    // Scroll up detaches and shows Jump to latest when new content arrives.
    scroller.scrollTo(800);
    scroller.setHeight(2200);
    expect(scroller.top).toBe(800);
    expect(screen.getByRole("button", { name: "Jump to latest" })).toBeTruthy();

    // Manually scroll back down to bottom: hides Jump to latest and re-anchors.
    scroller.scrollTo(1700);
    expect(screen.queryByRole("button", { name: "Jump to latest" })).toBeNull();

    // Subsequent content growth must auto-scroll to the new bottom.
    scroller.setHeight(2500);
    expect(scroller.top).toBe(2000);
  });

  it("recovers when native scrollbar drag swallows pointerup so scrolling back to bottom still re-anchors", () => {
    render(<Harness />);
    const view = screen.getByTestId("view");
    const scroller = makeScrollable(view, { height: 2000, client: 500 });
    scroller.setHeight(2000);
    expect(scroller.top).toBe(1500);

    // Grab the scrollbar (offsetX >= clientWidth): sets `held = true`.
    const down = new MouseEvent("pointerdown", { bubbles: true });
    Object.defineProperty(down, "offsetX", { value: 505 });
    act(() => {
      view.dispatchEvent(down);
    });

    // Drag scrollbar up, then release WITHOUT pointerup firing (native scrollbar behavior).
    scroller.scrollTo(600);
    scroller.setHeight(2200);
    expect(scroller.top).toBe(600);
    expect(screen.getByRole("button", { name: "Jump to latest" })).toBeTruthy();

    // Moving the pointer with no buttons pressed clears the stuck `held` state.
    const move = new MouseEvent("pointermove", { bubbles: true, buttons: 0 });
    act(() => {
      window.dispatchEvent(move);
    });

    // Manually scroll back down to the bottom.
    scroller.scrollTo(1700);
    expect(screen.queryByRole("button", { name: "Jump to latest" })).toBeNull();

    // New messages arrive: must auto-scroll to bottom!
    scroller.setHeight(2600);
    expect(scroller.top).toBe(2100);
  });

  it("re-anchors on downward wheel at the bottom even if no scroll event fires", () => {
    render(<Harness />);
    const view = screen.getByTestId("view");
    const scroller = makeScrollable(view, { height: 2000, client: 500 });
    scroller.setHeight(2000);
    expect(scroller.top).toBe(1500);

    // Upward wheel detaches without moving scrollTop; same-height or small resize ticks must stay detached.
    fireEvent.wheel(view, { deltaY: -10 });
    scroller.setHeight(2000);
    scroller.setHeight(2002);
    expect(scroller.top).toBe(1500);
    // Downward wheel while still within NEAR of the bottom re-anchors.
    fireEvent.wheel(view, { deltaY: 10 });

    scroller.setHeight(2300);
    expect(scroller.top).toBe(1800);
  });

  it("never fights smooth upward scrolling from the bottom while streaming", () => {
    render(<Harness />);
    const view = screen.getByTestId("view");
    const scroller = makeScrollable(view, { height: 2000, client: 500 });
    scroller.setHeight(2000);
    expect(scroller.top).toBe(1500);

    // Subtle upward wheel/trackpad step, a small ResizeObserver tick before scroll moves, then smooth scroll's 2px frame.
    fireEvent.wheel(view, { deltaY: -1 });
    scroller.setHeight(2002);
    expect(scroller.top).toBe(1500);
    scroller.scrollTo(1498);
    // Streaming chunk arrives mid-scroll animation: must NOT pull back to bottom.
    scroller.setHeight(2150);
    expect(scroller.top).toBe(1498);
    scroller.scrollTo(1420);
    scroller.setHeight(2300);
    expect(scroller.top).toBe(1420);
  });

  it("does not accidentally detach when browser clamps scrollTop by fractional pixels", () => {
    render(<Harness />);
    const view = screen.getByTestId("view");
    // Simulate fractional-DPR display where max scrollTop is 1.5px less than scrollHeight - clientHeight.
    const scroller = makeScrollable(view, { height: 2000, client: 500, clampDelta: 1.5 });
    scroller.setHeight(2000);
    expect(scroller.top).toBe(1498.5);
    // Browser fires async scroll event at the clamped position.
    fireEvent.scroll(view);

    // Next growth must still follow!
    scroller.setHeight(2400);
    expect(scroller.top).toBe(1898.5);
  });

  it("snaps to the end of the last reply when returning to a tab after content grew while hidden", () => {
    render(<Harness />);
    const view = screen.getByTestId("view");
    let scrollHeight = 2000;
    const clientHeight = 500;
    let scrollTop = 0;
    Object.defineProperty(view, "scrollHeight", { configurable: true, get: () => scrollHeight });
    Object.defineProperty(view, "clientHeight", { configurable: true, get: () => clientHeight });
    Object.defineProperty(view, "clientWidth", { configurable: true, get: () => 500 });
    Object.defineProperty(view, "scrollTop", {
      configurable: true,
      get: () => scrollTop,
      set: (v: number) => {
        scrollTop = Math.max(0, Math.min(Math.max(0, scrollHeight - clientHeight), v));
      },
    });
    act(() => {
      resizeCallback?.([], {} as ResizeObserver);
    });
    expect(scrollTop).toBe(1500);

    // Tab goes hidden; agent finishes a long reply without ResizeObserver firing.
    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "hidden" });
    scrollHeight = 3200;
    expect(scrollTop).toBe(1500);

    // Returning to the tab must snap all the way to the end of the last reply (2700), not stay at 1500.
    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "visible" });
    act(() => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    expect(scrollTop).toBe(2700);
  });

  it("reveals an opened tool near the bottom and keeps following when it fits", () => {
    render(<Harness />);
    const view = screen.getByTestId("view");
    const tool = screen.getByRole("button", { name: "Tool" });
    const scroller = makeScrollable(view, { height: 2000, client: 500 });
    scroller.setHeight(2000);
    expect(scroller.top).toBe(1500);

    // Tool button sits near the bottom of the 500px viewport (top = 420 relative to view top 0).
    vi.spyOn(view, "getBoundingClientRect").mockReturnValue({ top: 0, bottom: 500, height: 500 } as DOMRect);
    vi.spyOn(tool, "getBoundingClientRect").mockReturnValue({ top: 420, bottom: 448, height: 28 } as DOMRect);

    // Click to open a 200px tool body: should scroll to the new bottom (1700) and stay following.
    fireEvent.click(tool);
    scroller.setHeight(2200);
    expect(scroller.top).toBe(1700);
    expect(screen.queryByRole("button", { name: "Jump to latest" })).toBeNull();

    // Subsequent agent output must continue auto-scrolling!
    scroller.setHeight(2500);
    expect(scroller.top).toBe(2000);
  });

  it("clamps scroll to keep header visible when opening a tall tool, and never detaches on collapse", () => {
    render(<Harness />);
    const view = screen.getByTestId("view");
    const tool = screen.getByRole("button", { name: "Tool" });
    const openTool = screen.getByRole("button", { name: "OpenTool" });
    const scroller = makeScrollable(view, { height: 2000, client: 500 });
    scroller.setHeight(2000);
    expect(scroller.top).toBe(1500);

    vi.spyOn(view, "getBoundingClientRect").mockReturnValue({ top: 0, bottom: 500, height: 500 } as DOMRect);
    vi.spyOn(tool, "getBoundingClientRect").mockReturnValue({ top: 420, bottom: 448, height: 28 } as DOMRect);
    vi.spyOn(openTool, "getBoundingClientRect").mockReturnValue({ top: 300, bottom: 328, height: 28 } as DOMRect);

    // Collapsing an already-open tool while following must NOT detach.
    fireEvent.click(openTool);
    scroller.setHeight(1900);
    expect(scroller.top).toBe(1400);
    scroller.setHeight(2000);
    expect(scroller.top).toBe(1500);

    // Opening a 900px tool (taller than 500px viewport): scrolls down by 404px (420 - 16) so header stays at top+16.
    fireEvent.click(tool);
    scroller.setHeight(2900);
    expect(scroller.top).toBe(1904);
    expect(screen.getByRole("button", { name: "Jump to latest" })).toBeTruthy();
  });

  it("jumps to latest and resumes following when followSignal increments (sending a message)", () => {
    const { rerender } = render(<Harness followSignal={0} />);
    const view = screen.getByTestId("view");
    const scroller = makeScrollable(view, { height: 2000, client: 500 });
    scroller.setHeight(2000);

    // User scrolls up to read history.
    scroller.scrollTo(600);
    expect(screen.getByRole("button", { name: "Jump to latest" })).toBeTruthy();

    // User sends a prompt -> followSignal increments -> snaps to bottom and follows again.
    rerender(<Harness followSignal={1} />);
    expect(scroller.top).toBe(1500);
    expect(screen.queryByRole("button", { name: "Jump to latest" })).toBeNull();

    scroller.setHeight(2300);
    expect(scroller.top).toBe(1800);
  });

  it("does zero layout queries during continuous scrolling and repeated wheel ticks, and never writes scrollTop mid-scroll", () => {
    render(<Harness />);
    const view = screen.getByTestId("view");
    const tool = screen.getByRole("button", { name: "Tool" });
    const scroller = makeScrollable(view, { height: 2000, client: 500 });
    scroller.setHeight(2000);
    expect(scroller.top).toBe(1500);

    // First upward wheel detaches from the bottom (allowed to inspect layout once).
    fireEvent.wheel(view, { deltaY: -40 });

    const rectSpy = vi.spyOn(view, "getBoundingClientRect").mockReturnValue({ top: 0, bottom: 500, height: 500 } as DOMRect);
    const childRectSpy = vi.spyOn(tool, "getBoundingClientRect").mockReturnValue({ top: 100, bottom: 130, height: 30 } as DOMRect);
    const styleSpy = vi.spyOn(window, "getComputedStyle");

    // Continuous upward wheel ticks + smooth-scroll frames: ZERO getBoundingClientRect or getComputedStyle calls!
    for (let top = 1480; top >= 1000; top -= 20) {
      fireEvent.wheel(tool, { deltaY: -20 });
      scroller.scrollTo(top);
    }
    expect(rectSpy).not.toHaveBeenCalled();
    expect(childRectSpy).not.toHaveBeenCalled();
    expect(styleSpy).not.toHaveBeenCalled();

    // Streaming growth mid-scroll must NOT write scrollTop or cancel smooth-scroll animation.
    const setTopSpy = vi.spyOn(view, "scrollTop", "set");
    scroller.setHeight(2300);
    expect(setTopSpy).not.toHaveBeenCalled();
    expect(scroller.top).toBe(1000);

    // Once scrolling settles (`scrollend`), anchor is captured once.
    act(() => {
      view.dispatchEvent(new Event("scrollend"));
    });
    expect(rectSpy).toHaveBeenCalledTimes(1);
  });
});
