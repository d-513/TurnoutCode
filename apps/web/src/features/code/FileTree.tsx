// Left side of the code browser: "Go to file" and the folder tree.
import { useDeferredValue, useEffect, useId, useMemo, useRef, useState, type KeyboardEvent, type MouseEvent } from "react";
import type { CodeEntry } from "../../bindings";
import { cx, Dot, inputCls, Kbd, toneText } from "../../components/ui";
import { IconChevron, IconFile, IconFolder, IconSearch } from "../../components/icons";
import { ChangeMark, plural, VirtualRows } from "./parts";
import { ancestors, baseName, buildTree, CHANGE, flatten, searchFiles, type Match, type TreeRow } from "./tree";

const coarse = () => window.matchMedia("(pointer: coarse)").matches;
/** Let the browser open a new tab. */
const plainClick = (e: MouseEvent) => !(e.metaKey || e.ctrlKey || e.shiftKey || e.button);

export function FileTree({
  entries,
  truncated,
  selected,
  hrefOf,
  onOpen,
  focusFilter,
  onFilterFocused,
}: {
  entries: CodeEntry[];
  truncated: boolean;
  selected?: string;
  hrefOf: (path: string) => string;
  onOpen: (path: string) => void;
  /** Asks for the filter to be focused, once. */
  focusFilter: boolean;
  onFilterFocused: () => void;
}) {
  const [query, setQuery] = useState("");
  const q = useDeferredValue(query.trim());
  const [cursor, setCursor] = useState(0);
  const input = useRef<HTMLInputElement>(null);
  const listId = useId();
  const matches = useMemo(() => (q ? searchFiles(entries, q) : []), [entries, q]);
  const rowHeight = coarse() ? 40 : 28;

  useEffect(() => {
    if (!focusFilter) return;
    input.current?.focus();
    onFilterFocused();
  }, [focusFilter]);

  const open = (path: string) => {
    setQuery("");
    onOpen(path);
  };
  const onKey = (e: KeyboardEvent) => {
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      if (matches.length) setCursor((c) => (c + (e.key === "ArrowDown" ? 1 : -1) + matches.length) % matches.length);
    } else if (e.key === "Enter" && matches[cursor]) {
      open(matches[cursor].entry.path);
      input.current?.blur();
    } else if (e.key === "Escape") {
      if (query) setQuery("");
      else input.current?.blur();
    }
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="relative shrink-0 p-2">
        <IconSearch size={13} className="pointer-events-none absolute top-1/2 left-4 -translate-y-1/2 text-faint" />
        <input
          ref={input}
          role="combobox"
          aria-label="Go to file"
          aria-expanded={!!q}
          aria-controls={listId}
          aria-activedescendant={q && matches[cursor] ? `${listId}-${cursor}` : undefined}
          placeholder="Go to file"
          value={query}
          onChange={(e) => {
            setQuery(e.target.value);
            setCursor(0);
          }}
          onKeyDown={onKey}
          spellCheck={false}
          autoCapitalize="off"
          autoComplete="off"
          className={cx(inputCls, "h-8 pr-8 pl-7 text-xs max-md:h-9")}
        />
        {!query ? (
          <span aria-hidden className="absolute top-1/2 right-3.5 -translate-y-1/2 max-md:hidden">
            <Kbd>T</Kbd>
          </span>
        ) : null}
      </div>
      {q ? (
        matches.length ? (
          <VirtualRows
            id={listId}
            role="listbox"
            aria-label="Matching files"
            className="min-h-0 flex-1 px-2"
            count={matches.length}
            rowHeight={rowHeight}
            reveal={cursor}
            render={(i, style) => (
              <MatchRow
                key={matches[i].entry.path}
                id={`${listId}-${i}`}
                match={matches[i]}
                active={i === cursor}
                style={style}
                href={hrefOf(matches[i].entry.path)}
                onHover={() => setCursor(i)}
                onOpen={() => open(matches[i].entry.path)}
              />
            )}
          />
        ) : (
          <p id={listId} className="px-4 py-2 text-xs text-faint">
            No file matches “{q}”
          </p>
        )
      ) : (
        <Tree entries={entries} selected={selected} rowHeight={rowHeight} hrefOf={hrefOf} onOpen={onOpen} />
      )}
      {truncated ? (
        <p className="shrink-0 border-t border-line px-4 py-2 text-2xs leading-4 text-warn">Only the first {plural(entries.length, "file")} are listed.</p>
      ) : null}
    </div>
  );
}

function MatchRow({
  id,
  match,
  active,
  style,
  href,
  onHover,
  onOpen,
}: {
  id: string;
  match: Match;
  active: boolean;
  style: React.CSSProperties;
  href: string;
  onHover: () => void;
  onOpen: () => void;
}) {
  const { path, change } = match.entry;
  const hits = new Set(match.hits);
  const base = path.length - baseName(path).length;
  const letters = (from: number, to: number) =>
    [...path.slice(from, to)].map((ch, i) => (hits.has(from + i) ? <b key={i} className="font-semibold text-accent-soft">{ch}</b> : ch));
  return (
    <a
      id={id}
      role="option"
      aria-selected={active}
      aria-label={path}
      tabIndex={-1}
      href={href}
      title={path}
      style={style}
      onMouseMove={onHover}
      onClick={(e) => {
        if (!plainClick(e)) return;
        e.preventDefault();
        onOpen();
      }}
      className={cx("flex items-center gap-2 rounded-md px-2 text-xs", active && "bg-white/[0.06]")}
    >
      <span className={cx("max-w-full shrink-0 truncate text-fg", change === "deleted" && "line-through decoration-err/60")}>{letters(base, path.length)}</span>
      <span className="min-w-0 flex-1 truncate text-2xs text-faint">{base ? letters(0, base - 1) : null}</span>
      {change ? <ChangeMark change={change} /> : null}
    </a>
  );
}

function Tree({
  entries,
  selected,
  rowHeight,
  hrefOf,
  onOpen,
}: {
  entries: CodeEntry[];
  selected?: string;
  rowHeight: number;
  hrefOf: (path: string) => string;
  onOpen: (path: string) => void;
}) {
  const id = useId();
  const root = useMemo(() => buildTree(entries), [entries]);
  const [open, setOpen] = useState<ReadonlySet<string>>(() => new Set(selected ? ancestors(selected) : []));
  const rows = useMemo(() => flatten(root, open), [root, open]);
  const [cursorPath, setCursorPath] = useState(selected);
  const cursor = rows.findIndex((r) => r.path === cursorPath);

  useEffect(() => {
    if (!selected) return;
    setOpen((o) => new Set([...o, ...ancestors(selected)]));
    setCursorPath(selected);
  }, [selected]);

  const toggle = (path: string, to = !open.has(path)) =>
    setOpen((o) => {
      const next = new Set(o);
      if (to) next.add(path);
      else next.delete(path);
      return next;
    });
  const activate = (r: TreeRow) => {
    setCursorPath(r.path);
    if (r.dir) toggle(r.path);
    else onOpen(r.path);
  };
  const onKey = (e: KeyboardEvent) => {
    const r = rows[cursor];
    const move = (i: number) => setCursorPath(rows[Math.max(0, Math.min(rows.length - 1, i))]?.path);
    if (e.metaKey || e.ctrlKey || e.altKey) return;
    if (e.key === "ArrowDown") move(cursor + 1);
    else if (e.key === "ArrowUp") move(cursor < 0 ? 0 : cursor - 1);
    else if (e.key === "Home") move(0);
    else if (e.key === "End") move(rows.length - 1);
    else if (!r) return;
    else if (e.key === "Enter" || e.key === " ") activate(r);
    else if (e.key === "ArrowRight") {
      if (r.dir && !r.open) toggle(r.path, true);
      else if (r.dir) move(cursor + 1);
    } else if (e.key === "ArrowLeft") {
      if (r.dir && r.open) toggle(r.path, false);
      else {
        let up = cursor;
        while (up > 0 && rows[up].depth >= r.depth) up--;
        move(up);
      }
    } else return;
    e.preventDefault();
  };

  return (
    <VirtualRows
      role="tree"
      aria-label="Files"
      tabIndex={0}
      aria-activedescendant={cursor >= 0 ? `${id}-${cursor}` : undefined}
      onKeyDown={onKey}
      className="group/tree min-h-0 flex-1 px-2 pb-2 outline-none focus-visible:shadow-none"
      count={rows.length}
      rowHeight={rowHeight}
      reveal={cursor}
      render={(i, style) => {
        const r = rows[i];
        const on = !r.dir && r.path === selected;
        const cls = cx(
          "flex cursor-pointer items-center gap-1.5 rounded-md pr-2 text-xs select-none max-md:text-sm",
          on ? "bg-white/[0.07] text-fg" : "text-muted hover:bg-white/[0.04] hover:text-fg",
          i === cursor && "group-focus-visible/tree:ring-1 group-focus-visible/tree:ring-accent/70 group-focus-visible/tree:ring-inset",
        );
        const common = {
          id: `${id}-${i}`,
          role: "treeitem",
          "aria-level": r.depth + 1,
          style: { ...style, paddingLeft: 6 + r.depth * 14 },
          className: cls,
        };
        if (r.dir) {
          return (
            <div key={r.path} {...common} aria-label={r.name} aria-expanded={r.open} title={r.path} onClick={() => activate(r)}>
              <IconChevron size={12} className={cx("shrink-0 text-ghost transition-transform duration-100", r.open && "rotate-90")} />
              <IconFolder size={14} className="shrink-0 text-faint" />
              <span className="min-w-0 flex-1 truncate">{r.name}</span>
              {r.dir.changes ? <Dot tone="warn" className="mr-0.5 size-1.5 opacity-80" label={plural(r.dir.changes, "uncommitted file")} /> : null}
            </div>
          );
        }
        const { change } = r.entry;
        return (
          <a
            key={r.path}
            {...common}
            href={hrefOf(r.path)}
            tabIndex={-1}
            aria-label={change ? `${r.name}, ${CHANGE[change].label.toLowerCase()}` : r.name}
            aria-selected={on}
            title={r.path}
            onClick={(e) => {
              if (!plainClick(e)) return;
              e.preventDefault();
              activate(r);
            }}
          >
            <IconFile size={13} className="ml-[18px] shrink-0 text-ghost" />
            <span
              className={cx(
                "min-w-0 flex-1 truncate",
                change && toneText(CHANGE[change].tone),
                change === "env" && "text-faint",
                change === "deleted" && "line-through opacity-80",
              )}
            >
              {r.name}
            </span>
            {change ? <ChangeMark change={change} className="w-3" /> : null}
          </a>
        );
      }}
    />
  );
}
