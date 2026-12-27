// Open documents. Italic: a preview, replaced by the next click in a list.
import { useEffect, useRef, useState, type ReactNode } from "react";
import { useStore } from "../../store/store";
import { cx } from "../../components/ui";
import { IconX } from "../../components/icons";
import { docPath, isDirty, moveTab, tabHint, type Tab } from "./buffers";
import { FileIcon } from "./FileIcon";
import { keys } from "./keys";
import { ContextMenu, useContextMenu } from "./parts";
import { baseName } from "./tree";
import type { Workspace } from "./workspace";

export function tabTitle(t: Tab): { name: string; hint: string } {
  const { doc } = t;
  switch (doc.kind) {
    case "changes":
      return { name: "Changes", hint: "" };
    case "commit":
      return { name: doc.sha.slice(0, 7), hint: "commit" };
    case "diff":
      return { name: baseName(doc.path), hint: "changes" };
    case "file":
      return { name: baseName(doc.path), hint: doc.ref === "local" ? "" : "on origin" };
  }
}

export function TabStrip({ ws, onClose, actions }: { ws: Workspace; onClose: (ids: string[]) => void; actions?: ReactNode }) {
  const tabs = useStore(ws.store, (s) => s.tabs);
  const active = useStore(ws.store, (s) => s.active);
  const buffers = useStore(ws.store, (s) => s.buffers);
  const strip = useRef<HTMLDivElement>(null);
  const [menu, setMenu] = useState<{ x: number; y: number; id: string } | null>(null);
  const [drag, setDrag] = useState<{ id: string; over: number } | null>(null);
  useEffect(() => {
    strip.current?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [active]);
  const press = useContextMenu((at, target) => {
    const id = (target as HTMLElement).closest<HTMLElement>("[data-tab]")?.dataset.tab;
    if (id) setMenu({ ...at, id });
  });
  const choose = (id: string, keep = false) => ws.open(tabs.find((t) => t.id === id)!.doc, { keep });
  if (!tabs.length) return null;

  return (
    <div className="flex h-10 shrink-0 items-center gap-1 border-b border-line-soft bg-pane px-2 max-md:hidden">
      <div
        ref={strip}
        role="tablist"
        aria-label="Open files"
        {...press}
        // A wheel without a horizontal axis scrolls the strip too.
        onWheel={(e) => {
          if (!e.deltaX) e.currentTarget.scrollLeft += e.deltaY;
        }}
        className="scrollbar-none flex min-w-0 flex-1 items-center gap-1 overflow-x-auto py-1"
      >
        {tabs.map((t, i) => {
          const on = t.id === active;
          const path = docPath(t.doc);
          const dirty = !!path && (t.doc.kind === "diff" || (t.doc.kind === "file" && t.doc.ref === "local")) && isDirty(buffers[path]);
          const { name, hint } = tabTitle(t);
          const where = hint || tabHint(tabs, t);
          return (
            <div
              key={t.id}
              data-tab={t.id}
              className={cx(
                "group/tab relative flex h-7 shrink-0 items-center rounded-lg",
                on ? "bg-bg font-medium text-fg shadow-sheet outline -outline-offset-1 outline-line" : "text-muted hover:bg-fg/[0.045] hover:text-fg",
                drag && drag.over === i && drag.id !== t.id && "bg-fg/[0.08] outline -outline-offset-1 outline-line-strong",
              )}
              onMouseDown={(e) => {
                // Middle click closes; without this it would start scrolling.
                if (e.button === 1) e.preventDefault();
              }}
              onAuxClick={(e) => {
                if (e.button !== 1) return;
                e.preventDefault();
                onClose([t.id]);
              }}
              draggable
              onDragStart={(e) => {
                e.dataTransfer.effectAllowed = "move";
                e.dataTransfer.setData("text/plain", path ?? name);
                setDrag({ id: t.id, over: i });
              }}
              onDragOver={(e) => {
                if (!drag) return;
                e.preventDefault();
                if (drag.over !== i) setDrag({ ...drag, over: i });
              }}
              onDrop={(e) => {
                e.preventDefault();
                if (drag) ws.update((s) => ({ ...s, ...moveTab(s, drag.id, i) }));
                setDrag(null);
              }}
              onDragEnd={() => setDrag(null)}
            >
              <button
                type="button"
                role="tab"
                aria-selected={on}
                tabIndex={on ? 0 : -1}
                title={path ?? name}
                onClick={() => choose(t.id)}
                onDoubleClick={() => choose(t.id, true)}
                onKeyDown={(e) => {
                  const step = e.key === "ArrowRight" ? 1 : e.key === "ArrowLeft" ? -1 : 0;
                  if (!step) return;
                  e.preventDefault();
                  const next = tabs[(i + step + tabs.length) % tabs.length];
                  choose(next.id);
                  (strip.current?.querySelectorAll('[role="tab"]')[(i + step + tabs.length) % tabs.length] as HTMLElement | undefined)?.focus();
                }}
                className="flex h-full max-w-60 items-center gap-1.5 rounded-lg pr-7 pl-2.5 text-sm outline-none focus-visible:shadow-[inset_0_0_0_1px_var(--color-fg)]"
              >
                {path ? <FileIcon path={path} /> : null}
                <span className={cx("truncate", t.preview && "italic")}>{name}</span>
                {where ? <span className="shrink-0 truncate text-xs font-normal text-faint">{where}</span> : null}
              </button>
              <button
                type="button"
                tabIndex={-1}
                aria-label={`Close ${name}${dirty ? ", not saved" : ""}`}
                title={`Close (${keys("Alt+W")})`}
                onClick={() => onClose([t.id])}
                className={cx(
                  "group/x absolute right-1 flex size-5 items-center justify-center rounded-md text-faint hover:bg-fg/[0.08] hover:text-fg",
                  !on && !dirty && "opacity-0 group-hover/tab:opacity-100 focus-visible:opacity-100",
                )}
              >
                {dirty ? <span aria-hidden className="size-1.5 rounded-full bg-fg/75 group-hover/x:hidden" /> : null}
                <IconX size={13} className={cx(dirty && "hidden group-hover/x:block")} />
              </button>
            </div>
          );
        })}
      </div>
      {actions ? <div className="flex shrink-0 items-center gap-0.5 pl-1">{actions}</div> : null}
      {menu ? (
        <ContextMenu
          at={menu}
          label="Tab"
          onClose={() => setMenu(null)}
          actions={[
            { label: "Close", shortcut: keys("Alt+W"), onSelect: () => onClose([menu.id]) },
            { label: "Close others", disabled: tabs.length < 2, onSelect: () => onClose(tabs.filter((t) => t.id !== menu.id).map((t) => t.id)) },
            { label: "Close to the right", disabled: tabs.at(-1)?.id === menu.id, onSelect: () => onClose(tabs.slice(tabs.findIndex((t) => t.id === menu.id) + 1).map((t) => t.id)) },
            { label: "Close all", onSelect: () => onClose(tabs.map((t) => t.id)) },
            "separator",
            { label: "Keep open", disabled: !tabs.find((t) => t.id === menu.id)?.preview, onSelect: () => choose(menu.id, true) },
          ]}
        />
      ) : null}
    </div>
  );
}
