// The command palette (Ctrl+K / ⌘K): one search over chats of every project (settled ones too), projects and their
// places, the current project's dashboards, branches and their places, the current branch's files, settings and a few actions.
// The order is `lib/palette.ts`; addresses visited lately are `store/recent.ts`. On a desk it hangs under its trigger in
// the top bar; on a phone it takes the whole screen.
import { useEffect, useId, useMemo, useRef, useState, type KeyboardEvent, type ReactNode, type RefObject } from "react";
import type { Block, CodeEntry } from "../bindings";
import { api } from "../api/client";
import { pinChat, useApp } from "../store/app";
import { useSettled, settleChat, unsettleChat } from "../store/settled";
import { cleanAddress, recordVisit, useRecent } from "../store/recent";
import { getMemory } from "../store/remembered";
import { BRANCH_PLACES, PROJECT_PLACES, enterBranch, placeHref, projectPlaceHref, type ChatRef } from "../lib/places";
import { href, type Route } from "../lib/router";
import { isArchived } from "../lib/graph/branches";
import { highlight, KIND_WORD, rankPalette, recentIndex, type PaletteItem, type Range } from "../lib/palette";
import { isMac } from "../lib/tauri";
import { getThemePreference, setThemePreference } from "../lib/theme";
import { cx } from "../lib/cx";
import { useDashboards } from "../features/dashboards/data";
import { titleOf } from "../features/dashboards/words";
import { SETTINGS, TAB_LABEL } from "../features/settings/searchIndex";
import { Popover, sheetsHere } from "./Popover";
import { SearchInput } from "./form/text";
import { IconPin, IconSearch } from "./icons";
import { IconButton } from "./ui";
import { StatusMark } from "./status";
import { PlaceIcon } from "./PlaceIcon";
import { BranchName } from "./BranchName";

// --- who answers Ctrl+K -------------------------------------------------------------------

type Opener = { open: () => void; visible: () => boolean };
/** Mounted triggers (the top bar's, the phone shell's): Ctrl+K and `openPalette` open the one that can be seen. */
const openers: Opener[] = [];

const chosen = () => openers.find((o) => o.visible()) ?? openers[0];

/** Opens the palette (the phone shell's search). */
export function openPalette() {
  chosen()?.open();
}

let watching = 0;
const onHash = () => recordVisit(location.hash);

/** Ctrl+K on Linux and Windows, ⌘K on a Mac. */
const isPaletteKey = (e: globalThis.KeyboardEvent) =>
  e.key.toLowerCase() === "k" && !e.altKey && !e.shiftKey && (isMac() ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey);

// --- trigger --------------------------------------------------------------------------------

export function PaletteButton({ route }: { route: Route }) {
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLSpanElement>(null);

  // Remember where you go, once however many triggers there are.
  useEffect(() => {
    if (watching++ === 0) {
      recordVisit(location.hash);
      window.addEventListener("hashchange", onHash);
    }
    return () => {
      if (--watching === 0) window.removeEventListener("hashchange", onHash);
    };
  }, []);

  useEffect(() => {
    const me: Opener = {
      open: () => setOpen(true),
      visible: () => !!anchor.current && [...anchor.current.children].some((c) => (c as HTMLElement).getClientRects().length > 0),
    };
    openers.push(me);
    // Capture: before the code editor and text fields, which have their own Ctrl+K. A terminal keeps it (the shell's).
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (!isPaletteKey(e) || chosen() !== me) return;
      if (e.target instanceof Element && e.target.closest(".xterm")) return;
      e.preventDefault();
      e.stopPropagation();
      setOpen((o) => !o);
    };
    window.addEventListener("keydown", onKey, true);
    return () => {
      openers.splice(openers.indexOf(me), 1);
      window.removeEventListener("keydown", onKey, true);
    };
  }, []);

  const hint = isMac() ? "⌘K" : "Ctrl+K";
  return (
    <>
      <span ref={anchor} className="inline-flex">
        <button
          type="button"
          aria-haspopup="dialog"
          aria-expanded={open}
          aria-keyshortcuts={isMac() ? "Meta+K" : "Control+K"}
          onClick={() => setOpen((o) => !o)}
          className="hidden h-7 w-48 items-center gap-2 rounded-lg bg-fg/[0.045] px-2.5 text-sm text-faint hover:bg-fg/[0.08] hover:text-fg desk:flex"
        >
          <IconSearch size={13} />
          <span className="flex-1 text-left">Search</span>
          <kbd className="font-sans text-xs">{hint}</kbd>
        </button>
        <IconButton label="Search" size="md" tooltip={false} aria-haspopup="dialog" aria-expanded={open} onClick={() => setOpen((o) => !o)} className="size-11 desk:hidden">
          <IconSearch size={16} />
        </IconButton>
      </span>
      {open ? <PalettePanel route={route} anchor={anchor} onClose={() => setOpen(false)} /> : null}
    </>
  );
}

// --- panel ------------------------------------------------------------------------------------

function PalettePanel({ route, anchor, onClose }: { route: Route; anchor: RefObject<HTMLElement | null>; onClose: () => void }) {
  const [query, setQuery] = useState("");
  const [cursor, setCursor] = useState(0);
  const [sheet] = useState(sheetsHere);
  const listId = useId();
  const list = useRef<HTMLDivElement>(null);
  const recentAll = useRecent();
  // The page you are on is not a place to go.
  const recent = useMemo(() => recentAll.filter((h) => h !== cleanAddress(location.hash)), [recentAll]);
  const items = usePaletteItems(route);
  const shown = useMemo(() => rankPalette(items, query, recent), [items, query, recent]);
  // With an empty query the visited ones come first: that many rows are "Recent".
  const firstOther = shown.findIndex((i) => recentIndex(i, recent) < 0);
  const recents = query.trim() ? 0 : firstOther < 0 ? shown.length : firstOther;

  useEffect(() => setCursor(0), [query]);
  useEffect(() => {
    list.current?.querySelector('[data-active="true"]')?.scrollIntoView?.({ block: "nearest" });
  }, [cursor]);

  const choose = (i: number) => {
    const item = shown[i];
    if (!item) return;
    onClose();
    if (item.run) item.run();
    else if (item.href) location.hash = item.href;
  };
  const onKey = (e: KeyboardEvent) => {
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      if (shown.length) setCursor((c) => (c + (e.key === "ArrowDown" ? 1 : -1) + shown.length) % shown.length);
    } else if (e.key === "Enter") {
      e.preventDefault();
      choose(cursor);
    }
  };

  const row = (item: PaletteItem, i: number) => (
    <div
      key={item.id}
      id={`${listId}-${i}`}
      role="option"
      aria-selected={i === cursor}
      data-active={i === cursor}
      onMouseMove={() => setCursor(i)}
      onClick={() => choose(i)}
      className={cx("flex cursor-pointer items-center gap-2 rounded-lg px-2.5 py-2 text-sm pointer-coarse:min-h-11", i === cursor && "bg-fg/[0.06]")}
    >
      <span className="flex w-3 shrink-0 justify-center">{item.status ? <StatusMark status={item.status} label={false} className={item.settled ? "opacity-50" : undefined} /> : item.place ? <PlaceIcon place={item.place} size={13} className="text-faint" /> : null}</span>
      <span className="flex min-w-0 flex-1 items-baseline gap-2">
        <Title item={item} ranges={highlight(item.title, query)} />
        {item.pinned ? <IconPin size={11} fill="currentColor" className="shrink-0 self-center text-faint" /> : null}
        {item.detail ? <span className="min-w-0 shrink-[2] truncate text-xs text-faint">{item.detail}</span> : null}
      </span>
      <span className="shrink-0 text-xs text-faint">{KIND_WORD[item.kind]}</span>
    </div>
  );

  return (
    <Popover anchor={anchor} align="end" fill onClose={onClose} className="w-[560px]">
      <div role="dialog" aria-label="Search" onKeyDown={onKey} className="flex flex-col">
        <div className="sticky top-0 z-10 -mx-1 -mt-1 flex items-center gap-2 bg-overlay px-1 pt-1 pb-1">
          <SearchInput
            autoFocus
            value={query}
            onValue={setQuery}
            role="combobox"
            aria-expanded
            aria-controls={listId}
            aria-activedescendant={shown.length ? `${listId}-${cursor}` : undefined}
            aria-label="Search chats, branches, files and settings"
            placeholder="Search chats, branches, files, settings"
            className="flex-1"
          />
          {sheet ? (
            <button type="button" onClick={onClose} className="h-11 shrink-0 px-2 text-sm text-muted hover:text-fg">
              Close
            </button>
          ) : null}
        </div>
        <div id={listId} ref={list} role="listbox" aria-label="Results" className="pt-1">
          {recents > 0 ? <GroupHead>Recent</GroupHead> : null}
          {shown.slice(0, recents).map((item, i) => row(item, i))}
          {recents > 0 && recents < shown.length ? <GroupHead>All</GroupHead> : null}
          {shown.slice(recents).map((item, i) => row(item, i + recents))}
          {!shown.length ? <p className="px-2 py-1.5 text-xs text-faint">Nothing found</p> : null}
        </div>
      </div>
    </Popover>
  );
}

function GroupHead({ children }: { children: ReactNode }) {
  return (
    <div role="presentation" className="px-2 pt-2 pb-1 text-2xs font-medium text-faint">
      {children}
    </div>
  );
}

/** Text with `ranges` (from `offset` on in the title) in medium weight. */
function Marked({ text, ranges, offset = 0 }: { text: string; ranges: Range[]; offset?: number }) {
  const out: ReactNode[] = [];
  let at = 0;
  for (const [s0, e0] of ranges) {
    const s = Math.max(0, s0 - offset);
    const e = Math.min(text.length, e0 - offset);
    if (e <= s || s < at) continue;
    if (s > at) out.push(text.slice(at, s));
    out.push(
      <span key={s} className="font-medium text-fg">
        {text.slice(s, e)}
      </span>,
    );
    at = e;
  }
  if (at < text.length) out.push(text.slice(at));
  return <>{out}</>;
}

function Title({ item, ranges }: { item: PaletteItem; ranges: Range[] }) {
  const ink = item.settled ? "text-muted" : "text-fg";
  if (item.branch && item.title.startsWith(item.branch)) {
    const rest = item.title.slice(item.branch.length);
    return (
      <span className={cx("flex min-w-0 shrink items-baseline", ink)}>
        <BranchName name={item.branch} size={13} className="min-w-0 text-[0.8125rem]">
          <Marked text={item.branch} ranges={ranges} />
        </BranchName>
        {rest ? (
          <span className="shrink-0 whitespace-pre">
            <Marked text={rest} ranges={ranges} offset={item.branch.length} />
          </span>
        ) : null}
      </span>
    );
  }
  return (
    <span className={cx("min-w-0 shrink truncate", ink)}>
      <Marked text={item.title} ranges={ranges} />
    </span>
  );
}

// --- what is offered ------------------------------------------------------------------------

const chatTitle = (b: Block) => b.title || "Untitled chat";

/** Everything the palette offers on `route`. The current branch's files are fetched once it opens. */
export function usePaletteItems(route: Route): PaletteItem[] {
  const projects = useApp((s) => s.projects);
  const graphs = useApp((s) => s.graphs);
  const blockId = route.name === "block" ? route.blockId : undefined;
  const openChat = useApp((s) => (blockId ? s.details[blockId]?.block : undefined));
  const { settled } = useSettled();

  // The chat on screen, from its detail or else the graphs.
  const here = useMemo(() => {
    if (!blockId) return undefined;
    if (openChat) return openChat;
    for (const g of Object.values(graphs)) for (const l of g.lanes) for (const b of l.blocks) if (b.id === blockId) return b;
    return undefined;
  }, [blockId, openChat, graphs]);

  const projectId = "projectId" in route ? route.projectId : here?.project_id;
  const project = projects?.find((p) => p.id === projectId);
  const branch =
    route.name === "block"
      ? here?.branch
      : route.name === "code" || route.name === "terminal" || route.name === "app"
        ? (route.branch ?? project?.default_branch)
        : route.name === "new-chat"
          ? route.branch
          : undefined;

  const dashboards = useDashboards(projectId).list;
  const files = useBranchFiles(projectId, branch, route.name === "code" && route.commit ? undefined : "local");

  return useMemo(() => {
    const out: PaletteItem[] = [];
    const nameOf = (pid: string) => projects?.find((p) => p.id === pid)?.name ?? "Project";

    // Chats of every project, settled ones too.
    for (const [pid, g] of Object.entries(graphs))
      for (const l of g.lanes)
        for (const b of l.blocks)
          out.push({
            id: `chat:${b.id}`,
            kind: "chat",
            title: chatTitle(b),
            detail: `${nameOf(pid)} › ${b.branch}`,
            href: href({ name: "block", blockId: b.id, tab: "session" }),
            status: b.status,
            pinned: b.pinned_at != null,
            settled: settled.has(b.id),
            at: b.updated_at,
          });

    // Projects and their places.
    for (const p of projects ?? []) {
      out.push({ id: `project:${p.id}`, kind: "project", title: p.name, href: projectPlaceHref(p.id, "timeline"), keywords: p.repo ?? undefined });
      for (const { place, label } of PROJECT_PLACES)
        out.push({ id: `place:${p.id}:${place}`, kind: "place", place, title: label, detail: p.name, href: projectPlaceHref(p.id, place) });
      out.push({
        id: `project-settings:${p.id}`,
        kind: "setting",
        title: "Project settings",
        detail: p.name,
        keywords: "rename origin folder capabilities",
        href: href({ name: "project-settings", projectId: p.id }),
      });
      out.push({
        id: `project-settings:${p.id}:codegraph`,
        kind: "setting",
        title: "Code Graph",
        detail: `${p.name} › Settings`,
        keywords: "symbols index scip callers",
        href: href({ name: "project-settings", projectId: p.id, tab: "codegraph" }),
      });
    }

    // The current project's branches and their places.
    const g = projectId ? graphs[projectId] : undefined;
    if (projectId && g) {
      const mem = getMemory(projectId);
      const chats: ChatRef[] = g.lanes.flatMap((l) =>
        l.blocks.map((b) => ({ id: b.id, branch: b.branch, settled: settled.has(b.id), child: !!b.started_by, at: b.updated_at })),
      );
      const pname = nameOf(projectId);
      for (const l of g.lanes) {
        if (isArchived(l) && l.branch !== branch) continue;
        const at = l.blocks.reduce((m, b) => Math.max(m, b.updated_at), 0);
        out.push({ id: `branch:${l.branch}`, kind: "branch", title: l.branch, branch: l.branch, detail: pname, href: enterBranch(projectId, l.branch, mem, chats), at });
        for (const { place, label } of BRANCH_PLACES)
          out.push({
            id: `branch:${l.branch}:${place}`,
            kind: "place",
            place,
            title: `${l.branch} › ${label}`,
            branch: l.branch,
            detail: pname,
            href: placeHref(projectId, l.branch, place, mem, chats),
          });
      }
    }

    // The current project's dashboards.
    if (projectId)
      for (const d of dashboards ?? [])
        out.push({
          id: `dashboard:${d.name}`,
          kind: "dashboard",
          place: "dashboards",
          title: titleOf(d),
          detail: nameOf(projectId),
          keywords: d.name,
          href: href({ name: "dashboards", projectId, dashboard: d.name }),
          at: d.updated_at,
        });

    // The current branch's files.
    if (projectId && branch)
      for (const f of files) {
        const cut = f.path.lastIndexOf("/");
        out.push({
          id: `file:${f.path}`,
          kind: "file",
          title: f.path.slice(cut + 1),
          detail: cut > 0 ? f.path.slice(0, cut) : branch,
          keywords: f.path,
          href: href({ name: "code", projectId, branch, path: f.path }),
        });
      }

    // Settings, and the pages outside projects.
    for (const e of SETTINGS)
      out.push({
        id: `setting:${e.id}`,
        kind: "setting",
        title: e.label,
        detail: e.section === TAB_LABEL[e.tab] ? `Settings › ${e.section}` : `Settings › ${TAB_LABEL[e.tab]} › ${e.section}`,
        keywords: e.text,
        href: href(
          e.agent
            ? { name: "settings", tab: "agents", agent: e.agent }
            : { name: "settings", tab: e.tab, at: e.at ?? e.id },
        ),
      });
    out.push({ id: "page:settings", kind: "place", title: "Settings", href: href({ name: "settings" }) });
    out.push({ id: "page:nodes", kind: "place", title: "Nodes", keywords: "computers sandboxes", href: href({ name: "nodes" }) });
    out.push({
      id: "page:usage",
      kind: "place",
      title: "Usage",
      keywords: "quota limits rate claude codex copilot antigravity opencode kimi grok qwen",
      href: href({ name: "usage" }),
    });
    out.push({ id: "page:projects", kind: "place", title: "Projects", href: href({ name: "projects" }) });

    // Actions.
    if (projectId)
      out.push({
        id: "action:new-chat",
        kind: "action",
        title: "New chat",
        detail: branch ? `${nameOf(projectId)} › ${branch}` : nameOf(projectId),
        href: href({ name: "new-chat", projectId, ...(branch ? { branch } : {}) }),
      });
    if (here) {
      const isSubagent = !!here.started_by && !here.started_by.detached;
      if (!isSubagent) {
        const pinned = here.pinned_at != null;
        out.push({
          id: "action:pin",
          kind: "action",
          title: pinned ? "Unpin this chat" : "Pin this chat",
          detail: chatTitle(here),
          run: () => void pinChat(here.id, !pinned).catch(() => {}),
        });
      }
      const isSettled = settled.has(here.id);
      out.push({
        id: "action:settle",
        kind: "action",
        title: isSettled ? "Bring this chat back" : "Settle this chat",
        detail: chatTitle(here),
        run: () => (isSettled ? unsettleChat(here.id) : settleChat(here.id)),
      });
    }
    let next: Block | undefined;
    for (const gr of Object.values(graphs))
      for (const l of gr.lanes)
        for (const b of l.blocks) if (b.status === "needs_approval" && b.id !== blockId && (!next || b.updated_at > next.updated_at)) next = b;
    if (next) {
      const target = next.id;
      out.push({
        id: "action:next-needs-you",
        kind: "action",
        title: "Next chat that needs you",
        detail: chatTitle(next),
        run: () => {
          location.hash = href({ name: "block", blockId: target, tab: "session" });
        },
      });
    }
    const themePref = getThemePreference();
    out.push(
      {
        id: "action:theme-light",
        kind: "action",
        title: "Theme: Light",
        detail: themePref === "light" ? "Current" : undefined,
        keywords: "appearance mode paper bright",
        run: () => setThemePreference("light"),
      },
      {
        id: "action:theme-dark",
        kind: "action",
        title: "Theme: Dark",
        detail: themePref === "dark" ? "Current" : undefined,
        keywords: "appearance mode night",
        run: () => setThemePreference("dark"),
      },
      {
        id: "action:theme-system",
        kind: "action",
        title: "Theme: System",
        detail: themePref === "system" ? "Current" : undefined,
        keywords: "appearance mode auto os",
        run: () => setThemePreference("system"),
      },
    );
    return out;
  }, [projects, graphs, settled, projectId, branch, files, dashboards, here, blockId]);
}

/** The branch's files (local version), fetched once per branch while the palette is open; nothing offline or on error. */
function useBranchFiles(projectId: string | undefined, branch: string | undefined, version: "local" | undefined): CodeEntry[] {
  const [got, setGot] = useState<{ key: string; entries: CodeEntry[] } | null>(null);
  const key = projectId && branch && version ? `${projectId}\n${branch}` : "";
  useEffect(() => {
    if (!key || !projectId || !branch) return;
    let live = true;
    api
      .codeTree(projectId, { branch, version: "local" })
      .then((t) => live && setGot({ key, entries: t.entries.filter((e) => e.change !== "deleted") }))
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [key, projectId, branch]);
  return useMemo(() => (got && got.key === key ? got.entries : []), [got, key]);
}
