// The tabs the user has open in a project (`lib/tabs.ts` rules, `store/tabs.ts` state), like an editor's.
//  * Desk: a strip under the top bar (`TabStrip`). A tab opens when you go to a place (a chat from the sidebar or the
//    timeline, Code, Terminal, Application, Artifacts, a chat's Screen or Browser, a new chat) and closes when you
//    close it: × (on hover and on the active one), a middle click, the keys of `lib/tabs.ts::tabKey`, or the right-click
//    menu (Close, Close others, Close to the right, Close all). One click opens a preview (italic), which the next
//    place replaces until you work in it, double click it or drag it. Drag or Ctrl/Alt+Shift+PgUp/PgDn reorders. Too
//    many scroll sideways, the active one kept in view, and "…" lists them all. A tab names its branch only when the
//    open tabs are on more than one.
//  * Phone: no strip. The page's title in the bar opens a sheet (`PlaceMenu`) of the open tabs, each with ×, then the
//    places of the branch you are on to open (the chat's screen and browser, New chat, Code, Terminal, Application).
// The Timeline is the project's home, never a tab: closing the last tab goes there.
import { useEffect, useLayoutEffect, useMemo, useRef, useState, type DragEvent, type KeyboardEvent as ReactKeyboardEvent, type MouseEvent as ReactMouseEvent, type ReactNode } from "react";
import type { Block } from "../bindings";
import { href, parseRoute, type Route } from "../lib/router";
import { branchOfRoute, branchPlaces, type Place } from "../lib/places";
import { close, closeAll, closeOthers, closeToTheRight, keep, move, nth, open, placeOf, prune, shift, spansBranches, step, tabKey, type Closed, type Strip, type Tab } from "../lib/tabs";
import { getStrip, takeHandOver, updateStrip, useStrip } from "../store/tabs";
import { useApp } from "../store/app";
import { screenLine } from "../features/blocks/desktopView";
import { browserLine } from "../features/blocks/browserView";
import { useProjectChats } from "../store/chats";
import { isMac, isTauri } from "../lib/tauri";
import { StatusMark } from "./status";
import { cx, Tooltip } from "./ui";
import { Popover } from "./Popover";
import { BranchName } from "./BranchName";
import { IconArtifacts } from "../features/artifacts/glyphs";
import { IconApp, IconChat, IconChevronDown, IconCode, IconGlobe, IconMonitor, IconMore, IconPlus, IconTerminal, IconX } from "./icons";

/** What a tab shows: its words, the chat it belongs to, its branch. */
export type TabView = Tab & { label: string; /** The chat a screen or browser is of. */ of?: string; block?: Block; branchName?: string };

/** The branch the route is about, the places to open there (phone), and the project's open tabs, kept in step with the address. */
export function useTabs(route: Route, projectId: string | undefined) {
  const blockId = route.name === "block" ? route.blockId : undefined;
  const detail = useApp((s) => (blockId ? s.details[blockId] : undefined));
  const graph = useApp((s) => (projectId ? s.graphs[projectId] : undefined));
  const defaultBranch = useApp((s) => (projectId ? s.projects?.find((p) => p.id === projectId)?.default_branch : undefined));
  const details = useApp((s) => s.details);
  const chats = useProjectChats(projectId);
  const strip = useStrip(projectId);
  const branch = branchOfRoute(route, { chatBranch: detail?.block.branch, defaultBranch });
  const screen = detail?.desktop ? screenLine(detail.desktop) : undefined;
  const browser = detail?.browser ? browserLine(detail.browser) : undefined;
  // Route objects are made anew on every render: the address is what changes.
  const at = href(route);

  // Going somewhere opens (or finds) its tab. Code without a branch waits for the project's default one.
  const waits = (route.name === "code" || route.name === "terminal") && !route.branch && !defaultBranch;
  useEffect(() => {
    if (!projectId || waits) return;
    const place = placeOf(parseRoute(at), { defaultBranch });
    updateStrip(projectId, (s) => open(s, place, { handOver: takeHandOver() }));
  }, [projectId, at, defaultBranch, waits]);

  // A deleted chat or branch takes its tabs along (once the project's graph says what there is).
  useEffect(() => {
    if (!projectId || !graph) return;
    const ids = new Set(chats.map((c) => c.id));
    for (const d of Object.values(details)) if (d.block.project_id === projectId) ids.add(d.block.id);
    const branches = new Set(graph.lanes.map((l) => l.branch));
    updateStrip(projectId, (s) => prune(s, { chats: ids, branches }));
  }, [projectId, graph, chats, details]);

  const views = useMemo(() => {
    const byId = new Map(chats.map((c) => [c.id, c]));
    return strip.tabs.map((t): TabView => {
      const block = t.chat ? (byId.get(t.chat) ?? details[t.chat]?.block) : undefined;
      const title = block?.title || (block ? "Untitled chat" : "Chat");
      const branchName = block?.branch ?? t.branch;
      const label = LABEL[t.kind] ?? title;
      return { ...t, label, block, branchName, ...(t.kind === "screen" || t.kind === "browser" ? { of: title } : {}) };
    });
  }, [strip.tabs, chats, details]);

  const places = useMemo(() => (projectId && branch ? branchPlaces({ projectId, branch, route: parseRoute(at), screen, browser }) : null), [projectId, branch, at, screen, browser]);
  return { strip, views, branch, places };
}

const LABEL: Partial<Record<Tab["kind"], string>> = {
  screen: "Screen",
  browser: "Browser",
  "new-chat": "New chat",
  code: "Code",
  terminal: "Terminal",
  app: "Application",
  artifacts: "Artifacts",
  trial: "Try",
};

/** Close some tabs, and if the open one was among them go to its neighbour, else to the project's Timeline. */
export function closeTabs(projectId: string, how: (s: Strip) => Closed) {
  const c = how(getStrip(projectId));
  updateStrip(projectId, () => c.strip);
  if (c.go) location.hash = c.go;
  else if (c.home) location.hash = href({ name: "project", projectId });
}

/** The strip's keys (`lib/tabs.ts::tabKey`) while inside a project. */
export function useTabKeys(projectId: string | undefined) {
  useEffect(() => {
    if (!projectId) return;
    const app = isTauri();
    const mac = isMac();
    const onKey = (e: KeyboardEvent) => {
      const t = e.target instanceof HTMLElement ? e.target : null;
      const k = tabKey(e, { app, mac, terminal: !!t?.closest(".xterm") });
      if (!k) return;
      const s = getStrip(projectId);
      if (!s.tabs.length) return;
      e.preventDefault();
      e.stopPropagation();
      if ("close" in k) {
        if (s.active) closeTabs(projectId, (x) => close(x, x.active!));
      } else if ("shift" in k) updateStrip(projectId, (x) => shift(x, k.shift));
      else {
        const to = "step" in k ? step(s, k.step) : nth(s, k.nth);
        if (to) location.hash = to.href;
      }
    };
    // Before a terminal or an editor takes the key.
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [projectId]);
}

/** Working in a preview tab keeps it: typing, or pressing a button on its page. */
export function keepOnWork(projectId: string | undefined) {
  return {
    onInput: () => projectId && updateStrip(projectId, (s) => keep(s)),
    onClickCapture: (e: ReactMouseEvent) => {
      if (projectId && (e.target as HTMLElement).closest?.("button,[role=button]")) updateStrip(projectId, (s) => keep(s));
    },
  };
}

const ICON: Record<Tab["kind"], ReactNode> = {
  chat: <IconChat size={16} />,
  screen: <IconMonitor size={16} />,
  browser: <IconGlobe size={16} />,
  "new-chat": <IconPlus size={16} />,
  code: <IconCode size={16} />,
  terminal: <IconTerminal size={16} />,
  app: <IconApp size={16} />,
  artifacts: <IconArtifacts size={16} />,
  trial: <IconChat size={16} />,
};

/** "Screen · Fix the login loop": what a tab is called in words (tooltips, menus, ×'s label). */
const fullName = (t: TabView) => (t.of ? `${t.label} · ${t.of}` : t.label);

/** The strip under the top bar (desk). */
export function TabStrip({ projectId, strip, views }: { projectId: string; strip: Strip; views: TabView[] }) {
  const nav = useRef<HTMLElement>(null);
  const [menu, setMenu] = useState<{ key: string; x: number; y: number } | null>(null);
  const [all, setAll] = useState(false);
  const [over, setOver] = useState(false);
  const [drag, setDrag] = useState<{ key: string; to: number | null } | null>(null);
  const allAnchor = useRef<HTMLButtonElement>(null);
  const showBranch = spansBranches(views.map((v) => v.branchName));

  // The active tab stays in view (without `scrollIntoView`, which would scroll the page too).
  useLayoutEffect(() => {
    const el = nav.current;
    const tab = el?.querySelector<HTMLElement>('[aria-current="page"]')?.closest<HTMLElement>("[data-tab]");
    if (!el || !tab) return;
    const t = tab.getBoundingClientRect();
    const n = el.getBoundingClientRect();
    if (t.left < n.left) el.scrollLeft += t.left - n.left - 8;
    else if (t.right > n.right) el.scrollLeft += t.right - n.right + 8;
    // Again when the words change (titles come in after the tabs), not when a status does.
  }, [strip.active, views.map((v) => `${v.label}${v.of ?? ""}${showBranch ? v.branchName : ""}`).join("\n")]);

  // "…" only when they don't all fit.
  useEffect(() => {
    const el = nav.current;
    if (!el) return;
    const check = () => setOver(el.scrollWidth > el.clientWidth + 1);
    check();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(check);
    ro.observe(el);
    for (const c of el.children) ro.observe(c);
    return () => ro.disconnect();
  }, [views]);

  const onDragOver = (e: DragEvent, i: number) => {
    if (!drag) return;
    e.preventDefault();
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    const to = e.clientX < r.left + r.width / 2 ? i : i + 1;
    if (to !== drag.to) setDrag({ ...drag, to });
  };
  const onDrop = (e: DragEvent) => {
    if (!drag || drag.to === null) return;
    e.preventDefault();
    updateStrip(projectId, (s) => move(s, drag.key, drag.to!));
    setDrag(null);
  };

  if (!views.length) return null;
  const menuTab = menu ? views.find((v) => v.key === menu.key) : undefined;
  return (
    <div className="hidden h-9 shrink-0 items-stretch border-b border-line bg-bg pr-2 pl-1 desk:flex">
      <nav
        ref={nav}
        aria-label="Open tabs"
        onDrop={onDrop}
        onDragOver={(e) => drag && e.preventDefault()}
        className="scrollbar-none flex min-w-0 flex-1 items-stretch overflow-x-auto overscroll-x-contain"
      >
        {views.map((t, i) => (
          <TabItem
            key={t.key}
            tab={t}
            current={t.key === strip.active}
            showBranch={showBranch}
            dropBefore={drag?.to === i && drag.key !== t.key}
            dropAfter={i === views.length - 1 && drag?.to === views.length}
            onClose={() => closeTabs(projectId, (s) => close(s, t.key))}
            onKeep={() => updateStrip(projectId, (s) => keep(s, t.key))}
            onMenu={(x, y) => setMenu({ key: t.key, x, y })}
            onDragStart={(e) => {
              e.dataTransfer.effectAllowed = "move";
              e.dataTransfer.setData("text/x-turnout-tab", t.key);
              setDrag({ key: t.key, to: null });
            }}
            onDragEnd={() => setDrag(null)}
            onDragOver={(e) => onDragOver(e, i)}
          />
        ))}
      </nav>
      {over ? (
        <Tooltip content="All open tabs" side="bottom" className="shrink-0 items-center">
          <button
            ref={allAnchor}
            type="button"
            aria-label={`All open tabs (${views.length})`}
            aria-expanded={all}
            onClick={() => setAll((o) => !o)}
            className="ml-1 flex size-7 items-center justify-center self-center rounded-md text-muted transition-colors hover:bg-fg/[0.05] hover:text-fg"
          >
            <IconMore size={15} />
          </button>
        </Tooltip>
      ) : null}
      {all ? (
        <Popover anchor={allAnchor} align="end" onClose={() => setAll(false)} className="w-[24rem]">
          <OpenList projectId={projectId} strip={strip} views={views} showBranch={showBranch} onPick={() => setAll(false)} />
        </Popover>
      ) : null}
      {menu && menuTab ? <TabMenu projectId={projectId} tab={menuTab} strip={strip} at={menu} onClose={() => setMenu(null)} /> : null}
    </div>
  );
}

function TabItem({
  tab: t,
  current,
  showBranch,
  dropBefore,
  dropAfter,
  onClose,
  onKeep,
  onMenu,
  onDragStart,
  onDragEnd,
  onDragOver,
}: {
  tab: TabView;
  current: boolean;
  showBranch: boolean;
  dropBefore: boolean;
  dropAfter: boolean;
  onClose: () => void;
  onKeep: () => void;
  onMenu: (x: number, y: number) => void;
  onDragStart: (e: DragEvent) => void;
  onDragEnd: () => void;
  onDragOver: (e: DragEvent) => void;
}) {
  return (
    <span
      data-tab={t.key}
      onDragOver={onDragOver}
      className={cx(
        "group relative flex max-w-[20rem] shrink-0 items-stretch",
        dropBefore && "before:absolute before:inset-y-1.5 before:left-0 before:border-l-2 before:border-fg",
        dropAfter && "after:absolute after:inset-y-1.5 after:right-0 after:border-r-2 after:border-fg",
      )}
    >
      <a
        href={t.href}
        draggable
        onDragStart={onDragStart}
        onDragEnd={onDragEnd}
        aria-current={current ? "page" : undefined}
        title={fullName(t) + (t.branchName ? ` (${t.branchName})` : "") + (t.preview ? ". Preview: double click to keep it open" : "")}
        data-preview={t.preview ? "" : undefined}
        onDoubleClick={onKeep}
        onMouseDown={(e) => e.button === 1 && e.preventDefault()}
        onAuxClick={(e) => {
          if (e.button !== 1) return;
          e.preventDefault();
          onClose();
        }}
        onContextMenu={(e) => {
          e.preventDefault();
          const r = e.currentTarget.getBoundingClientRect();
          // The menu key opens it at the tab, a click where the pointer is.
          onMenu(e.clientX || r.left, e.clientY || r.bottom);
        }}
        className={cx(
          "relative flex min-w-0 items-center gap-2 pr-7 pl-2.5 text-sm whitespace-nowrap transition-colors outline-none focus-visible:bg-fg/[0.05]",
          current ? "font-medium text-fg after:absolute after:right-2 after:bottom-0 after:left-2 after:h-0.5 after:bg-fg" : "text-muted hover:text-fg",
          t.preview && "italic",
        )}
      >
        {t.kind === "chat" && t.block ? <StatusMark status={t.block.status} label={false} className="w-3 shrink-0" /> : null}
        <span data-label className="min-w-0 truncate">
          {t.label}
          {t.of ? <span className="text-faint"> · {t.of}</span> : null}
        </span>
        {showBranch && t.branchName ? <BranchName name={t.branchName} size={11} className="max-w-[8rem] shrink-[3] text-2xs font-normal text-faint not-italic" /> : null}
      </a>
      <button
        type="button"
        aria-label={`Close ${fullName(t)}`}
        onClick={onClose}
        className={cx(
          "absolute inset-y-0 right-1.5 my-auto flex size-5 items-center justify-center rounded text-faint transition-colors hover:bg-fg/[0.08] hover:text-fg focus-visible:opacity-100",
          current ? "opacity-100" : "opacity-0 group-hover:opacity-100",
        )}
      >
        <IconX size={12} />
      </button>
    </span>
  );
}

type MenuEntry = { label: string; onSelect: () => void; disabled?: boolean } | "separator";

function TabMenu({ projectId, tab, strip, at, onClose }: { projectId: string; tab: TabView; strip: Strip; at: { x: number; y: number }; onClose: () => void }) {
  const anchor = useRef<HTMLSpanElement>(null);
  const box = useRef<HTMLDivElement>(null);
  useEffect(() => {
    box.current?.querySelector<HTMLElement>('[role="menuitem"]:not(:disabled)')?.focus();
  }, []);
  const i = strip.tabs.findIndex((t) => t.key === tab.key);
  const items: MenuEntry[] = [
    ...(tab.preview ? [{ label: "Keep open", onSelect: () => updateStrip(projectId, (s) => keep(s, tab.key)) }, "separator" as const] : []),
    { label: "Close", onSelect: () => closeTabs(projectId, (s) => close(s, tab.key)) },
    { label: "Close others", disabled: strip.tabs.length < 2, onSelect: () => closeTabs(projectId, (s) => closeOthers(s, tab.key)) },
    { label: "Close to the right", disabled: i === strip.tabs.length - 1, onSelect: () => closeTabs(projectId, (s) => closeToTheRight(s, tab.key)) },
    { label: "Close all", onSelect: () => closeTabs(projectId, closeAll) },
  ];
  const onKey = (e: ReactKeyboardEvent) => {
    if (e.key === "Tab") return onClose();
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
    e.preventDefault();
    const els = [...(box.current?.querySelectorAll<HTMLElement>('[role="menuitem"]:not(:disabled)') ?? [])];
    const k = els.indexOf(document.activeElement as HTMLElement);
    els[(k + (e.key === "ArrowDown" ? 1 : -1) + els.length) % els.length]?.focus();
  };
  return (
    <>
      <span ref={anchor} aria-hidden className="pointer-events-none fixed size-px" style={{ left: at.x, top: at.y }} />
      <Popover anchor={anchor} onClose={onClose} className="min-w-48">
        <div ref={box} role="menu" aria-label={fullName(tab)} onKeyDown={onKey}>
          {items.map((it, k) =>
            it === "separator" ? (
              <div key={k} className="my-1 border-t border-line" />
            ) : (
              <button
                key={k}
                type="button"
                role="menuitem"
                disabled={it.disabled}
                onClick={() => {
                  onClose();
                  it.onSelect();
                }}
                className="flex h-8 w-full items-center rounded-md px-2 text-left text-sm text-fg outline-none hover:bg-fg/[0.06] focus-visible:bg-fg/[0.06] focus-visible:shadow-none disabled:opacity-40"
              >
                {it.label}
              </button>
            ),
          )}
        </div>
      </Popover>
    </>
  );
}

/** Every open tab, each with ×: the strip's "…" list and the top of the phone's sheet. */
function OpenList({ projectId, strip, views, showBranch, onPick }: { projectId: string; strip: Strip; views: TabView[]; showBranch: boolean; onPick: () => void }) {
  return (
    <ul aria-label="Open tabs" className="flex flex-col gap-px">
      {views.map((t) => {
        const current = t.key === strip.active;
        return (
          <li key={t.key} className="flex items-center">
            <a
              href={t.href}
              onClick={onPick}
              aria-current={current ? "page" : undefined}
              className={cx(
                "flex h-9 min-w-0 flex-1 items-center gap-3 rounded-md pr-1 pl-2 text-sm outline-none focus-visible:bg-fg/[0.06] pointer-coarse:h-11",
                current ? "bg-fg/[0.07] font-medium text-fg" : "text-fg hover:bg-fg/[0.05]",
                t.preview && "italic",
              )}
            >
              <span className="flex w-4 shrink-0 justify-center text-muted">{t.kind === "chat" && t.block ? <StatusMark status={t.block.status} label={false} /> : ICON[t.kind]}</span>
              <span className="min-w-0 flex-1 truncate">
                {t.label}
                {t.of ? <span className="text-faint"> · {t.of}</span> : null}
              </span>
              {showBranch && t.branchName ? <BranchName name={t.branchName} size={11} className="max-w-[7rem] text-2xs font-normal text-faint not-italic" /> : null}
            </a>
            <button
              type="button"
              aria-label={`Close ${fullName(t)}`}
              onClick={() => closeTabs(projectId, (s) => close(s, t.key))}
              className="flex size-8 shrink-0 items-center justify-center rounded-md text-faint transition-colors hover:bg-fg/[0.06] hover:text-fg pointer-coarse:size-11"
            >
              <IconX size={13} />
            </button>
          </li>
        );
      })}
    </ul>
  );
}

function SheetRow({ place, onPick }: { place: Place; onPick: () => void }) {
  return (
    <a
      href={place.href}
      onClick={onPick}
      title={place.hint}
      aria-current={place.current ? "page" : undefined}
      className={cx(
        "flex h-9 items-center gap-3 rounded-md pr-2 pl-2 text-sm outline-none focus-visible:bg-fg/[0.06] pointer-coarse:h-11",
        place.current ? "font-medium text-fg" : "text-fg hover:bg-fg/[0.05]",
      )}
    >
      <span className="flex w-4 shrink-0 justify-center text-muted">{ICON[place.kind]}</span>
      <span className="min-w-0 flex-1 truncate">{place.label}</span>
    </a>
  );
}

/** The page's title as a button that opens the open tabs and the branch's places (phone). */
export function PlaceMenu({
  projectId,
  strip,
  views,
  branch,
  places,
  children,
}: {
  projectId: string;
  strip: Strip;
  views: TabView[];
  branch?: string;
  places: Place[] | null;
  children: ReactNode;
}) {
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLButtonElement>(null);
  const showBranch = spansBranches(views.map((v) => v.branchName));
  return (
    <>
      <button
        ref={anchor}
        type="button"
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-label={`${typeof children === "string" ? children : "Places"}: open tabs${views.length ? ` (${views.length})` : ""}`}
        onClick={() => setOpen((o) => !o)}
        className="relative flex min-w-0 items-center gap-1 rounded-md px-1 py-0.5 font-medium text-fg pointer-coarse:after:absolute pointer-coarse:after:-inset-y-[10px] pointer-coarse:after:inset-x-0"
      >
        <span className="truncate">{children}</span>
        {views.length > 1 ? <span className="shrink-0 text-xs font-normal text-faint tabular-nums">{views.length}</span> : null}
        <IconChevronDown size={13} className="shrink-0 text-faint" />
      </button>
      {open ? (
        <Popover anchor={anchor} onClose={() => setOpen(false)} className="w-[20rem]">
          <div role="dialog" aria-label="Open tabs and places" className="flex flex-col gap-px">
            {views.length ? (
              <>
                <p className="flex h-8 items-center px-2 text-xs text-faint">Open</p>
                <OpenList projectId={projectId} strip={strip} views={views} showBranch={showBranch} onPick={() => setOpen(false)} />
              </>
            ) : null}
            {branch && places ? (
              <>
                {views.length ? <div className="my-1 border-t border-line" /> : null}
                <p className="flex h-8 items-center px-2 text-xs text-faint">
                  <BranchName name={branch} size={12} className="gap-1.5" />
                </p>
                {places.map((p) => (
                  <SheetRow key={p.key} place={p} onPick={() => setOpen(false)} />
                ))}
              </>
            ) : null}
          </div>
        </Popover>
      ) : null}
    </>
  );
}
