// The folder tree: preview on a click, keep on a double click, everything else from the keyboard or
// the right-click menu. Names are typed in place.
import { useEffect, useId, useMemo, useRef, useState, type KeyboardEvent, type MouseEvent, type ReactNode } from "react";
import type { CodeEntry, FileEdit } from "../../bindings";
import { errorMessage } from "../../api/client";
import { copyText } from "../../lib/clipboard";
import { notify } from "../../store/app";
import { useStore } from "../../store/store";
import { Button, cx, Modal, toneText } from "../../components/ui";
import { TextField } from "../../components/form";
import { IconArrowUp, IconChevron } from "../../components/icons";
import { FileIcon } from "./FileIcon";
import { keys, mod } from "./keys";
import { ChangeMark, ContextMenu, plural, useContextMenu, useTouch, VirtualRows, type Action } from "./parts";
import { ancestors, baseName, buildTree, CHANGE, dirName, flatten, isUnder, joinPath, nameProblem, stickyFolders, type TreeRow } from "./tree";
import type { Workspace } from "./workspace";

/** Let the browser open a new tab. */
const plainClick = (e: MouseEvent) => !(e.metaKey || e.ctrlKey || e.shiftKey || e.button);

type Naming = { what: "file" | "folder"; dir: string } | { what: "rename"; path: string; folder: boolean };
export type ExplorerHandle = { create: (what: "file" | "folder") => void; focus: () => void };

export function Explorer({
  ws,
  entries,
  conflicts,
  selected,
  editable,
  truncated,
  unsynced,
  hrefOf,
  onOpen,
  onDiff,
  onDiscard,
  handle,
}: {
  ws: Workspace;
  entries: CodeEntry[];
  /** Files an unfinished merge left conflicts in. */
  conflicts: ReadonlySet<string>;
  selected?: string;
  /** Files can be created, renamed and deleted. */
  editable: boolean;
  truncated: boolean;
  /** Files the Hub doesn't have as they are here, and whether that needs the user (amber). */
  unsynced?: ReadonlyMap<string, "added" | "modified" | "deleted">;
  hrefOf: (path: string) => string;
  onOpen: (path: string, how: "preview" | "keep") => void;
  /** What isn't committed in the file. */
  onDiff: (path: string) => void;
  /** Back to the last commit. */
  onDiscard: (entry: CodeEntry) => Promise<void>;
  handle: React.RefObject<ExplorerHandle | null>;
}) {
  const id = useId();
  const touch = useTouch();
  const rowHeight = touch ? 40 : 26;
  const expanded = useStore(ws.store, (s) => s.expanded);
  const folders = useStore(ws.store, (s) => s.folders);
  const root = useMemo(() => buildTree(entries, editable ? folders : []), [entries, folders, editable]);
  const rows = useMemo(() => flatten(root, expanded), [root, expanded]);
  const [cursorPath, setCursorPath] = useState(selected);
  const [byKeyboard, setByKeyboard] = useState(false);
  const [naming, setNaming] = useState<Naming | null>(null);
  const [deleting, setDeleting] = useState<TreeRow | null>(null);
  const [discarding, setDiscarding] = useState<CodeEntry | null>(null);
  const [menu, setMenu] = useState<{ x: number; y: number; row: TreeRow | null } | null>(null);
  const list = useRef<HTMLDivElement>(null);
  const typed = useRef({ text: "", at: 0 });
  const cursor = useMemo(() => rows.findIndex((r) => r.path === cursorPath), [rows, cursorPath]);

  useEffect(() => {
    if (selected) setCursorPath(selected);
  }, [selected]);

  const expand = (path: string, to: boolean) =>
    ws.update((s) => {
      const next = new Set(s.expanded);
      if (to) next.add(path);
      else next.delete(path);
      return { ...s, expanded: next };
    });

  const create = (what: "file" | "folder", near: TreeRow | null = rows[cursor] ?? null) => {
    const dir = !near ? "" : near.dir ? near.path : dirName(near.path);
    if (dir) ws.update((s) => ({ ...s, expanded: new Set([...s.expanded, dir, ...ancestors(dir)]) }));
    setNaming({ what, dir });
  };
  handle.current = { create: (what) => create(what), focus: () => list.current?.focus() };

  const save = async (edits: FileEdit[]) => {
    try {
      await ws.run(edits);
    } catch (e) {
      notify("error", errorMessage(e));
    }
  };

  const named = async (name: string) => {
    const n = naming!;
    setNaming(null);
    list.current?.focus();
    const clean = name.trim().replace(/^\/+|\/+$/g, "");
    if (!clean) return;
    if (n.what === "rename") {
      const to = joinPath(dirName(n.path), clean);
      if (to === n.path) return;
      setCursorPath(to);
      if (n.folder && !entries.some((e) => isUnder(e.path, n.path))) {
        ws.update((s) => ({ ...s, folders: s.folders.map((f) => (isUnder(f, n.path) ? to + f.slice(n.path.length) : f)) }));
      } else await save([{ op: "rename", from: n.path, to }]);
      return;
    }
    const path = joinPath(n.dir, clean);
    setCursorPath(path);
    if (n.what === "folder") {
      ws.update((s) => ({ ...s, folders: [...s.folders, path], expanded: new Set([...s.expanded, path, ...ancestors(path)]) }));
      return;
    }
    try {
      await ws.run([{ op: "write", path, text: "", base: null }]);
      onOpen(path, "keep");
    } catch (e) {
      notify("error", errorMessage(e));
    }
  };

  const remove = (r: TreeRow) => {
    if (r.dir && !entries.some((e) => isUnder(e.path, r.path))) ws.update((s) => ({ ...s, folders: s.folders.filter((f) => !isUnder(f, r.path)) }));
    else setDeleting(r);
  };

  const activate = (r: TreeRow, how: "preview" | "keep") => {
    setCursorPath(r.path);
    if (r.dir) expand(r.path, !r.open);
    else onOpen(r.path, how);
  };

  const jump = (letter: string) => {
    const now = Date.now();
    const t = typed.current;
    const same = t.text === letter;
    t.text = now - t.at > 800 || same ? letter : t.text + letter;
    t.at = now;
    const from = t.text.length > 1 ? cursor : cursor + 1;
    for (let i = 0; i < rows.length; i++) {
      const r = rows[(Math.max(0, from) + i) % rows.length];
      if (r.name.toLowerCase().startsWith(t.text)) return setCursorPath(r.path);
    }
  };

  const onKey = (e: KeyboardEvent) => {
    if (naming || e.target !== e.currentTarget) return;
    setByKeyboard(true);
    const r = rows[cursor];
    const page = Math.max(1, Math.floor((list.current?.clientHeight ?? 400) / rowHeight) - 1);
    const move = (i: number) => setCursorPath(rows[Math.max(0, Math.min(rows.length - 1, i))]?.path);
    if (r && editable && (e.key === "F2" || e.key === "Delete" || (mod(e) && e.key === "Backspace"))) {
      e.preventDefault();
      if (e.key === "F2") setNaming({ what: "rename", path: r.path, folder: !!r.dir });
      else remove(r);
      return;
    }
    if (r && mod(e) && e.key === "Enter") return onOpen(r.path, "keep");
    if (e.metaKey || e.ctrlKey || e.altKey) return;
    if (e.key === "ArrowDown") move(cursor + 1);
    else if (e.key === "ArrowUp") move(cursor < 0 ? 0 : cursor - 1);
    else if (e.key === "Home") move(0);
    else if (e.key === "End") move(rows.length - 1);
    else if (e.key === "PageDown") move(cursor + page);
    else if (e.key === "PageUp") move(cursor - page);
    else if (e.key.length === 1 && e.key !== " ") jump(e.key.toLowerCase());
    else if (!r) return;
    else if (e.key === "Enter") activate(r, "keep");
    else if (e.key === " ") activate(r, "preview");
    else if (e.key === "ArrowRight") {
      if (r.dir && !r.open) expand(r.path, true);
      else if (r.dir) move(cursor + 1);
    } else if (e.key === "ArrowLeft") {
      if (r.dir && r.open) expand(r.path, false);
      else if (r.parent >= 0) move(r.parent);
    } else return;
    e.preventDefault();
  };

  const press = useContextMenu((at, target) => {
    const i = Number((target as HTMLElement).closest<HTMLElement>("[data-row]")?.dataset.row ?? -1);
    const row = rows[i] ?? null;
    if (row) setCursorPath(row.path);
    setMenu({ ...at, row });
  });

  const copy = (text: string) => copyText(text).then((ok) => ok || notify("error", "This browser doesn't allow copying here"));
  const actions = (r: TreeRow | null): Action[] => {
    const deleted = !!r && !r.dir && r.entry.change === "deleted";
    const changed = r && !r.dir && r.entry.change && r.entry.change !== "env" ? r.entry : null;
    return [
      ...(editable
        ? ([
            { label: "New file", onSelect: () => create("file", r) },
            { label: "New folder", onSelect: () => create("folder", r) },
            ...(r ? (["separator"] as const) : []),
          ] satisfies Action[])
        : []),
      ...(r
        ? ([
            { label: "Copy path", onSelect: () => void copy(r.path) },
            { label: "Copy name", onSelect: () => void copy(baseName(r.path)) },
          ] satisfies Action[])
        : []),
      ...(changed
        ? ([
            "separator",
            { label: "Show changes", onSelect: () => onDiff(changed.path) },
            ...(editable ? [{ label: "Discard changes", danger: true, onSelect: () => setDiscarding(changed) }] : []),
          ] satisfies Action[])
        : []),
      ...(r && editable && !deleted
        ? ([
            "separator",
            { label: "Rename", shortcut: keys("F2"), onSelect: () => setNaming({ what: "rename", path: r.path, folder: !!r.dir }) },
            { label: "Delete", shortcut: keys("Delete"), danger: true, onSelect: () => remove(r) },
          ] satisfies Action[])
        : []),
    ];
  };

  // Where the name is being typed.
  const at = !naming ? -1 : naming.what === "rename" ? rows.findIndex((r) => r.path === naming.path) : naming.dir ? rows.findIndex((r) => r.path === naming.dir) + 1 : 0;
  const inserted = naming && naming.what !== "rename" ? 1 : 0;
  const rowAt = (i: number) => (inserted && i > at ? rows[i - 1] : rows[i]);

  /** The folders kept at the top, per set of them, until anything else changes. */
  const stuck = new Map<string, { height: number; node: ReactNode }>();
  const row = (r: TreeRow, i: number, style: React.CSSProperties, sticky = false): ReactNode => {
    const { depth } = r;
    const common = {
      "data-row": i,
      style: { ...style, left: 6, right: 6, top: Number(style.top) + 1, height: rowHeight - 2, paddingLeft: 4 + depth * 10 },
      className: cx(
        "flex cursor-pointer items-center gap-0.5 rounded-md pr-2.5 text-sm select-none pointer-coarse:text-base",
        !r.dir && r.path === selected ? "bg-fg/[0.085] font-medium text-fg" : "text-fg hover:bg-fg/[0.045]",
        i === cursor && byKeyboard && !sticky && "group-focus/tree:outline group-focus/tree:outline-fg/55 group-focus/tree:-outline-offset-1",
        i === cursor && !(r.path === selected) && "bg-fg/[0.045]",
      ),
    };
    const aria = sticky ? { "aria-hidden": true } : { id: `${id}-${i}`, role: "treeitem", "aria-level": depth + 1 };
    const guides = depth ? (
      <span aria-hidden className="pointer-events-none absolute inset-y-0 left-0">
        {Array.from({ length: depth }, (_, d) => (
          <i key={d} className="absolute inset-y-0 w-px bg-line-soft group-hover/tree:bg-line" style={{ left: 12 + d * 10 }} />
        ))}
      </span>
    ) : null;
    if (r.dir) {
      const { changes } = r.dir;
      return (
        <div key={sticky ? `s${i}` : r.path} {...common} {...aria} aria-label={r.name} aria-expanded={r.open} title={r.path} onClick={() => activate(r, "preview")}>
          {guides}
          <span className="flex w-4 shrink-0 justify-center">
            <IconChevron size={12} strokeWidth={2} className={cx("text-muted", r.open && "rotate-90")} />
          </span>
          <FileIcon path={r.path} kind="folder" open={r.open} className="mr-1.5" />
          <span className={cx("min-w-0 flex-1 truncate", !!changes && "text-warn")}>{r.name}</span>
          {changes && !r.open ? (
            <span className="w-4 shrink-0 text-center text-2xs text-warn" aria-label={plural(changes, "uncommitted file")} title={plural(changes, "uncommitted file")}>
              {changes}
            </span>
          ) : null}
        </div>
      );
    }
    const { change } = r.entry;
    const conflict = conflicts.has(r.path);
    return (
      <a
        key={r.path}
        {...common}
        {...aria}
        href={hrefOf(r.path)}
        tabIndex={-1}
        draggable={false}
        aria-label={conflict ? `${r.name}, conflicts` : change ? `${r.name}, ${CHANGE[change].label.toLowerCase()}` : r.name}
        aria-selected={r.path === selected}
        title={r.path}
        onClick={(e) => {
          if (!plainClick(e)) return;
          e.preventDefault();
          // Keeps the keyboard in the tree, as it was.
          list.current?.focus({ preventScroll: true });
          activate(r, "preview");
        }}
        onDoubleClick={() => activate(r, "keep")}
      >
        {guides}
        <span className="w-4 shrink-0" />
        <FileIcon path={r.path} className={cx("mr-1.5", change === "deleted" && "opacity-50")} />
        <span className={cx("min-w-0 flex-1 truncate", conflict ? "text-warn" : change && toneText(CHANGE[change].tone), change === "env" && "text-faint", change === "deleted" && "line-through")}>{r.name}</span>
        {conflict ? (
          <span title="Conflicts" className="w-4 shrink-0 text-center font-mono text-2xs font-bold text-warn">
            !
          </span>
        ) : change ? (
          <ChangeMark change={change} className="w-4" />
        ) : null}
        {unsynced?.has(r.path) ? (
          <span className="flex w-4 shrink-0 justify-center text-warn" title="Not synced to the Hub yet" aria-label="not synced yet">
            <IconArrowUp size={10} strokeWidth={2} />
          </span>
        ) : null}
      </a>
    );
  };

  return (
    <>
      <VirtualRows
        ref={list}
        role="tree"
        aria-label="Files"
        tabIndex={0}
        aria-activedescendant={cursor >= 0 ? `${id}-${cursor}` : undefined}
        onKeyDown={onKey}
        onMouseDown={() => setByKeyboard(false)}
        {...press}
        className="group/tree min-h-0 flex-1 outline-none focus-visible:shadow-none"
        count={rows.length + inserted}
        rowHeight={rowHeight}
        reveal={naming ? at : cursor}
        overlay={(top) => {
          const sticky = naming ? [] : stickyFolders(rows, top, rowHeight);
          const key = sticky.join();
          const kept = stuck.get(key);
          if (kept) return kept;
          const made = {
            height: sticky.length * rowHeight,
            node: sticky.length ? (
              <div className="relative border-b border-line-soft bg-pane max-md:bg-bg" style={{ height: sticky.length * rowHeight + 1 }}>
                {sticky.map((i, n) => row(rows[i], i, { position: "absolute", top: n * rowHeight, left: 0, right: 0, height: rowHeight }, true))}
              </div>
            ) : null,
          };
          stuck.set(key, made);
          return made;
        }}
        render={(i, style) => {
          if (naming && i === at) {
            const was = naming.what === "rename" ? rows[i] : null;
            const depth = was ? was.depth : naming.what !== "rename" && naming.dir ? rows[i - 1].depth + 1 : 0;
            const renaming = naming.what === "rename" ? naming.path : undefined;
            const dir = naming.what === "rename" ? dirName(naming.path) : naming.dir;
            return (
              <NameInput
                key="naming"
                style={{ ...style, left: 6, right: 6, paddingLeft: 4 + depth * 10 + 16 + 22 }}
                label={naming.what === "rename" ? "New name" : naming.what === "file" ? "File name" : "Folder name"}
                initial={renaming ? baseName(renaming) : ""}
                problem={(name) => nameProblem(joinPath(dir, name), entries, renaming)}
                onDone={(name) => void named(name)}
                onCancel={() => {
                  setNaming(null);
                  list.current?.focus();
                }}
              />
            );
          }
          return row(rowAt(i), inserted && i > at ? i - 1 : i, style);
        }}
      />
      {truncated ? <p className="shrink-0 border-t border-line-soft px-3 py-2 text-xs text-warn">Only the first {plural(entries.length, "file")} are listed.</p> : null}
      {menu ? <ContextMenu at={menu} label={menu.row?.name ?? "Files"} actions={actions(menu.row)} onClose={() => setMenu(null)} /> : null}
      {deleting ? <DeleteDialog row={deleting} entries={entries} onClose={() => setDeleting(null)} onDelete={() => save([{ op: "delete", path: deleting.path }])} /> : null}
      {discarding ? (
        <DiscardDialog
          entry={discarding}
          onClose={() => setDiscarding(null)}
          onDiscard={() => onDiscard(discarding).catch((e: unknown) => notify("error", errorMessage(e)))}
        />
      ) : null}
    </>
  );
}

function NameInput({
  style,
  label,
  initial,
  problem,
  onDone,
  onCancel,
}: {
  style: React.CSSProperties;
  label: string;
  initial: string;
  problem: (name: string) => string | null;
  onDone: (name: string) => void;
  onCancel: () => void;
}) {
  const [name, setName] = useState(initial);
  const input = useRef<HTMLInputElement>(null);
  const finished = useRef(false);
  const why = name.trim() && name !== initial ? problem(name.trim()) : null;
  useEffect(() => {
    const el = input.current!;
    el.focus();
    // The name without its extension, which rarely changes.
    const dot = initial.lastIndexOf(".");
    el.setSelectionRange(0, dot > 0 ? dot : initial.length);
  }, []);
  const finish = (save: boolean) => {
    if (finished.current) return;
    finished.current = true;
    if (save && name.trim() && !why) onDone(name);
    else onCancel();
  };
  return (
    <div style={{ ...style, "--control-h": "22px" } as React.CSSProperties} className="z-20 flex items-center pr-1 pointer-coarse:[--control-h:34px]!">
      <div className="relative w-full">
        <TextField
          ref={input}
          aria-label={label}
          spellCheck={false}
          autoCapitalize="off"
          autoComplete="off"
          invalid={!!why}
          value={name}
          onValue={setName}
          onBlur={() => finish(true)}
          onKeyDown={(e) => {
            e.stopPropagation();
            if (e.key === "Enter") finish(true);
            else if (e.key === "Escape") {
              e.preventDefault();
              finish(false);
            }
          }}
          inputClassName="px-1.5!"
        />
        {why ? (
          <p role="alert" className="absolute top-full right-0 left-0 z-10 mt-1 rounded-lg bg-overlay px-2 py-1 text-xs text-err shadow-pop">
            {why}
          </p>
        ) : null}
      </div>
    </div>
  );
}

function DeleteDialog({ row, entries, onClose, onDelete }: { row: TreeRow; entries: CodeEntry[]; onClose: () => void; onDelete: () => Promise<void> }) {
  const [busy, setBusy] = useState(false);
  const files = row.dir ? entries.filter((e) => isUnder(e.path, row.path) && e.change !== "deleted") : [row.entry];
  // Git can bring back what is committed, nothing else.
  const lost = files.filter((e) => !!e.change).length;
  return (
    <Modal
      size="sm"
      title={`Delete ${row.dir ? "the folder " : ""}“${baseName(row.path)}”?`}
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>Cancel</Button>
          <Button
            variant="danger"
            autoFocus
            busy={busy}
            onClick={() => {
              setBusy(true);
              void onDelete().finally(onClose);
            }}
          >
            Delete
          </Button>
        </>
      }
    >
      <p className="text-sm text-muted">
        {row.dir ? `${plural(files.length, "file")} in it. ` : ""}
        {lost === 0
          ? "The last commit still has it, so “Discard changes” in its menu brings it back."
          : row.dir
            ? `${plural(lost, "file has", "files have")} changes that are in no commit. They can't be brought back.`
            : "It has changes that are in no commit. They can't be brought back."}
      </p>
    </Modal>
  );
}

function DiscardDialog({ entry, onClose, onDiscard }: { entry: CodeEntry; onClose: () => void; onDiscard: () => Promise<unknown> }) {
  const name = baseName(entry.path);
  const added = entry.change === "added";
  const deleted = entry.change === "deleted";
  return (
    <Modal
      size="sm"
      title={added ? `Delete “${name}”?` : deleted ? `Bring back “${name}”?` : `Discard changes in “${name}”?`}
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>Cancel</Button>
          <Button
            variant={deleted ? "primary" : "danger"}
            autoFocus
            onClick={() => {
              void onDiscard();
              onClose();
            }}
          >
            {added ? "Delete" : deleted ? "Bring back" : "Discard"}
          </Button>
        </>
      }
    >
      <p className="text-sm text-muted">
        {added ? "It is new and in no commit, so it can't be brought back." : deleted ? "It will be as it is in the last commit." : "The file goes back to the last commit. The changes can't be brought back."}
      </p>
    </Modal>
  );
}
