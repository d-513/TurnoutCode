// Small pieces shared by the code browser's views.
import { useEffect, useRef, useState, type CSSProperties, type HTMLAttributes, type ReactNode } from "react";
import type { FileStatus } from "../../bindings";
import { errorMessage } from "../../api/client";
import { notify } from "../../store/app";
import { Button, cx, EmptyState, IconButton, toneText } from "../../components/ui";
import { IconAlert, IconCheck, IconCopy, IconRefresh } from "../../components/icons";
import { CHANGE } from "./tree";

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
        compact
        className="border-none"
        icon={<IconAlert size={18} />}
        title={title}
        description={error}
        action={
          <Button size="sm" icon={<IconRefresh size={13} />} onClick={onRetry}>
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
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(text);
      setCopied(true);
    } catch {
      // Browsers only allow this on https and localhost.
      notify("error", "This browser doesn't allow copying here");
    }
  };
  return (
    <IconButton label={copied ? "Copied" : label} tooltip={false} title={label} size="xs" onClick={() => void copy()} className={className}>
      {copied ? <IconCheck size={13} className="text-ok" /> : <IconCopy size={13} />}
    </IconButton>
  );
}

const OVERSCAN = 12;

/** Fixed-height rows; only the ones near the viewport are in the DOM. */
export function VirtualRows({
  count,
  rowHeight,
  render,
  reveal,
  className,
  ...rest
}: Omit<HTMLAttributes<HTMLDivElement>, "children"> & {
  count: number;
  rowHeight: number;
  render: (index: number, style: CSSProperties) => ReactNode;
  /** Row to keep in view whenever it changes. */
  reveal?: number;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [view, setView] = useState({ top: 0, height: 0 });
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const measure = () => setView({ top: el.scrollTop, height: el.clientHeight });
    measure();
    const ro = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure);
    ro?.observe(el);
    el.addEventListener("scroll", measure, { passive: true });
    return () => {
      ro?.disconnect();
      el.removeEventListener("scroll", measure);
    };
  }, []);
  useEffect(() => {
    const el = ref.current;
    if (!el || reveal === undefined || reveal < 0) return;
    const top = reveal * rowHeight;
    if (top < el.scrollTop) el.scrollTop = top;
    else if (top + rowHeight > el.scrollTop + el.clientHeight) el.scrollTop = top + rowHeight * 2 - el.clientHeight;
  }, [reveal, rowHeight]);

  const first = Math.max(0, Math.floor(view.top / rowHeight) - OVERSCAN);
  const last = Math.min(count, Math.ceil((view.top + (view.height || 800)) / rowHeight) + OVERSCAN);
  const rows: ReactNode[] = [];
  for (let i = first; i < last; i++) rows.push(render(i, { position: "absolute", top: i * rowHeight, left: 0, right: 0, height: rowHeight }));
  return (
    <div ref={ref} className={cx("overflow-y-auto", className)} {...rest}>
      <div role="presentation" className="relative" style={{ height: count * rowHeight }}>
        {rows}
      </div>
    </div>
  );
}
