// Go to file (⌘P): fuzzy over every path, recent files first. `:42` goes to a line, alone or after a name.
import { useDeferredValue, useEffect, useId, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { createPortal } from "react-dom";
import type { CodeEntry } from "../../bindings";
import { cx, toneText } from "../../components/ui";
import { SearchInput } from "../../components/form";
import { FileIcon } from "./FileIcon";
import { ChangeMark, useTouch, VirtualRows } from "./parts";
import { baseName, CHANGE, searchFiles } from "./tree";

export function parseQuery(raw: string): { query: string; line: number | null } {
  const m = /^(.*?):(\d*)$/.exec(raw);
  return m ? { query: m[1].trim(), line: m[2] ? Number(m[2]) : null } : { query: raw.trim(), line: null };
}

export function QuickOpen({
  entries,
  recent,
  current,
  initial = "",
  onOpen,
  onLine,
  onClose,
}: {
  entries: CodeEntry[];
  recent: readonly string[];
  /** The file on screen, for `:42` and to leave it out of the recent ones. */
  current?: string;
  initial?: string;
  onOpen: (path: string, line: number | null) => void;
  onLine: (line: number) => void;
  onClose: () => void;
}) {
  const [raw, setRaw] = useState(initial);
  const [cursor, setCursor] = useState(0);
  const { query, line } = parseQuery(raw);
  const q = useDeferredValue(query);
  const lineOnly = raw.startsWith(":");
  const id = useId();
  const touch = useTouch();
  const rowHeight = touch ? 44 : 32;
  const before = useRef(document.activeElement as HTMLElement | null);
  const startedInside = useRef(false);
  const matches = useMemo(
    () => (lineOnly ? [] : searchFiles(entries.filter((e) => e.change !== "deleted"), q, recent.filter((p) => p !== current))),
    [entries, q, lineOnly, recent, current],
  );
  const recents = !q ? Math.min(matches.length, recent.filter((p) => p !== current).length) : 0;

  useEffect(() => setCursor(0), [q]);

  const close = () => {
    onClose();
    before.current?.focus?.();
  };
  const pick = (i: number) => {
    if (lineOnly) {
      onClose();
      if (line && current) onLine(line);
      return;
    }
    const m = matches[i];
    if (!m) return;
    onClose();
    onOpen(m.entry.path, line);
  };
  // Before the field: Escape closes instead of clearing it.
  const onKey = (e: KeyboardEvent) => {
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      if (matches.length) setCursor((c) => (c + (e.key === "ArrowDown" ? 1 : -1) + matches.length) % matches.length);
    } else if (e.key === "Enter") {
      e.preventDefault();
      pick(cursor);
    } else if (e.key === "Escape" || e.key === "Tab") {
      e.preventDefault();
      e.stopPropagation();
      close();
    }
  };

  return createPortal(
    <div
      className="inset-view z-[60]"
      onPointerDown={(e) => {
        if (e.target === e.currentTarget) startedInside.current = false;
      }}
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) startedInside.current = false;
      }}
      onClick={(e) => {
        if (e.target !== e.currentTarget) return;
        const inside = startedInside.current;
        startedInside.current = false;
        if (!inside) close();
      }}
    >
      <div
        role="dialog"
        aria-label="Go to file"
        onPointerDown={(e) => {
          startedInside.current = true;
          e.stopPropagation();
        }}
        onMouseDown={(e) => {
          startedInside.current = true;
          e.stopPropagation();
        }}
        onClick={(e) => {
          startedInside.current = false;
          e.stopPropagation();
        }}
        onKeyDownCapture={onKey}
        className="absolute top-[calc(0.75rem+env(safe-area-inset-top))] left-1/2 flex max-h-[calc(100%-1.5rem-env(safe-area-inset-top)-env(safe-area-inset-bottom))] w-[min(38rem,calc(100vw-1rem-env(safe-area-inset-left)-env(safe-area-inset-right)))] -translate-x-1/2 flex-col overflow-hidden rounded-2xl bg-overlay p-2 shadow-modal"
      >
        <SearchInput
          autoFocus
          role="combobox"
          aria-label="Go to file"
          aria-expanded
          aria-controls={id}
          aria-activedescendant={matches[cursor] ? `${id}-${cursor}` : undefined}
          placeholder="Go to file, or :line"
          value={raw}
          onValue={setRaw}
        />
        {lineOnly ? (
          <p id={id} className="px-2 pt-2 pb-1 text-sm text-muted">
            {!current ? "Open a file first" : line ? `Go to line ${line}` : "Type a line number"}
          </p>
        ) : matches.length ? (
          <div className="mt-1 min-h-0 flex-1" style={{ height: Math.min(matches.length, touch ? 8 : 14) * rowHeight, maxHeight: Math.min(matches.length, touch ? 8 : 14) * rowHeight }}>
            <VirtualRows
              id={id}
              role="listbox"
              aria-label="Files"
              className="h-full"
              count={matches.length}
              rowHeight={rowHeight}
              reveal={cursor}
              render={(i, style) => {
                const { entry, hits } = matches[i];
                const { path, change } = entry;
                const at = new Set(hits);
                const base = path.length - baseName(path).length;
                const letters = (from: number, to: number) => [...path.slice(from, to)].map((ch, n) => (at.has(from + n) ? <b key={n} className="font-bold text-fg">{ch}</b> : ch));
                return (
                  <div
                    key={path}
                    id={`${id}-${i}`}
                    role="option"
                    aria-selected={i === cursor}
                    aria-label={path}
                    style={style}
                    onMouseMove={() => setCursor(i)}
                    onClick={() => pick(i)}
                    className={cx("flex cursor-pointer items-center gap-2 rounded-lg px-2.5 text-sm", i === cursor && "bg-fg/[0.06]")}
                  >
                    <FileIcon path={path} />
                    <span className={cx("max-w-full shrink-0 truncate", change && change !== "env" ? toneText(CHANGE[change].tone) : hits.length ? "text-muted" : "text-fg")}>{letters(base, path.length)}</span>
                    <span className="min-w-0 flex-1 truncate text-xs text-faint">{base ? letters(0, base - 1) : null}</span>
                    {recents && i === 0 ? <span className="shrink-0 text-xs text-faint">recently opened</span> : null}
                    {change ? <ChangeMark change={change} /> : null}
                  </div>
                );
              }}
            />
          </div>
        ) : (
          <p id={id} className="px-2 pt-2 pb-1 text-sm text-muted">
            No file matches “{q}”
          </p>
        )}
      </div>
    </div>,
    document.body,
  );
}
