// A pane beside the conversation (a file, the agent's screen or browser). On a desk its left edge is a handle: drag it,
// or focus it and use the arrow keys; a double click goes back to half. The width is kept. Narrower than `lg` the pane
// covers the page, as a sheet would.
import { useCallback, useEffect, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import { cx } from "../../components/ui";

const KEY = "turnout.sidepane.width";
/** The conversation keeps at least this much. */
const CHAT_MIN = 360;
const PANE_MIN = 320;

/** The width to use: what was asked, inside what the row leaves the pane and the chat. */
export function clampPane(asked: number, row: number): number {
  const max = Math.max(PANE_MIN, row - CHAT_MIN);
  return Math.round(Math.min(max, Math.max(PANE_MIN, asked)));
}

function saved(): number | null {
  try {
    const n = Number(localStorage.getItem(KEY));
    return Number.isFinite(n) && n > 0 ? n : null;
  } catch {
    return null;
  }
}

export function SidePaneFrame({ label, children }: { label: string; children: ReactNode }) {
  const ref = useRef<HTMLElement>(null);
  const [width, setWidth] = useState<number | null>(saved);
  const [dragging, setDragging] = useState(false);
  const row = () => ref.current?.parentElement?.clientWidth ?? window.innerWidth;

  const keep = useCallback((w: number | null) => {
    setWidth(w);
    try {
      if (w === null) localStorage.removeItem(KEY);
      else localStorage.setItem(KEY, String(w));
    } catch {
      /* not kept */
    }
  }, []);

  // A window that got narrower still leaves the chat its room.
  const [rowWidth, setRowWidth] = useState(0);
  useEffect(() => {
    const parent = ref.current?.parentElement;
    if (!parent || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(() => setRowWidth(parent.clientWidth));
    ro.observe(parent);
    return () => ro.disconnect();
  }, []);
  const shown = width !== null && rowWidth ? clampPane(width, rowWidth) : null;

  const onPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.preventDefault();
    const handle = e.currentTarget;
    handle.setPointerCapture(e.pointerId);
    setDragging(true);
    const right = ref.current!.getBoundingClientRect().right;
    const move = (ev: PointerEvent) => keep(clampPane(right - ev.clientX, row()));
    const up = () => {
      setDragging(false);
      handle.removeEventListener("pointermove", move);
      handle.removeEventListener("pointerup", up);
      handle.removeEventListener("pointercancel", up);
    };
    handle.addEventListener("pointermove", move);
    handle.addEventListener("pointerup", up);
    handle.addEventListener("pointercancel", up);
  };

  const onKey = (e: KeyboardEvent) => {
    const now = ref.current?.clientWidth ?? 0;
    const step = e.shiftKey ? 128 : 32;
    if (e.key === "ArrowLeft") keep(clampPane(now + step, row()));
    else if (e.key === "ArrowRight") keep(clampPane(now - step, row()));
    else if (e.key === "Home") keep(clampPane(Number.MAX_SAFE_INTEGER, row()));
    else if (e.key === "End") keep(clampPane(0, row()));
    else return;
    e.preventDefault();
  };

  return (
    <aside
      ref={ref}
      aria-label={label}
      className={cx(
        "relative flex min-h-0 flex-col bg-bg max-lg:inset-view max-lg:px-safe max-lg:pt-safe max-lg:pb-safe max-lg:z-40 lg:shrink-0 lg:border-l lg:border-line",
        shown === null ? "lg:w-1/2" : "lg:w-[var(--pane-w)]",
      )}
      style={shown !== null ? ({ "--pane-w": `${shown}px` } as React.CSSProperties) : undefined}
    >
      <div
        role="separator"
        aria-orientation="vertical"
        aria-label={`Width of the ${label.toLowerCase()} pane`}
        aria-valuenow={ref.current?.clientWidth}
        tabIndex={0}
        onPointerDown={onPointerDown}
        onDoubleClick={() => keep(null)}
        onKeyDown={onKey}
        title="Drag to resize, double click for half"
        className={cx(
          "absolute inset-y-0 -left-[3px] z-10 hidden w-[6px] cursor-col-resize outline-none lg:block",
          "after:absolute after:inset-y-0 after:left-[2px] after:w-0.5 hover:after:bg-line-strong focus-visible:after:bg-fg",
          dragging && "after:bg-fg",
        )}
      />
      {/* While dragging, frames (a file's preview) must not take the pointer. */}
      <div className={cx("flex min-h-0 flex-1 flex-col", dragging && "pointer-events-none select-none")}>{children}</div>
    </aside>
  );
}

/** The bar on top of a pane: what it is, then its own controls and the pane's (full size, close). */
export function PaneBar({ title, children }: { title: ReactNode; children?: ReactNode }) {
  return (
    <div className="flex min-h-9 shrink-0 items-center gap-1.5 border-b border-line pr-1.5 pl-3 pointer-coarse:min-h-11">
      <span className="mr-auto min-w-0 truncate text-sm font-medium text-fg">{title}</span>
      {children}
    </div>
  );
}
