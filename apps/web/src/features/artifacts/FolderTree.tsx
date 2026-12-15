// The folder as a tree: folders open and close, files open in the viewer. Files from the computer can be
// dropped on a folder (or anywhere: the top), and rows can be dragged into another folder.
import { useMemo, useState, type DragEvent, type KeyboardEvent, type ReactNode } from "react";
import type { ProjectId } from "../../bindings";
import { href } from "../../lib/router";
import { cx, Menu, type MenuItem } from "../../components/ui";
import { IconChevron } from "../../components/icons";
import { baseName, dirName, flatten, formatSize, type Folder, type Row } from "./files";
import { FileIcon } from "../code/FileIcon";
import { KindGlyph } from "./glyphs";

/** What a row being dragged carries. */
export const DRAG_TYPE = "application/x-turnout-artifact";

export type Drop = { files: File[] } | { path: string };

/** The folder a drag is over and what it carries, or null when it can't go there. */
export function readDrop(e: DragEvent): "files" | "move" | null {
  const types = [...e.dataTransfer.types];
  if (types.includes(DRAG_TYPE)) return "move";
  if (types.includes("Files")) return "files";
  return null;
}

export function takeDrop(e: DragEvent): Drop | null {
  const path = e.dataTransfer.getData(DRAG_TYPE);
  if (path) return { path };
  const files = [...e.dataTransfer.files];
  return files.length ? { files } : null;
}

export function FolderTree({
  projectId,
  root,
  open,
  selected,
  filtered,
  onToggle,
  onSelectFolder,
  onDrop,
  menuFor,
}: {
  projectId: ProjectId;
  root: Folder;
  open: ReadonlySet<string>;
  selected?: string;
  /** Searching: every folder is open. */
  filtered: boolean;
  onToggle: (path: string) => void;
  onSelectFolder: (path: string) => void;
  onDrop: (dir: string, what: Drop) => void;
  menuFor: (row: Row) => MenuItem[];
}) {
  const rows = useMemo(() => flatten(root, filtered ? "all" : open), [root, open, filtered]);
  const [over, setOver] = useState<string | null>(null);

  const dropProps = (dir: string): DropProps => ({
    onDragOver: (e: DragEvent) => {
      const what = readDrop(e);
      if (!what) return;
      e.preventDefault();
      e.stopPropagation();
      e.dataTransfer.dropEffect = what === "move" ? "move" : "copy";
      setOver(dir);
    },
    onDragLeave: (e: DragEvent) => {
      if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setOver((o) => (o === dir ? null : o));
    },
    onDrop: (e: DragEvent) => {
      const what = takeDrop(e);
      setOver(null);
      if (!what) return;
      e.preventDefault();
      e.stopPropagation();
      onDrop(dir, what);
    },
  });

  const onKey = (e: KeyboardEvent<HTMLDivElement>) => {
    const items = [...e.currentTarget.querySelectorAll<HTMLElement>("[data-row]")];
    const i = items.indexOf(document.activeElement as HTMLElement);
    const row = rows[i];
    const go = (n: number) => {
      e.preventDefault();
      items[Math.max(0, Math.min(items.length - 1, n))]?.focus();
    };
    if (e.key === "ArrowDown") go(i + 1);
    else if (e.key === "ArrowUp") go(i - 1);
    else if (e.key === "Home") go(0);
    else if (e.key === "End") go(items.length - 1);
    else if (row?.folder && e.key === "ArrowRight" && !row.open) (e.preventDefault(), onToggle(row.path));
    else if (row && e.key === "ArrowLeft") {
      if (row.folder && row.open && !filtered) (e.preventDefault(), onToggle(row.path));
      else go(rows.findIndex((r) => r.path === dirName(row.path)));
    }
  };

  return (
    <div
      role="tree"
      aria-label="Files"
      onKeyDown={onKey}
      {...dropProps("")}
      className={cx("min-h-full pb-6", over === "" && "bg-fg/[0.03] shadow-[inset_0_0_0_1px_var(--color-line-strong)]")}
    >
      {rows.map((r) => (
        <TreeRow key={r.path} row={r} projectId={projectId} selected={r.path === selected} over={!!r.folder && over === r.path} onToggle={onToggle} onSelectFolder={onSelectFolder} drop={dropProps(r.folder ? r.path : dirName(r.path))} menu={menuFor(r)} />
      ))}
    </div>
  );
}

type DropProps = { onDragOver: (e: DragEvent) => void; onDragLeave: (e: DragEvent) => void; onDrop: (e: DragEvent) => void };

function TreeRow({
  row,
  projectId,
  selected,
  over,
  onToggle,
  onSelectFolder,
  drop,
  menu,
}: {
  row: Row;
  projectId: ProjectId;
  selected: boolean;
  over: boolean;
  onToggle: (path: string) => void;
  onSelectFolder: (path: string) => void;
  drop: DropProps;
  menu: MenuItem[];
}) {
  const indent = { paddingLeft: 8 + row.depth * 14 };
  const common = {
    "data-row": "",
    role: "treeitem",
    "aria-label": row.name,
    "aria-selected": selected,
    draggable: true,
    onDragStart: (e: DragEvent) => {
      e.dataTransfer.setData(DRAG_TYPE, row.path);
      e.dataTransfer.effectAllowed = "move";
    },
    style: indent,
    className: cx(
      "flex h-7 min-w-0 flex-1 items-center gap-1.5 pr-1 text-sm outline-none pointer-coarse:h-10 focus-visible:shadow-[inset_0_0_0_2px_var(--color-fg)]",
      selected ? "text-fg" : "text-muted hover:text-fg",
    ),
  };
  let label: ReactNode;
  if (row.folder) {
    label = (
      <button
        type="button"
        {...common}
        aria-expanded={row.open}
        onClick={() => {
          onToggle(row.path);
          onSelectFolder(row.path);
        }}
      >
        <IconChevron size={12} className={cx("shrink-0 text-faint transition-transform duration-150", row.open && "rotate-90")} />
        <FileIcon path={row.path} kind="folder" open={row.open} className="shrink-0" />
        <span className="min-w-0 flex-1 truncate text-left">{row.name}</span>
        <span className="shrink-0 text-xs text-faint tabular-nums group-hover/row:hidden group-focus-within/row:hidden pointer-coarse:hidden">{formatSize(row.folder.size)}</span>
      </button>
    );
  } else {
    label = (
      <a {...common} href={href({ name: "artifacts", projectId, path: row.path })} title={row.file.title && row.file.title !== row.name ? row.file.title : undefined}>
        <span className="w-3 shrink-0" />
        {row.file.kind === "plan" ? <KindGlyph kind="plan" className="shrink-0 text-faint" /> : <FileIcon path={row.path} className="shrink-0" />}
        <span className={cx("min-w-0 flex-1 truncate", selected && "font-medium")}>{row.name}</span>
        <span className="shrink-0 text-xs text-faint tabular-nums group-hover/row:hidden group-focus-within/row:hidden pointer-coarse:hidden">{formatSize(row.file.size)}</span>
      </a>
    );
  }
  return (
    <div
      {...drop}
      className={cx(
        "group/row relative flex items-center",
        selected ? "bg-fg/[0.07]" : "hover:bg-fg/[0.04]",
        over && "bg-fg/[0.07] shadow-[inset_0_0_0_1px_var(--color-fg)]",
      )}
    >
      {label}
      <span className="hidden shrink-0 pr-1 group-focus-within/row:flex group-hover/row:flex pointer-coarse:flex">
        <Menu items={menu} size="xs" label={`Actions for ${baseName(row.path)}`} />
      </span>
    </div>
  );
}
