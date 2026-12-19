// Small pieces shared by the Code page's views.
import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type HTMLAttributes, type KeyboardEvent, type MouseEvent, type PointerEvent, type ReactNode, type RefObject } from "react";
import type { FileStatus } from "../../bindings";
import { errorMessage } from "../../api/client";
import { copyText } from "../../lib/clipboard";
import { notify } from "../../store/app";
import { Button, cx, EmptyState, IconButton, toneText } from "../../components/ui";
import { IconCheck, IconCopy } from "../../components/icons";
import { Popover } from "../../components/Popover";
import { CHANGE } from "./tree";

/** What the Hub says, as a sentence to go on from. */
export const sentence = (s: string) => s.replace(/\.?$/, ".");
export const plural = (n: number, one: string, many = `${one}s`) => `${n.toLocaleString()} ${n === 1 ? one : many}`;

export type Loaded<T> = { data?: T; error?: string };

/** Load when `key` changes (`null`: wait) and again when `rev` does, showing the old data meanwhile. */
export function useLoad<T>(key: string | null, rev: number, load: () => Promise<T>): Loaded<T> {
  const [state, setState] = useState<Loaded<T> & { key: string | null }>({ key: null });
  useEffect(() => {
    if (key === null) return;
    let live = true;
    load().then(
      (data) => live && setState({ key, data }),
      (e) => live && setState((s) => ({ key, data: s.key === key ? s.data : undefined, error: errorMessage(e) })),
    );
    return () => {
      live = false;
    };
  }, [key, rev]);
  return state.key === key ? state : {};
}

export function LoadError({ title, error, onRetry }: { title: string; error: string; onRetry: () => void }) {
  return (
    <div role="alert" className="p-4 md:p-6">
      <EmptyState
        className="border-none"
        title={title}
        description={error}
        action={
          <Button size="sm" onClick={onRetry}>
            Try again
          </Button>
        }
      />
    </div>
  );
}

/** `M`, `A`, `D`… in its tone. */
export function ChangeMark({ change, className }: { change: FileStatus; className?: string }) {
  const c = CHANGE[change];
  return (
    <span role="img" aria-label={c.label} title={c.label} className={cx("shrink-0 text-center font-mono text-2xs font-medium", toneText(c.tone), className)}>
      {c.letter}
    </span>
  );
}

export function DiffStat({ added, deleted, className }: { added: number; deleted: number; className?: string }) {
  return (
    <span className={cx("shrink-0 font-mono text-2xs tabular-nums", className)}>
      <span className="text-ok/85">+{added}</span> <span className="text-err/85">−{deleted}</span>
    </span>
  );
}

export function CopyIcon({ text, label, className }: { text: string; label: string; className?: string }) {
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!copied) return;
    const t = setTimeout(() => setCopied(false), 1400);
    return () => clearTimeout(t);
  }, [copied]);
  const copy = async () => ((await copyText(text)) ? setCopied(true) : notify("error", "This browser doesn't allow copying here"));
  return (
    <IconButton label={copied ? "Copied" : label} tooltip={false} title={label} size="xs" onClick={() => void copy()} className={className}>
      {copied ? <IconCheck size={13} className="text-ok" /> : <IconCopy size={13} />}
    </IconButton>
  );
}

const OVERSCAN = 12;

/** A scroll offset as far as rows of `rowHeight` care: the row it is in, and whether exactly at its top. */
export const rowTop = (top: number, rowHeight: number) => {
  const row = Math.floor(top / rowHeight) * rowHeight;
  return top > row ? row + 1 : row;
};

/** Fixed-height rows; only the ones near the viewport are in the DOM. */
export function VirtualRows({
  count,
  rowHeight,
  render,
  reveal,
  overlay,
  className,
  ref: outer,
  ...rest
}: Omit<HTMLAttributes<HTMLDivElement>, "children"> & {
  count: number;
  rowHeight: number;
  render: (index: number, style: CSSProperties) => ReactNode;
  /** Row to keep in view whenever it changes. */
  reveal?: number;
  /** Stays at the top, over the rows, for a list scrolled to `top`. */
  overlay?: (top: number) => { height: number; node: ReactNode };
  ref?: RefObject<HTMLDivElement | null>;
}) {
  const own = useRef<HTMLDivElement>(null);
  const ref = outer ?? own;
  const [view, setView] = useState({ top: 0, height: 0 });
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    // What is drawn changes only from one row to the next, so a scroll within a row renders nothing:
    // `top` is the row's own top, or 1px below it once the list is anywhere inside the row.
    const measure = () => {
      const top = rowTop(el.scrollTop, rowHeight);
      setView((v) => (v.top === top && v.height === el.clientHeight ? v : { top, height: el.clientHeight }));
    };
    measure();
    const ro = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure);
    ro?.observe(el);
    el.addEventListener("scroll", measure, { passive: true });
    return () => {
      ro?.disconnect();
      el.removeEventListener("scroll", measure);
    };
  }, [rowHeight]);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el || reveal === undefined || reveal < 0) return;
    const top = reveal * rowHeight;
    const covered = overlay?.(el.scrollTop).height ?? 0;
    if (top < el.scrollTop + covered) el.scrollTop = Math.max(0, top - covered);
    else if (top + rowHeight > el.scrollTop + el.clientHeight) el.scrollTop = top + rowHeight * 2 - el.clientHeight;
  }, [reveal, rowHeight]);

  // Whole blocks of rows come and go, so scrolling renders rows only every OVERSCAN rows, and then
  // only the new ones: the others are the same elements and React leaves them alone.
  const first = Math.max(0, (Math.floor(view.top / rowHeight / OVERSCAN) - 1) * OVERSCAN);
  const last = Math.min(count, (Math.ceil((view.top + (view.height || 800)) / rowHeight / OVERSCAN) + 1) * OVERSCAN);
  const drawn = useRef<{ render: typeof render; rowHeight: number; rows: Map<number, ReactNode> } | null>(null);
  if (drawn.current?.render !== render || drawn.current.rowHeight !== rowHeight) drawn.current = { render, rowHeight, rows: new Map() };
  const kept = drawn.current.rows;
  const rows: ReactNode[] = [];
  for (let i = first; i < last; i++) {
    let row = kept.get(i);
    if (row === undefined) kept.set(i, (row = render(i, { position: "absolute", top: i * rowHeight, left: 0, right: 0, height: rowHeight })));
    rows.push(row);
  }
  for (const i of kept.keys()) if (i < first || i >= last) kept.delete(i);
  return (
    <div ref={ref} className={cx("overflow-y-auto", className)} {...rest}>
      {overlay ? <div className="sticky top-0 z-10 h-0">{overlay(view.top).node}</div> : null}
      <div role="presentation" className="relative" style={{ height: count * rowHeight }}>
        {rows}
      </div>
    </div>
  );
}

/** True only once something took long enough to be worth a placeholder. */
export function useSlow(busy: boolean, after = 180): boolean {
  const [slow, setSlow] = useState(false);
  useEffect(() => {
    if (!busy) return setSlow(false);
    const t = setTimeout(() => setSlow(true), after);
    return () => clearTimeout(t);
  }, [busy, after]);
  return busy && slow;
}

/** Follows a media query. */
export function useMedia(query: string): boolean {
  const [on, setOn] = useState(() => window.matchMedia(query).matches);
  useEffect(() => {
    const m = window.matchMedia(query);
    const set = () => setOn(m.matches);
    set();
    m.addEventListener("change", set);
    return () => m.removeEventListener("change", set);
  }, [query]);
  return on;
}
export const useTouch = () => useMedia("(pointer: coarse)");
export const usePhone = () => useMedia("(width < 48rem)");

/** Title of a side panel; its buttons show while the panel is in use. */
export function PanelHeader({ title, aside, children }: { title: ReactNode; /** Always shown. */ aside?: ReactNode; children?: ReactNode }) {
  return (
    <div className={cx("flex h-[35px] shrink-0 items-center gap-1 pr-1.5 pl-3", children ? "max-md:h-11" : "max-md:h-2.5 max-md:[&>h2]:sr-only")}>
      <h2 className="min-w-16 flex-1 truncate text-xs font-semibold tracking-normal text-fg">{title}</h2>
      {children ? <div className="flex shrink-0 items-center opacity-0 group-focus-within/panel:opacity-100 group-hover/panel:opacity-100 pointer-coarse:opacity-100">{children}</div> : null}
      {aside}
    </div>
  );
}

/** A choice of what can be done with one thing, at the pointer (or the long press). */
export type Action = "separator" | { label: string; shortcut?: string; danger?: boolean; disabled?: boolean; onSelect: () => void };

export function ContextMenu({ at, label, actions, onClose }: { at: { x: number; y: number }; label: string; actions: Action[]; onClose: () => void }) {
  const anchor = useRef<HTMLSpanElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  useEffect(() => {
    menu.current?.focus();
  }, []);
  const onKey = (e: KeyboardEvent) => {
    e.stopPropagation();
    if (e.key === "Tab") {
      e.preventDefault();
      onClose();
    }
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
    e.preventDefault();
    const els = [...(menu.current?.querySelectorAll<HTMLElement>('[role="menuitem"]:not(:disabled)') ?? [])];
    const i = els.indexOf(document.activeElement as HTMLElement);
    els[e.key === "ArrowDown" ? (i + 1) % els.length : (i - 1 + els.length) % els.length]?.focus();
  };
  return (
    <>
      <span ref={anchor} aria-hidden className="fixed size-0" style={{ left: at.x, top: at.y }} />
      <Popover anchor={anchor} onClose={onClose} className="min-w-52">
        <div ref={menu} role="menu" aria-label={label} tabIndex={-1} onKeyDown={onKey} onContextMenu={(e) => e.preventDefault()} className="outline-none focus-visible:shadow-none">
          {actions.map((a, i) =>
            a === "separator" ? (
              <div key={i} className="my-1 h-px bg-line" />
            ) : (
              <button
                key={i}
                type="button"
                role="menuitem"
                disabled={a.disabled}
                onClick={() => {
                  onClose();
                  a.onSelect();
                }}
                className={cx(
                  "flex h-7 w-full items-center gap-6 rounded-sm px-2 text-left text-sm outline-none focus-visible:shadow-none disabled:text-faint pointer-coarse:h-11",
                  a.danger ? "text-err hover:bg-err/10 focus-visible:bg-err/10" : "text-fg hover:bg-fg/[0.07] focus-visible:bg-fg/[0.07]",
                )}
              >
                <span className="flex-1 truncate">{a.label}</span>
                {a.shortcut ? <span className="text-xs text-faint pointer-coarse:hidden">{a.shortcut}</span> : null}
              </button>
            ),
          )}
        </div>
      </Popover>
    </>
  );
}

/** Right click, or holding a finger still for half a second (iOS has no event for it). */
export function useContextMenu(open: (at: { x: number; y: number }, target: EventTarget) => void) {
  const timer = useRef<ReturnType<typeof setTimeout>>(undefined);
  const start = useRef({ x: 0, y: 0 });
  const held = useRef(false);
  const stop = () => clearTimeout(timer.current);
  useEffect(() => stop, []);
  return {
    onContextMenu: (e: MouseEvent) => {
      e.preventDefault();
      stop();
      if (!held.current) open({ x: e.clientX, y: e.clientY }, e.target);
    },
    onPointerDown: (e: PointerEvent) => {
      held.current = false;
      if (e.pointerType !== "touch") return;
      start.current = { x: e.clientX, y: e.clientY };
      const { target } = e;
      timer.current = setTimeout(() => {
        held.current = true;
        open(start.current, target);
      }, 500);
    },
    onPointerMove: (e: PointerEvent) => {
      if (Math.abs(e.clientX - start.current.x) + Math.abs(e.clientY - start.current.y) > 10) stop();
    },
    onPointerUp: stop,
    onPointerCancel: stop,
    /** The click that ends a long press doesn't count. */
    onClickCapture: (e: MouseEvent) => {
      if (!held.current) return;
      held.current = false;
      e.preventDefault();
      e.stopPropagation();
    },
  };
}
