// App shell. Where you are is project › branch › place, and each level has one navigator:
//  * The sidebar is the one tree: the project's switcher, its places (Timeline, Artifacts, Dashboards) and New chat, then
//    its branches (the newest work first), each folding open to its chats (subagents under the chat that started
//    them, wherever their branch is; "N settled" at the end), archived branches in a group of their own; Nodes and
//    Settings at the bottom. The rules of the tree are in `lib/sidebar.ts`.
//    "Needs you" rolls up: a folded branch and the project switcher say so too (`lib/sidebar.ts`).
//  * The top bar (also the window's title bar): back and forward, the breadcrumb (project › branch ▾ › place › chat,
//    the branch being `PageBranch`, which switches branch and keeps the place), the page's facts and actions
//    (`HeaderSlot`, `PageHeader`), how many chats need you (a list across every project, `N` goes to the next), and
//    the palette (Ctrl/Cmd+K).
//  * Under it on a desk, the place row: a branch's four places (Chat, Code, Terminal, App), fixed and never closed, or
//    at project level its three (Timeline, Artifacts, Dashboards), so nothing jumps; Cmd/Ctrl+1…4 picks one. Its end is
//    `PaneSlot` (what can stand beside a chat). On Settings and Nodes it is a labelled way back to where you were.
//    Each branch remembers its last place, chat and Code file (`store/remembered.ts`).
//  * A phone: the top bar is Back, the branch (its switcher) and the needs-you count; a row under it carries the
//    chat's title and facts (`PhoneRowSlot`); the bottom bar is Tree (this sidebar as a sheet) · Chat · Code ·
//    Terminal · App. Only `main` scrolls, never the page (lib/viewport.ts).
import { OfflineNote } from "./Offline";
import { NEEDS_HUB, useHubLink } from "../api/hub";
import { createContext, isValidElement, useCallback, useContext, useEffect, useMemo, useRef, useState, type KeyboardEvent as ReactKeyboardEvent, type ReactNode } from "react";
import { createPortal } from "react-dom";
import type { Block, BlockStatus, HarnessKind, Project } from "../bindings";
import { href, navigate, parseRoute, type Route } from "../lib/router";
import { harnessLabel, relativeTime, STATUS_LABEL } from "../lib/format";
import { appStore, loadGraph, loadNodes, loadProjects, logout, pinChat, useApp } from "../store/app";
import type { AppState } from "../store/reducer";
import { useSettled } from "../store/settled";
import { SETTLE, settleTone, UNSETTLE } from "./Settle";
import { useProjectChats } from "../store/chats";
import { descendants, shownBelow, spent, subagentWords, summarise, type Family, type Summary } from "../lib/family";
import {
  DEFAULT_SIDEBAR_VIEW,
  FILTER_LABEL,
  filterBranchNodes,
  flatChats,
  GROUP_LABEL,
  groupedChats,
  isDefaultSidebarView,
  needsYou,
  parseSidebarView,
  projectTree,
  sidebarViewSummary,
  unfolded,
  type BranchNode,
  type ChatGroup,
  type SidebarFilter,
  type SidebarGroupBy,
  type SidebarView,
} from "../lib/sidebar";
import { BRANCH_PLACES, branchOfRoute, enterBranch, isBranchPlace, placeHref, placeKey, placeLabel, placeOfRoute, projectPlaceHref, PROJECT_PLACES, prune, remember } from "../lib/places";
import { getMemory, setLastInside, updateMemory, useLastInside, useMemory } from "../store/remembered";
import { Popover } from "./Popover";
import { StatusMark, Uncommitted } from "./status";
import { cx, IconButton, Kbd, ProjectLogo, Tooltip } from "./ui";
import { dragRegion, useWindowButtons, WindowControls } from "./WindowChrome";
import { PageBranch, PaneSlot, PhoneRowSlot, useChatRefs } from "./PageBranch";
import { PaletteButton } from "./Palette";
import { useMedia } from "../lib/media";
import { isMac } from "../lib/tauri";
import { PlaceIcon } from "./PlaceIcon";
import { IconBack, IconCheck, IconChevron, IconChevronUpDown, IconFilter, IconLogout, IconMonitor, IconMoon, IconNodes, IconPin, IconPlus, IconProjects, IconSandbox, IconServer, IconSettings, IconSettle, IconSidebar, IconSun, IconUsage, IconUser, IconX, TurnoutLogo } from "./icons";
import { useTheme, type ThemePreference } from "../lib/theme";
import { AgentLogo } from "./AgentLogo";
import { BranchName } from "./BranchName";
import { goBack, goForward, useHistorySteps } from "../lib/history";
import { requestRename } from "../features/blocks/RenameChat";

// --- active project + new chat --------------------------------------------------------------

/** Open the full-page composer for a new chat, on `branch` if given (its own branch field can change it). */
export function requestNewChat(projectId: string, branch?: string) {
  navigate({ name: "new-chat", projectId, ...(branch ? { branch } : {}) });
}

/** True while typing somewhere, so single-key shortcuts stay out of the way. */
export function isTyping(e: KeyboardEvent): boolean {
  const t = e.target instanceof HTMLElement ? e.target : null;
  return !!t && (t.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(t.tagName) || !!t.closest(".xterm,[role=dialog],[role=listbox],[role=menu]"));
}

function graphBlock(s: AppState, blockId: string): Block | undefined {
  for (const g of Object.values(s.graphs)) {
    for (const l of g.lanes) {
      const b = l.blocks.find((x) => x.id === blockId);
      if (b) return b;
    }
  }
  return undefined;
}

/** The project the route is "inside" (one of its places or chats), if any. */
export function useActiveProjectId(route: Route): string | undefined {
  const blockId = route.name === "block" ? route.blockId : null;
  const fromBlock = useApp((s) => (blockId ? (s.details[blockId]?.block.project_id ?? graphBlock(s, blockId)?.project_id) : undefined));
  return "projectId" in route ? route.projectId : fromBlock;
}

/** The chat a route shows, from its detail or the project's graph. */
function useRouteChat(route: Route): Block | undefined {
  const blockId = route.name === "block" ? route.blockId : null;
  return useApp((s) => (blockId ? (s.details[blockId]?.block ?? graphBlock(s, blockId)) : undefined));
}

const COLLAPSE_KEY = "turnout.sidebar.collapsed";

function useCollapsed(): [boolean, () => void] {
  const [collapsed, setCollapsed] = useState(() => {
    try {
      return localStorage.getItem(COLLAPSE_KEY) === "1";
    } catch {
      return false;
    }
  });
  const toggle = useCallback(() => {
    setCollapsed((c) => {
      try {
        localStorage.setItem(COLLAPSE_KEY, c ? "0" : "1");
      } catch {
        /* storage unavailable */
      }
      return !c;
    });
  }, []);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "[" || e.metaKey || e.ctrlKey || e.altKey) return;
      if (isTyping(e)) return;
      e.preventDefault();
      toggle();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [toggle]);
  return [collapsed, toggle];
}

const PROJECT_KEY = "turnout.sidebar.project";

/** The project in the sidebar: the one you are in, else the last one, else the first. */
function useShownProject(current: string | undefined): Project | undefined {
  const projects = useApp((s) => s.projects);
  const [last, setLast] = useState(() => {
    try {
      return localStorage.getItem(PROJECT_KEY);
    } catch {
      return null;
    }
  });
  useEffect(() => {
    if (!current) return;
    setLast(current);
    try {
      localStorage.setItem(PROJECT_KEY, current);
    } catch {
      /* storage unavailable */
    }
  }, [current]);
  const id = current ?? last;
  return projects?.find((p) => p.id === id) ?? projects?.[0];
}

/** Every chat that waits for the user, in every project whose graph is loaded: project by project, oldest wait first. */
export function useWaitingChats(): Block[] {
  const graphs = useApp((s) => s.graphs);
  const projects = useApp((s) => s.projects);
  return useMemo(() => {
    const order = new Map((projects ?? []).map((p, i) => [p.id, i]));
    const out: Block[] = [];
    for (const [pid, g] of Object.entries(graphs)) {
      for (const l of g.lanes) for (const b of l.blocks) if (b.status === "needs_approval" || (b.family_paused && !b.started_by)) out.push({ ...b, project_id: b.project_id ?? pid });
    }
    return out.sort((a, b) => (order.get(a.project_id) ?? 99) - (order.get(b.project_id) ?? 99) || (a.updated_at || a.created_at) - (b.updated_at || b.created_at));
  }, [graphs, projects]);
}

/** Where `PageHeader` puts a page's actions: the right end of the top bar. */
export const HeaderSlot = createContext<HTMLElement | null>(null);

/** The phone shell is everything that is not `desk:` (index.css), also a phone on its side. */
function usePhone(): boolean {
  return !useMedia("(width >= 48rem) and (pointer: fine), (width >= 48rem) and (pointer: none), (width >= 48rem) and (height >= 30rem)");
}

export function Layout({ route, children }: { route: Route; children: ReactNode }) {
  const [collapsed, toggleCollapsed] = useCollapsed();
  const [drawer, setDrawer] = useState(false);
  const [slot, setSlot] = useState<HTMLElement | null>(null);
  const [paneEl, setPaneEl] = useState<HTMLElement | null>(null);
  const [phoneRow, setPhoneRow] = useState<HTMLElement | null>(null);
  const phone = usePhone();
  const projectId = useActiveProjectId(route);
  const shown = useShownProject(projectId);
  const project = useApp((s) => (projectId ? s.projects?.find((p) => p.id === projectId) : undefined));
  const chat = useRouteChat(route);
  const branch = branchOfRoute(route, { chatBranch: chat?.branch, defaultBranch: project?.default_branch });
  const place = placeOfRoute(route);
  const steps = useHistorySteps();
  const waiting = useWaitingChats();

  // Every project's graph, so that a chat that needs you is noticed wherever you are.
  const projects = useApp((s) => s.projects);
  useEffect(() => {
    for (const p of projects ?? []) if (!appStore.get().graphs[p.id]) void loadGraph(p.id).catch(() => {});
  }, [projects]);
  const hasNodes = useApp((s) => s.nodes !== null);
  const hasProjects = useApp((s) => s.projects !== null);
  useEffect(() => {
    if (!hasProjects) void loadProjects().catch(() => {});
  }, [hasProjects]);
  useEffect(() => {
    if (!hasNodes) void loadNodes().catch(() => {});
  }, [hasNodes]);

  // Each branch remembers where you were in it; Settings, Nodes and Usage remember where you came from.
  const at = href(route);
  const away = route.name === "settings" || route.name === "nodes" || route.name === "usage" || route.name === "project-settings";
  useEffect(() => {
    if (!projectId) return;
    updateMemory(projectId, (m) => remember(m, parseRoute(at), branch));
    if (!away) setLastInside(location.hash || at);
  }, [projectId, at, branch, away]);
  // A deleted branch or chat is forgotten (once the project's graph says what there is).
  const graph = useApp((s) => (projectId ? s.graphs[projectId] : undefined));
  const chats = useProjectChats(projectId);
  useEffect(() => {
    if (!projectId || !graph) return;
    const branches = new Set([...graph.lanes.map((l) => l.branch), ...(graph.branches ?? [])]);
    updateMemory(projectId, (m) => prune(m, { branches, chats: new Set(chats.map((c) => c.id)) }));
  }, [projectId, graph, chats]);

  useEffect(() => {
    if (!drawer) return;
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && setDrawer(false);
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [drawer]);

  // The bar's keys: `C` a new chat (on the page's branch), `N` the next chat that needs you, Cmd/Ctrl+1…4 a place.
  const refs = useChatRefs(projectId);
  const keys = useRef({ projectId, branch, waiting, refs, route, defaultBranch: project?.default_branch });
  keys.current = { projectId, branch, waiting, refs, route, defaultBranch: project?.default_branch };
  useEffect(() => {
    const mac = isMac();
    const onKey = (e: KeyboardEvent) => {
      const k = keys.current;
      const n = placeKey(e, mac);
      if (n !== null && k.projectId) {
        const b = k.branch;
        if (b) {
          e.preventDefault();
          location.hash = placeHref(k.projectId, b, BRANCH_PLACES[n].place, getMemory(k.projectId), k.refs);
        } else if (PROJECT_PLACES[n]) {
          e.preventDefault();
          location.hash = projectPlaceHref(k.projectId, PROJECT_PLACES[n].place);
        }
        return;
      }
      if (e.metaKey || e.ctrlKey || e.altKey || e.shiftKey || isTyping(e)) return;
      const key = e.key.toLowerCase();
      if (key === "c" && k.projectId) {
        e.preventDefault();
        requestNewChat(k.projectId, k.branch);
      } else if (key === "n" && k.waiting.length) {
        e.preventDefault();
        const here = k.route.name === "block" ? k.waiting.findIndex((b) => b.id === (k.route as { blockId: string }).blockId) : -1;
        const next = k.waiting[(here + 1) % k.waiting.length];
        navigate({ name: "block", blockId: next.id, tab: "session" });
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  // Close the phone's tree on navigation.
  useEffect(() => setDrawer(false), [at]);
  const { left, right, leftWidth } = useWindowButtons();

  return (
    // Fixed to what can be seen (above an iPhone's keyboard), clear of a notch on the side. Only `main` and the
    // lists inside it scroll; the bars never move. On desktop the sidebar and top bar share the quiet shell
    // surface and cradle the rounded workspace canvas instead of boxing everything with hairlines.
    <div className="inset-view px-safe flex overflow-hidden bg-bg desk:bg-surface">
      <aside
        className={cx(
          "hidden shrink-0 flex-col bg-surface transition-[width] duration-200 ease-snappy desk:flex",
          collapsed ? "w-[var(--sidebar-w-collapsed)]" : "w-[var(--sidebar-w)]",
        )}
      >
        <SidebarContent route={route} project={shown} branch={branch} collapsed={collapsed} onToggle={toggleCollapsed} />
      </aside>

      <div className="flex min-w-0 flex-1 flex-col">
        {/* A phone on its side with the keyboard up has room for the page and its message bar only. */}
        <header {...dragRegion()} className="pt-safe z-30 shrink-0 border-b border-line bg-bg select-none desk:border-b-0 desk:bg-surface in-data-[cramped]:hidden">
          <div className="flex h-[var(--header-h)] items-center gap-2 pl-3 md:pl-3">
            {/* Narrow windows have no sidebar, so what sits in its corner sits here. */}
            {left.length ? <WindowControls buttons={left} className="-ml-3 desk:hidden" /> : leftWidth ? <span className="shrink-0 desk:hidden" style={{ width: leftWidth - 12 }} /> : null}
            {/* A phone (and the installed app) has no browser bar: Back is here once there is a step to go back to. */}
            {steps.back ? (
              <IconButton label="Back" tooltip={false} onClick={goBack} className="-ml-1.5 desk:hidden">
                <IconBack size={18} />
              </IconButton>
            ) : (
              <a href="#/projects" aria-label="Turnout home" className="relative mr-1 flex shrink-0 rounded-md desk:hidden pointer-coarse:after:absolute pointer-coarse:after:-inset-[11px]">
                <TurnoutLogo size={22} />
              </a>
            )}
            {collapsed ? (
              <span className="hidden desk:inline-flex" style={{ paddingLeft: Math.max(0, leftWidth - COLLAPSED_W - 8) }}>
                <IconButton label="Expand sidebar" onClick={toggleCollapsed}>
                  <IconSidebar size={16} />
                </IconButton>
              </span>
            ) : null}
            <HistoryButtons back={steps.back} forward={steps.forward} />
            {phone ? (
              <PhoneTitle route={route} project={project} branch={branch} place={place} />
            ) : (
              <Breadcrumbs route={route} project={project} branch={branch} place={place} chat={chat} />
            )}
            <div className="ml-auto flex shrink-0 items-center gap-2">
              <div ref={setSlot} className="flex items-center gap-2" />
              <OfflineNote />
              <NeedsYou waiting={waiting} current={route.name === "block" ? route.blockId : undefined} />
              <PaletteButton route={route} />
            </div>
            {right.length ? <WindowControls buttons={right} className="-ml-1" /> : <span className="w-1 md:w-2" />}
          </div>
          {phone ? (
            <div ref={setPhoneRow} className="flex min-h-9 items-center gap-3 border-t border-line-soft px-3 py-0.5 empty:hidden">
              {route.name === "block" && chat ? <span className="min-w-0 shrink truncate text-sm font-medium text-fg">{chat.title || "Untitled chat"}</span> : null}
              {away ? <ReturnLink /> : null}
            </div>
          ) : null}
        </header>

        <div className="flex min-h-0 flex-1 flex-col desk:pr-2 desk:pb-2">
          <div className="flex min-h-0 flex-1 flex-col overflow-hidden bg-bg desk:rounded-[16px] desk:shadow-canvas">
            {!phone && projectId && !away ? (
              <PlaceRow projectId={projectId} branch={branch} place={place} paneRef={setPaneEl} />
            ) : !phone && away ? (
              <div data-chrome className="flex h-10 shrink-0 items-center border-b border-line-soft px-3.5 empty:hidden in-data-[cramped]:hidden">
                <ReturnLink />
              </div>
            ) : null}
            <main className="relative min-h-0 flex-1 overflow-x-hidden overflow-y-auto overscroll-contain">
              <HeaderSlot.Provider value={slot}>
                <PhoneRowSlot.Provider value={phone ? phoneRow : null}>
                  <PaneSlot.Provider value={phone ? phoneRow : paneEl}>{children}</PaneSlot.Provider>
                </PhoneRowSlot.Provider>
              </HeaderSlot.Provider>
            </main>
          </div>
        </div>

        <BottomNav projectId={projectId ?? shown?.id} branch={branch} place={place} waiting={waiting.length} onTree={() => setDrawer(true)} tree={drawer} />
      </div>

      {drawer ? (
        <div className="inset-view z-40 animate-fade-in bg-scrim desk:hidden" onClick={() => setDrawer(false)}>
          <div
            className="pt-safe pb-safe flex h-full w-[min(calc(20rem+env(safe-area-inset-left)),88vw)] animate-slide-in-left flex-col overscroll-contain border-r border-line bg-surface pl-[env(safe-area-inset-left)] shadow-modal"
            onClick={(e) => e.stopPropagation()}
          >
            <SidebarContent route={route} project={shown} branch={branch} collapsed={false} onClose={() => setDrawer(false)} />
          </div>
        </div>
      ) : null}
    </div>
  );
}

// --- sidebar ----------------------------------------------------------------------------

type SidebarProps = {
  route: Route;
  project: Project | undefined;
  /** The branch the page is about. */
  branch?: string;
  collapsed: boolean;
  onToggle?: () => void;
  onClose?: () => void;
};

/** `--sidebar-w-collapsed`. The window buttons reach past it, over the top bar. */
const COLLAPSED_W = 56;

/** Strip above the sidebar for window buttons on the left: macOS floats its own there, on Linux they are ours. */
function WindowButtonStrip({ collapsed }: { collapsed: boolean }) {
  const { left, leftWidth } = useWindowButtons();
  if (!leftWidth) return null;
  return (
    <div {...dragRegion()} className={cx("relative z-40 flex shrink-0 items-center", collapsed ? "h-[var(--header-h)]" : "h-9")}>
      <WindowControls buttons={left} />
    </div>
  );
}

function SidebarChrome({ collapsed, onToggle, onClose }: Pick<SidebarProps, "collapsed" | "onToggle" | "onClose">) {
  return (
    <>
      {!collapsed && onToggle ? (
        <Tooltip content="Collapse sidebar" shortcut="[" side="bottom" className="ml-auto shrink-0">
          <IconButton label="Collapse sidebar" tooltip={false} size="xs" onClick={onToggle} className="text-faint">
            <IconSidebar size={15} />
          </IconButton>
        </Tooltip>
      ) : null}
      {onClose ? (
        <IconButton label="Close menu" tooltip={false} size="sm" onClick={onClose} className="ml-auto shrink-0">
          <IconX size={15} />
        </IconButton>
      ) : null}
    </>
  );
}

function SidebarContent({ route, project, branch, collapsed, onToggle, onClose }: SidebarProps) {
  const projects = useApp((s) => s.projects);
  const online = useApp((s) => (s.nodes ? s.nodes.filter((n) => n.status === "online").length : null));
  // Without the Hub nobody knows which nodes are up.
  const hubAway = useHubLink().state === "offline";

  return (
    <>
      <WindowButtonStrip collapsed={collapsed} />
      <div {...dragRegion()} className={cx("flex h-[var(--header-h)] shrink-0 items-center gap-2", collapsed ? "justify-center px-2" : "px-3")}>
        <a href="#/projects" onClick={onClose} className="flex min-w-0 items-center gap-2.5 rounded-md px-1 py-1 transition-opacity hover:opacity-90" aria-label="Turnout home">
          <TurnoutLogo size={22} />
          {!collapsed ? <span className="truncate text-sm font-semibold tracking-tight text-fg">Turnout</span> : null}
        </a>
        <SidebarChrome collapsed={collapsed} onToggle={onToggle} onClose={onClose} />
      </div>

      <nav aria-label="Main" className="flex min-h-0 flex-1 flex-col">
        {projects === null ? (
          <div className="flex-1 px-4 pt-6" aria-busy="true">
            <div className="skeleton h-5 rounded-md" />
          </div>
        ) : project ? (
          <div role="group" aria-label={project.name} className={cx("flex min-h-0 flex-1 flex-col pt-1", collapsed ? "px-2" : "px-2.5")}>
            <ProjectSwitcher
              project={project}
              projects={projects}
              collapsed={collapsed}
              settingsActive={route.name === "project-settings" && route.projectId === project.id}
              onPick={onClose}
            />
            <div className="scrollbar-none -mx-1 -mt-1 min-h-0 flex-1 overflow-y-auto overscroll-contain px-1 pt-1 pb-3">
              {/* Keyed: what is folded belongs to one project. */}
              <ProjectContents key={project.id} route={route} project={project} branch={branch} collapsed={collapsed} onClose={onClose} />
            </div>
          </div>
        ) : (
          <div className={cx("flex-1 pt-1", collapsed ? "px-2" : "px-2.5")}>
            <NavItem to="#/projects" active={route.name === "projects"} collapsed={collapsed} icon={<IconProjects size={16} />} onClick={onClose}>
              Projects
            </NavItem>
          </div>
        )}

        <div className={cx("flex shrink-0 flex-col gap-0.5 border-t border-line-soft", collapsed ? "p-2" : "px-2.5 py-2.5")}>
          <NavItem
            to="#/nodes"
            active={route.name === "nodes"}
            collapsed={collapsed}
            icon={<IconNodes size={16} />}
            onClick={onClose}
            // Nothing online means no chat can run: the only case worth a word here.
            note={online === 0 && !hubAway ? <span className="text-warn">None online</span> : undefined}
          >
            Nodes
          </NavItem>
          <NavItem to="#/settings" active={route.name === "settings"} collapsed={collapsed} icon={<IconSettings size={16} />} onClick={onClose}>
            Settings
          </NavItem>
          <SidebarThemeToggle collapsed={collapsed} />
          <SidebarAccount
            collapsed={collapsed}
            active={route.name === "settings" && route.tab === "account"}
            usageActive={route.name === "usage"}
            onClose={onClose}
          />
        </div>
      </nav>
    </>
  );
}

/** Whether chats of a project wait for the user. */
function useProjectsWaiting(): Set<string> {
  const waiting = useWaitingChats();
  return useMemo(() => new Set(waiting.map((b) => b.project_id)), [waiting]);
}

/** The project's logo and name; opens a menu of all projects (those with a chat that needs you say so) and the list,
 * with a quiet settings trigger right beside it for per-project options. */
function ProjectSwitcher({
  project,
  projects,
  collapsed,
  settingsActive,
  onPick,
}: {
  project: Project;
  projects: Project[];
  collapsed: boolean;
  settingsActive: boolean;
  onPick?: () => void;
}) {
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  const waiting = useProjectsWaiting();
  const elsewhere = projects.some((p) => p.id !== project.id && waiting.has(p.id));
  useEffect(() => {
    if (open) menu.current?.querySelector<HTMLElement>('[aria-current="true"]')?.focus();
  }, [open]);
  const onKey = (e: ReactKeyboardEvent) => {
    if (e.key === "Tab") setOpen(false);
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
    e.preventDefault();
    const els = [...(menu.current?.querySelectorAll<HTMLElement>('[role="menuitem"]') ?? [])];
    const i = els.indexOf(document.activeElement as HTMLElement);
    els[(i + (e.key === "ArrowDown" ? 1 : -1) + els.length) % els.length]?.focus();
  };
  const item = "flex h-9 items-center gap-2 rounded-lg px-2 text-sm text-fg outline-none hover:bg-fg/[0.06] focus-visible:bg-fg/[0.06] focus-visible:shadow-none pointer-coarse:h-11";
  const settingsHref = href({ name: "project-settings", projectId: project.id });

  return (
    <>
      <div className={cx("mb-1.5 flex shrink-0 items-center", collapsed ? "justify-center" : "gap-1")}>
        <button
          ref={anchor}
          type="button"
          aria-haspopup="menu"
          aria-expanded={open}
          aria-label={`Switch project (current: ${project.name})${elsewhere ? ", another project needs you" : ""}`}
          title={collapsed ? project.name : undefined}
          onClick={() => setOpen((o) => !o)}
          className={cx(
            "relative flex h-9 min-w-0 items-center gap-2 rounded-lg hover:bg-fg/[0.05] pointer-coarse:h-11",
            collapsed ? "w-full justify-center" : "flex-1 pr-2 pl-2",
            open && "bg-fg/[0.06]",
          )}
        >
          <ProjectLogo name={project.name} size={22} />
          {collapsed ? (
            elsewhere ? <span className="absolute top-1 right-1 size-2 rounded-[2.5px] bg-warn" /> : null
          ) : (
            <>
              <span className="min-w-0 flex-1 truncate text-left text-sm font-semibold text-fg">{project.name}</span>
              {/* Another project has a chat that needs you: the mark rolls up to here. */}
              {elsewhere ? <StatusMark status="needs_approval" label={false} /> : null}
              <IconChevronUpDown size={14} className="shrink-0 text-faint" />
            </>
          )}
        </button>
        {!collapsed ? (
          <Tooltip content="Project settings" side="bottom" className="shrink-0">
            <a
              href={settingsHref}
              aria-label={`Project settings for ${project.name}`}
              aria-current={settingsActive ? "page" : undefined}
              onClick={onPick}
              className={cx(
                "inline-flex size-8 shrink-0 items-center justify-center rounded-lg pointer-coarse:size-11",
                settingsActive ? "bg-fg/[0.08] text-fg" : "text-faint hover:bg-fg/[0.05] hover:text-fg",
              )}
            >
              <IconSettings size={15} />
            </a>
          </Tooltip>
        ) : null}
      </div>
      {open ? (
        <Popover anchor={anchor} onClose={() => setOpen(false)} className="w-[240px]">
          <div ref={menu} role="menu" aria-label="Projects" onKeyDown={onKey}>
            {projects.map((p) => (
              <a
                key={p.id}
                role="menuitem"
                href={href({ name: "project", projectId: p.id })}
                aria-current={p.id === project.id || undefined}
                onClick={() => {
                  setOpen(false);
                  onPick?.();
                }}
                className={item}
              >
                <ProjectLogo name={p.name} size={20} />
                <span className="min-w-0 flex-1 truncate">{p.name}</span>
                {waiting.has(p.id) ? <StatusMark status="needs_approval" /> : null}
                {p.id === project.id ? <IconCheck size={14} className="shrink-0 text-muted" /> : null}
              </a>
            ))}
            <div className="my-1 border-t border-line" />
            <a
              role="menuitem"
              href={settingsHref}
              onClick={() => {
                setOpen(false);
                onPick?.();
              }}
              className={item}
            >
              <IconSettings size={15} className="mx-0.5 text-faint" />
              <span className="min-w-0 flex-1 truncate">Project settings</span>
            </a>
            <a
              role="menuitem"
              href="#/projects"
              onClick={() => {
                setOpen(false);
                onPick?.();
              }}
              className={item}
            >
              <IconProjects size={16} className="mx-0.5 text-faint" />
              <span className="min-w-0 flex-1 truncate">All projects</span>
            </a>
          </div>
        </Popover>
      ) : null}
    </>
  );
}

const FOLDS = (p: string) => `turnout.sidebar.folds.${p}`;
const SIDEBAR_VIEW_KEY = "turnout.sidebar.view.v1";

/** Sidebar chat grouping & filter preference, remembered across sessions. */
function useSidebarView(): [SidebarView, (next: SidebarView) => void] {
  const [view, setViewState] = useState<SidebarView>(() => {
    try {
      return parseSidebarView(localStorage.getItem(SIDEBAR_VIEW_KEY));
    } catch {
      return DEFAULT_SIDEBAR_VIEW;
    }
  });
  const setView = (next: SidebarView) => {
    setViewState(next);
    try {
      if (isDefaultSidebarView(next)) localStorage.removeItem(SIDEBAR_VIEW_KEY);
      else localStorage.setItem(SIDEBAR_VIEW_KEY, JSON.stringify(next));
    } catch {
      /* not kept */
    }
  };
  return [view, setView];
}

/** Branches the user folded or unfolded, kept per project. */
function useFolds(projectId: string): [Record<string, boolean>, (branch: string, open: boolean) => void] {
  const [folds, setFolds] = useState<Record<string, boolean>>(() => {
    try {
      return JSON.parse(localStorage.getItem(FOLDS(projectId)) ?? "{}") as Record<string, boolean>;
    } catch {
      return {};
    }
  });
  const set = (branch: string, open: boolean) =>
    setFolds((f) => {
      const next = { ...f, [branch]: open };
      try {
        localStorage.setItem(FOLDS(projectId), JSON.stringify(next));
      } catch {
        /* not kept */
      }
      return next;
    });
  return [folds, set];
}

/** A project's places, New chat, then its branches / grouped chats. */
function ProjectContents({ route, project, branch, collapsed, onClose }: { route: Route; project: Project; branch?: string; collapsed: boolean; onClose?: () => void }) {
  const projectId = project.id;
  const graphLoaded = useApp((s) => !!s.graphs[projectId]);
  const lanes = useApp((s) => s.graphs[projectId]?.lanes);
  const nodes = useApp((s) => s.nodes) ?? [];
  const chats = useProjectChats(projectId);
  const { settled, settle, unsettle } = useSettled();
  const offline = useHubLink().state === "offline";
  const mem = useMemory(projectId);
  const refs = useChatRefs(projectId);
  const [folds, setFold] = useFolds(projectId);
  const [view, setView] = useSidebarView();
  const [showArchived, setShowArchived] = useState(false);
  const [showSettledFlat, setShowSettledFlat] = useState(false);
  const [groupFolds, setGroupFolds] = useState<Record<string, boolean>>({});
  const [unfoldedKids, setUnfoldedKids] = useState<ReadonlySet<string>>(new Set());
  const inProject = "projectId" in route && route.projectId === projectId;
  const here = inProject ? route.name : null;
  const place = placeOfRoute(route);
  const current = inProject || route.name === "block" ? branch : undefined;
  const currentBlock = route.name === "block" ? route.blockId : null;
  const tree = useMemo(
    () => projectTree({ lanes, chats, settled, defaultBranch: project.default_branch, current, currentChat: currentBlock }),
    [lanes, chats, settled, project.default_branch, current, currentBlock],
  );
  const filteredBranches = useMemo(() => filterBranchNodes(tree, view.filter), [tree, view.filter]);
  const flat = useMemo(
    () => (view.groupBy === "flat" ? flatChats(tree, view.filter) : null),
    [tree, view.groupBy, view.filter],
  );
  const grouped = useMemo(
    () =>
      view.groupBy === "status" || view.groupBy === "agent" || view.groupBy === "node"
        ? groupedChats(tree, view.groupBy, view.filter, nodes)
        : null,
    [tree, view.groupBy, view.filter, nodes],
  );
  const viewSummary = sidebarViewSummary(view);
  const page = (name: string) => (collapsed ? `${name}, ${project.name}` : undefined);
  const archivedOpen = showArchived || tree.archived.some((n) => n.branch === current || (!!currentBlock && n.listed.has(currentBlock)));
  const toggleKids = (id: string) =>
    setUnfoldedKids((o) => {
      const next = new Set(o);
      if (!next.delete(id)) next.add(id);
      return next;
    });

  const branchRow = (n: BranchNode) => (
    <BranchRow
      key={n.branch}
      node={n}
      family={tree.family}
      open={unfolded(n, { current, currentChat: currentBlock, chosen: folds[n.branch] })}
      onFold={(open) => setFold(n.branch, open)}
      to={enterBranch(projectId, n.branch, mem, refs)}
      // On a branch's Code, Terminal or App, the branch is where you are; on a chat, the chat is.
      active={n.branch === current && isBranchPlace(place) && place !== "chat"}
      currentBlock={currentBlock}
      collapsed={collapsed}
      offline={offline}
      onOpen={onClose}
    />
  );

  const flatChatItem = (b: Block, inSettled: boolean) => (
    <FamilyChatRow
      key={b.id}
      block={b}
      family={tree.family}
      currentBlock={currentBlock}
      collapsed={false}
      settled={inSettled}
      showBranch
      offline={offline}
      unfoldedKids={unfoldedKids}
      onToggleKids={toggleKids}
      onOpen={onClose}
      onPin={(pinned) => void pinChat(b.id, pinned).catch(() => {})}
      onSettle={() => settle(b.id)}
      onRestore={() => unsettle(b.id)}
    />
  );

  const nonBranchSettled = flat?.settled ?? grouped?.settled ?? [];
  const flatSettledOpen =
    showSettledFlat ||
    nonBranchSettled.some((b) => b.id === currentBlock || descendants(tree.family, b.id).some((d) => d.block.id === currentBlock));
  const sectionLabel = collapsed || view.groupBy === "branch" ? "Branches" : "Chats";

  return (
    <>
      <div className="flex flex-col gap-0.5">
        <NavItem to={href({ name: "project", projectId })} active={here === "project"} collapsed={collapsed} icon={<PlaceIcon place="timeline" size={16} />} title={page("Timeline")} onClick={onClose}>
          Timeline
        </NavItem>
        <NavItem to={href({ name: "artifacts", projectId })} active={here === "artifacts"} collapsed={collapsed} icon={<PlaceIcon place="artifacts" size={16} />} title={page("Artifacts")} onClick={onClose}>
          Artifacts
        </NavItem>
        <NavItem to={href({ name: "dashboards", projectId })} active={here === "dashboards"} collapsed={collapsed} icon={<PlaceIcon place="dashboards" size={16} />} title={page("Dashboards")} onClick={onClose}>
          Dashboards
        </NavItem>
        <NavItem
          to={href({ name: "new-chat", projectId, ...(branch && inProject ? { branch } : {}) })}
          active={here === "new-chat"}
          collapsed={collapsed}
          soft
          icon={<IconPlus size={16} />}
          title={page("New chat")}
          onClick={onClose}
          // The key works on the project you are in.
          shortcut={here || chats.some((b) => b.id === currentBlock) ? "C" : undefined}
        >
          New chat
        </NavItem>
      </div>

      {!collapsed && tree.pinned.length ? (
        <section className="mt-4" aria-label="Pinned">
          <h2 className="flex items-center gap-1.5 px-2.5 pb-1.5 text-2xs font-medium text-faint">
            <IconPin size={11} className="shrink-0" />
            Pinned
          </h2>
          <ul className="flex flex-col gap-px">
            {tree.pinned.map((b) => (
              <ChatRow
                key={b.id}
                block={b}
                needs={needsYou(tree.family, b)}
                active={b.id === currentBlock}
                collapsed={false}
                showBranch
                offline={offline}
                onOpen={onClose}
                onPin={(pinned) => void pinChat(b.id, pinned).catch(() => {})}
                onSettle={() => settle(b.id)}
              />
            ))}
          </ul>
        </section>
      ) : null}

      <section className={cx("mt-4", collapsed && "mt-2 border-t border-line-soft pt-2")} aria-label={sectionLabel}>
        {!collapsed ? (
          <div className="flex items-center justify-between gap-1 pr-1 pb-1.5 pl-2.5">
            <h2 className="min-w-0 truncate text-2xs font-medium text-faint">
              {sectionLabel}
              {viewSummary ? <span className="font-normal text-ghost"> · {viewSummary}</span> : null}
            </h2>
            <SidebarViewButton view={view} onChange={setView} />
          </div>
        ) : null}
        {!graphLoaded && !chats.length ? (
          !collapsed ? (
            <div className="flex flex-col gap-1.5 px-2 pt-1" aria-busy="true">
              <div className="skeleton h-7 rounded-md" />
              <div className="skeleton h-7 w-4/5 rounded-md" />
            </div>
          ) : null
        ) : collapsed || view.groupBy === "branch" ? (
          filteredBranches.length ? (
            <div className={cx("flex flex-col", collapsed ? "gap-1" : "gap-0.5")}>{(collapsed ? tree.branches : filteredBranches).map(branchRow)}</div>
          ) : (
            <EmptyFilter onReset={() => setView({ ...view, filter: "all" })} />
          )
        ) : view.groupBy === "flat" && flat ? (
          flat.chats.length ? (
            <ul className="flex flex-col gap-px">{flat.chats.map((b) => flatChatItem(b, false))}</ul>
          ) : view.filter !== "all" ? (
            <EmptyFilter onReset={() => setView({ ...view, filter: "all" })} />
          ) : (
            <p className="px-2.5 py-1 text-2xs text-faint">No active chats</p>
          )
        ) : grouped ? (
          grouped.groups.length ? (
            <div className="flex flex-col gap-0.5">
              {grouped.groups.map((g) => {
                const open = groupFolds[g.id] ?? true;
                return (
                  <ChatGroupRow
                    key={g.id}
                    group={g}
                    open={open}
                    onFold={(next) => setGroupFolds((f) => ({ ...f, [g.id]: next }))}
                    renderChat={(b) => flatChatItem(b, false)}
                  />
                );
              })}
            </div>
          ) : view.filter !== "all" ? (
            <EmptyFilter onReset={() => setView({ ...view, filter: "all" })} />
          ) : (
            <p className="px-2.5 py-1 text-2xs text-faint">No active chats</p>
          )
        ) : null}

        {!collapsed && view.groupBy !== "branch" && nonBranchSettled.length ? (
          <div className="mt-2">
            <button
              type="button"
              aria-expanded={flatSettledOpen}
              onClick={() => setShowSettledFlat((v) => !v)}
              className="flex h-7 w-full items-center gap-1.5 rounded-md px-2 text-2xs font-medium text-faint hover:text-muted pointer-coarse:h-11"
            >
              <IconSettle size={12} className="shrink-0" />
              {nonBranchSettled.length} settled
              <IconChevron size={11} className={cx("shrink-0 transition-transform duration-150", flatSettledOpen && "rotate-90")} />
            </button>
            {flatSettledOpen ? <ul className="flex flex-col gap-px">{nonBranchSettled.map((b) => flatChatItem(b, true))}</ul> : null}
          </div>
        ) : null}

        {tree.archived.length && !collapsed && view.filter === "all" ? (
          <div className="mt-2">
            <button
              type="button"
              aria-expanded={archivedOpen}
              onClick={() => setShowArchived((v) => !v)}
              className="flex h-7 w-full items-center gap-1.5 rounded-md px-2 text-2xs font-medium text-faint hover:text-muted pointer-coarse:h-11"
            >
              <IconChevron size={12} className={cx("shrink-0 transition-transform duration-150", archivedOpen && "rotate-90")} />
              Archived ({tree.archived.length})
            </button>
            {archivedOpen ? <div className="flex flex-col gap-0.5">{tree.archived.map(branchRow)}</div> : null}
          </div>
        ) : null}
      </section>
    </>
  );
}

const GROUP_OPTIONS: readonly { value: SidebarGroupBy; label: string; hint: string }[] = [
  { value: "branch", label: GROUP_LABEL.branch, hint: "Branches with their chats" },
  { value: "flat", label: GROUP_LABEL.flat, hint: "All chats, newest first" },
  { value: "status", label: GROUP_LABEL.status, hint: "Needs you, working, failed, ready" },
  { value: "agent", label: GROUP_LABEL.agent, hint: "Grouped by coding agent" },
  { value: "node", label: GROUP_LABEL.node, hint: "Grouped by computer or sandbox" },
];

const FILTER_OPTIONS: readonly { value: SidebarFilter; label: string; hint?: string }[] = [
  { value: "all", label: FILTER_LABEL.all },
  { value: "active", label: FILTER_LABEL.active, hint: "Working, waiting, or failed" },
  { value: "needs_you", label: FILTER_LABEL.needs_you, hint: "Waiting for your answer" },
];

/** Quiet filter & grouping trigger on the sidebar's Branches/Chats header. */
function SidebarViewButton({ view, onChange }: { view: SidebarView; onChange: (next: SidebarView) => void }) {
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLButtonElement>(null);
  const custom = !isDefaultSidebarView(view);
  const summary = sidebarViewSummary(view);

  return (
    <>
      <button
        ref={anchor}
        type="button"
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label="Group and filter chats"
        title={summary ? `View: ${summary}` : "Group and filter chats"}
        onClick={() => setOpen((o) => !o)}
        className={cx(
          "inline-flex size-6 shrink-0 items-center justify-center rounded-md pointer-coarse:size-9",
          custom || open ? "bg-fg/[0.08] text-fg" : "text-faint hover:bg-fg/[0.05] hover:text-fg",
        )}
      >
        <IconFilter size={13} />
      </button>
      {open ? (
        <Popover anchor={anchor} align="end" onClose={() => setOpen(false)} className="w-60 p-1.5">
          <div role="menu" aria-label="Group and filter chats" className="flex flex-col gap-0.5">
            <div className="flex items-center justify-between px-2 pt-1 pb-0.5">
              <span className="text-2xs font-medium tracking-wide text-faint uppercase">Group by</span>
              {custom ? (
                <button
                  type="button"
                  onClick={() => {
                    onChange(DEFAULT_SIDEBAR_VIEW);
                    setOpen(false);
                  }}
                  className="rounded px-1 text-2xs text-muted hover:bg-fg/[0.06] hover:text-fg"
                >
                  Reset
                </button>
              ) : null}
            </div>
            {GROUP_OPTIONS.map((opt) => {
              const checked = view.groupBy === opt.value;
              return (
                <button
                  key={opt.value}
                  type="button"
                  role="menuitemradio"
                  aria-checked={checked}
                  onClick={() => {
                    onChange({ ...view, groupBy: opt.value });
                    setOpen(false);
                  }}
                  className={cx(
                    "flex items-start gap-2 rounded-lg px-2 py-1.5 text-left text-xs pointer-coarse:py-2.5",
                    checked ? "bg-fg/[0.07] text-fg" : "text-fg hover:bg-fg/[0.05]",
                  )}
                >
                  <span className="min-w-0 flex-1">
                    <span className="block font-medium">{opt.label}</span>
                    <span className="block text-2xs text-muted">{opt.hint}</span>
                  </span>
                  {checked ? <IconCheck size={13} className="mt-0.5 shrink-0 text-fg" /> : null}
                </button>
              );
            })}
            <div className="my-1 border-t border-line" />
            <div className="px-2 pt-0.5 pb-0.5 text-2xs font-medium tracking-wide text-faint uppercase">Show</div>
            {FILTER_OPTIONS.map((opt) => {
              const checked = view.filter === opt.value;
              return (
                <button
                  key={opt.value}
                  type="button"
                  role="menuitemradio"
                  aria-checked={checked}
                  onClick={() => {
                    onChange({ ...view, filter: opt.value });
                    setOpen(false);
                  }}
                  className={cx(
                    "flex items-start gap-2 rounded-lg px-2 py-1.5 text-left text-xs pointer-coarse:py-2.5",
                    checked ? "bg-fg/[0.07] text-fg" : "text-fg hover:bg-fg/[0.05]",
                  )}
                >
                  <span className="min-w-0 flex-1">
                    <span className="block font-medium">{opt.label}</span>
                    {opt.hint ? <span className="block text-2xs text-muted">{opt.hint}</span> : null}
                  </span>
                  {checked ? <IconCheck size={13} className="mt-0.5 shrink-0 text-fg" /> : null}
                </button>
              );
            })}
          </div>
        </Popover>
      ) : null}
    </>
  );
}

function EmptyFilter({ onReset }: { onReset: () => void }) {
  return (
    <div className="flex items-center justify-between gap-2 px-2.5 py-1.5 text-xs text-faint">
      <span>No matching chats</span>
      <button type="button" onClick={onReset} className="rounded px-1.5 py-0.5 text-2xs font-medium text-muted hover:bg-fg/[0.06] hover:text-fg">
        Show all
      </button>
    </div>
  );
}

/** One collapsible group when grouped by status, agent, or node. */
function ChatGroupRow({
  group: g,
  open,
  onFold,
  renderChat,
}: {
  group: ChatGroup;
  open: boolean;
  onFold: (open: boolean) => void;
  renderChat: (b: Block) => ReactNode;
}) {
  const title = g.kind === "agent" ? harnessLabel(g.key as HarnessKind) : g.label;
  const icon =
    g.kind === "status" ? (
      <StatusMark status={g.key as BlockStatus} label={false} className="w-3.5!" />
    ) : g.kind === "agent" ? (
      <AgentLogo agent={g.key as HarnessKind} size={13} mono />
    ) : g.key === "sandbox" ? (
      <IconSandbox size={13} className="shrink-0 text-faint" />
    ) : g.key === "host" ? (
      <IconMonitor size={13} className="shrink-0 text-faint" />
    ) : (
      <IconServer size={13} className="shrink-0 text-faint" />
    );
  const rollup = !open && (g.needs || g.working);
  return (
    <section aria-label={title} className="flex flex-col">
      <button
        type="button"
        aria-expanded={open}
        onClick={() => onFold(!open)}
        className="group flex h-8 min-w-0 items-center gap-1.5 rounded-lg pr-2 pl-1 text-left text-sm text-muted hover:bg-fg/[0.045] hover:text-fg pointer-coarse:h-11"
      >
        <span className="flex size-5 shrink-0 items-center justify-center text-faint group-hover:text-fg">
          <IconChevron size={12} className={cx("transition-transform duration-150", open && "rotate-90")} />
        </span>
        <span className="flex shrink-0 items-center">{icon}</span>
        <span className={cx("min-w-0 flex-1 truncate text-xs font-medium", g.needs || g.working ? "text-fg" : "text-muted group-hover:text-fg")}>
          {title}
        </span>
        {rollup ? <StatusMark status={g.needs ? "needs_approval" : "running"} /> : null}
        <span className="shrink-0 text-2xs tabular-nums text-faint">{g.chats.length}</span>
      </button>
      {open ? <ul className="flex flex-col gap-px pl-3">{g.chats.map(renderChat)}</ul> : null}
    </section>
  );
}

/** A top-level chat with its subagent family nested underneath (shared by branch, flat, and grouped views). */
function FamilyChatRow({
  block: b,
  family,
  currentBlock,
  collapsed,
  settled,
  showBranch,
  offline,
  unfoldedKids,
  onToggleKids,
  onOpen,
  onPin,
  onSettle,
  onRestore,
}: {
  block: Block;
  family: Family<Block>;
  currentBlock: string | null;
  collapsed: boolean;
  settled: boolean;
  showBranch?: boolean;
  offline: boolean;
  unfoldedKids: ReadonlySet<string>;
  onToggleKids: (id: string) => void;
  onOpen?: () => void;
  onPin: (pinned: boolean) => void;
  onSettle: () => void;
  onRestore: () => void;
}) {
  const below = shownBelow(family, b.id, currentBlock);
  const sum = summarise(below.filter((d) => !spent(d.block)).map((d) => d.block));
  const kidsOpen = unfoldedKids.has(b.id) || (!!currentBlock && descendants(family, b.id).some((d) => d.block.id === currentBlock));
  return (
    <ChatRow
      block={b}
      needs={needsYou(family, b)}
      active={b.id === currentBlock}
      collapsed={collapsed}
      settled={settled}
      showBranch={showBranch}
      offline={offline}
      onOpen={onOpen}
      onPin={onPin}
      onSettle={onSettle}
      onRestore={onRestore}
      family={below.length ? { summary: sum, open: kidsOpen, onToggle: () => onToggleKids(b.id) } : undefined}
    >
      {kidsOpen && !collapsed
        ? below.map((d) => (
            <ChatRow key={d.block.id} block={d.block} needs={d.block.status === "needs_approval"} depth={d.depth} active={d.block.id === currentBlock} collapsed={false} settled={settled} onOpen={onOpen} />
          ))
        : null}
    </ChatRow>
  );
}

const ts = (b: Block) => b.updated_at || b.created_at;

/** Two-character lowercase mono monogram for a branch in the 56px collapsed rail. */
function branchMonogram(branch: string): string {
  const leaf = branch.split("/").filter(Boolean).pop() ?? branch;
  const parts = leaf.split(/[-_.\s]+/).filter(Boolean);
  if (parts.length >= 2) return `${parts[0][0]}${parts[1][0]}`.toLowerCase();
  return leaf.slice(0, 2).toLowerCase() || "?";
}

/** Rich multi-line tooltip for a branch in the collapsed rail: name, state, and active chats. */
function branchTooltip(n: BranchNode): string {
  const facts: string[] = [];
  if (n.needs) facts.push("Needs you");
  else if (n.working) facts.push("Working");
  const dirty = n.lane?.dirty?.files ?? 0;
  if (dirty > 0) facts.push(`${dirty} uncommitted`);
  const head = facts.length ? `${n.branch} — ${facts.join(", ")}` : n.branch;
  if (!n.chats.length) return `${head}\nNo active chats`;
  const lines = n.chats.slice(0, 4).map((b) => {
    const t = b.title || "Untitled chat";
    const s = b.status === "needs_approval" ? " (Needs you)" : b.status === "running" ? " (Working)" : b.status === "failed" ? " (Failed)" : "";
    return `• ${t}${s}`;
  });
  if (n.chats.length > 4) lines.push(`+${n.chats.length - 4} more`);
  return `${head}\n${lines.join("\n")}`;
}

/** One branch: its name (goes to where you were on it), a fold, and when unfolded its chats and "N settled". */
function BranchRow({
  node: n,
  family,
  open,
  onFold,
  to,
  active,
  currentBlock,
  collapsed,
  offline,
  onOpen,
}: {
  node: BranchNode;
  family: Family<Block>;
  open: boolean;
  onFold: (open: boolean) => void;
  to: string;
  active: boolean;
  currentBlock: string | null;
  collapsed: boolean;
  offline: boolean;
  onOpen?: () => void;
}) {
  const { settle, unsettle } = useSettled();
  const [showSettled, setShowSettled] = useState(false);
  const [unfoldedKids, setUnfoldedKids] = useState<ReadonlySet<string>>(new Set());
  const settledOpen = showSettled || n.settled.some((b) => b.id === currentBlock || descendants(family, b.id).some((d) => d.block.id === currentBlock));
  const toggleKids = (id: string) =>
    setUnfoldedKids((o) => {
      const next = new Set(o);
      if (!next.delete(id)) next.add(id);
      return next;
    });

  const rows = (b: Block, inSettled: boolean) => (
    <FamilyChatRow
      key={b.id}
      block={b}
      family={family}
      currentBlock={currentBlock}
      collapsed={collapsed}
      settled={inSettled}
      offline={offline}
      unfoldedKids={unfoldedKids}
      onToggleKids={toggleKids}
      onOpen={onOpen}
      onPin={(pinned) => void pinChat(b.id, pinned).catch(() => {})}
      onSettle={() => settle(b.id)}
      onRestore={() => unsettle(b.id)}
    />
  );

  if (collapsed) {
    // The narrow 56px rail: one compact branch entry per branch (monogram + status pip + rich tooltip),
    // taking you directly back to where you were on that branch.
    const branchHere = active || (!!currentBlock && n.listed.has(currentBlock));
    const hasFailed = n.chats.some((b) => b.status === "failed");
    const state = n.needs
      ? "Needs you"
      : n.working
        ? "Working"
        : hasFailed
          ? "Failed"
          : n.chats.length
            ? `${n.chats.length} ${n.chats.length === 1 ? "chat" : "chats"}`
            : undefined;
    return (
      <a
        href={to}
        onClick={onOpen}
        aria-current={branchHere ? "page" : undefined}
        aria-label={state ? `${n.branch}, ${state}` : n.branch}
        title={branchTooltip(n)}
        className={cx(
          "relative flex h-8.5 w-full items-center justify-center rounded-lg font-mono text-xs font-medium pointer-coarse:h-11",
          branchHere ? "bg-fg/[0.085] text-fg" : n.needs || n.working ? "text-fg hover:bg-fg/[0.045]" : "text-muted hover:bg-fg/[0.045] hover:text-fg",
        )}
      >
        <span aria-hidden>{branchMonogram(n.branch)}</span>
        {n.needs ? (
          <span aria-hidden className="absolute top-1 right-1 size-2 rounded-[2.5px] bg-warn" />
        ) : n.working ? (
          <span aria-hidden className="absolute top-1.5 right-1.5 size-1.5 rounded-full bg-fg" />
        ) : hasFailed ? (
          <span aria-hidden className="absolute top-1.5 right-1.5 size-1.5 rounded-full bg-err" />
        ) : null}
      </a>
    );
  }

  const rollup = !open && (n.needs || n.working);
  return (
    <section aria-label={n.branch} className="flex flex-col">
      <div className={cx("group flex h-8 min-w-0 items-center rounded-lg pointer-coarse:h-11", active ? "bg-fg/[0.08]" : "hover:bg-fg/[0.045]")}>
        <button
          type="button"
          aria-expanded={open}
          aria-label={`${open ? "Fold" : "Unfold"} ${n.branch}`}
          onClick={() => onFold(!open)}
          className="flex h-full w-6 shrink-0 items-center justify-center rounded-lg text-faint hover:text-fg pointer-coarse:w-9"
        >
          <IconChevron size={12} className={cx("transition-transform duration-150", open && "rotate-90")} />
        </button>
        <a
          href={to}
          onClick={() => {
            if (!open) onFold(true);
            onOpen?.();
          }}
          aria-current={active ? "page" : undefined}
          className={cx("flex h-full min-w-0 flex-1 items-center gap-2 pr-2 text-sm", active || n.needs || n.working ? "text-fg" : "text-muted group-hover:text-fg")}
        >
          <BranchName name={n.branch} iconClassName="text-faint" className="min-w-0" />
          {/* Folded, what goes on under it still shows: needs you before working. */}
          {rollup ? <StatusMark status={n.needs ? "needs_approval" : "running"} className="ml-auto" /> : null}
          <Uncommitted dirty={n.lane?.dirty ?? undefined} projectId={n.lane?.blocks[0]?.project_id ?? ""} branch={n.branch} size="count" link={false} className={rollup ? "" : "ml-auto"} />
        </a>
      </div>
      {open ? (
        <ul className="flex flex-col gap-px pl-3">
          {n.chats.map((b) => rows(b, false))}
          {n.settled.length ? (
            <li>
              <button
                type="button"
                aria-expanded={settledOpen}
                onClick={() => setShowSettled((v) => !v)}
                className="flex h-7 w-full items-center gap-1.5 rounded-md pl-2 text-2xs font-medium text-faint hover:text-muted pointer-coarse:h-11"
              >
                <IconSettle size={12} className="shrink-0" />
                {n.settled.length} settled
                <IconChevron size={11} className={cx("shrink-0 transition-transform duration-150", settledOpen && "rotate-90")} />
              </button>
              {settledOpen ? <ul className="flex flex-col gap-px">{n.settled.map((b) => rows(b, true))}</ul> : null}
            </li>
          ) : null}
          {!n.chats.length && !n.settled.length ? <li className="py-1 pl-2 text-2xs text-faint">No chats</li> : null}
        </ul>
      ) : null}
    </section>
  );
}

function ChatRow({
  block: b,
  needs,
  active,
  collapsed,
  settled,
  showBranch,
  offline,
  depth = 0,
  family,
  onOpen,
  onPin,
  onSettle,
  onRestore,
  children,
}: {
  block: Block;
  needs: boolean;
  active: boolean;
  collapsed: boolean;
  settled?: boolean;
  /** Show the chat's branch underneath (used in the top-level Pinned section). */
  showBranch?: boolean;
  offline?: boolean;
  /** How far below the chat that started it (0: a chat of its own). */
  depth?: number;
  /** Its subagents, folded under it. */
  family?: { summary: Summary; open: boolean; onToggle: () => void };
  onOpen?: () => void;
  onPin?: (pinned: boolean) => void;
  onSettle?: () => void;
  onRestore?: () => void;
  /** Its subagents' rows, when unfolded. */
  children?: ReactNode;
}) {
  const title = b.title || "Untitled chat";
  const pinned = b.pinned_at != null;
  const shown = needs ? "needs_approval" : b.status;
  const state = needs ? "Needs you" : STATUS_LABEL[b.status];
  const age = relativeTime(ts(b));
  const mark = <StatusMark status={shown} label={!collapsed} className={cx("w-4!", settled && "opacity-60")} />;

  if (collapsed) {
    return (
      <li>
        <a
          href={href({ name: "block", blockId: b.id, tab: "session" })}
          aria-current={active ? "page" : undefined}
          aria-label={`${title}, ${state}`}
          title={`${title}, on ${b.branch}. ${state}, ${age}`}
          className={cx("flex h-8 items-center justify-center rounded-lg", active ? "bg-fg/[0.08]" : "hover:bg-fg/[0.045]")}
        >
          {mark}
        </a>
      </li>
    );
  }

  return (
    <li className="flex flex-col" data-depth={depth || undefined}>
      <div
        className={cx("group flex items-center rounded-lg", active ? "bg-fg/[0.085]" : "hover:bg-fg/[0.045]")}
        // Under the chat that started it, in steps of the width of the mark.
        style={depth ? { marginLeft: Math.min(depth, 3) * 14 } : undefined}
      >
        {/* The marks are centred on the title, one line or two. The action marks have their own room after the title,
            shown or not, so the title never runs under them and never reflows when pointed at. */}
        <a
          href={href({ name: "block", blockId: b.id, tab: "session" })}
          onClick={onOpen}
          aria-current={active ? "page" : undefined}
          // The title has the room; what it is and when go on hover.
          title={`${title}\n${b.branch} · ${state}, ${age}`}
          className={cx("flex min-w-0 flex-1 items-center gap-2 rounded-lg py-1.5 pl-2.5 outline-none pointer-coarse:py-2.5", depth ? "pr-2" : "pr-1")}
        >
          <span className="flex shrink-0 items-center">{mark}</span>
          <span className="flex min-w-0 flex-1 flex-col">
            <span className={cx("line-clamp-2 min-w-0 text-sm leading-[19px] break-words", active || (!settled && (needs || b.status === "running" || b.status === "failed")) ? "text-fg" : settled ? "text-faint" : "text-muted group-hover:text-fg")}>
              {title}
            </span>
            {showBranch ? <span className="truncate font-mono text-2xs leading-tight text-faint">{b.branch}</span> : null}
          </span>
        </a>
        {depth ? null : (
          <span className={cx("flex shrink-0 items-center gap-0.5", !family && "mr-1")}>
            {onPin ? (
              <button
                type="button"
                aria-label={pinned ? "Unpin chat" : "Pin chat"}
                aria-pressed={pinned}
                disabled={offline}
                title={offline ? NEEDS_HUB : pinned ? "Unpin this chat" : "Pin this chat to the top"}
                onClick={() => onPin(!pinned)}
                className={cx(
                  "flex size-6 items-center justify-center rounded-md transition-opacity disabled:cursor-not-allowed disabled:opacity-40",
                  pinned
                    ? "text-fg opacity-70 hover:bg-fg/[0.08] hover:opacity-100"
                    : cx("text-faint opacity-0 hover:bg-fg/[0.08] hover:text-fg group-focus-within:opacity-100 group-hover:opacity-100 [@media(pointer:coarse)]:opacity-100", active && "bg-fg/[0.08]"),
                )}
              >
                <IconPin size={12} fill={pinned ? "currentColor" : "none"} />
              </button>
            ) : null}
            {/* The settle mark, while pointed at (always there on touch); held down on a settled chat. */}
            <span className="flex shrink-0 items-center opacity-0 transition-opacity group-focus-within:opacity-100 group-hover:opacity-100 [@media(pointer:coarse)]:opacity-100">
              <button
                type="button"
                aria-label={settled ? UNSETTLE : SETTLE}
                title={settled ? "Bring this chat back among the others" : "Done with it: put this chat away under its branch"}
                onClick={settled ? onRestore : onSettle}
                className={cx("flex size-6 items-center justify-center rounded-md", active ? "bg-fg/[0.08]" : "bg-fg/[0.045]", settleTone(!!settled))}
              >
                <IconSettle size={13} />
              </button>
            </span>
          </span>
        )}
        {family ? (
          <button
            type="button"
            aria-expanded={family.open}
            aria-label={subagentWords(family.summary)}
            title={subagentWords(family.summary)}
            onClick={family.onToggle}
            className="mr-1 flex h-6 shrink-0 items-center gap-1 rounded-[5px] px-1 text-2xs text-faint hover:text-fg"
          >
            {family.summary.running ? <StatusMark status="running" label={false} /> : null}
            <span className="tabular-nums">{family.summary.total}</span>
            <IconChevron size={11} className={cx("shrink-0 transition-transform duration-150", family.open && "rotate-90")} />
          </button>
        ) : null}
      </div>
      {children ? <ul className="flex flex-col gap-px">{children}</ul> : null}
    </li>
  );
}

function NavItem({
  to,
  active,
  soft,
  icon,
  children,
  collapsed,
  shortcut,
  note,
  title,
  onClick,
}: {
  to: string;
  active: boolean;
  /** Subtle framed surface for the primary sidebar action (New chat). */
  soft?: boolean;
  icon: ReactNode;
  children: string;
  collapsed: boolean;
  shortcut?: string;
  note?: ReactNode;
  /** Tooltip of the narrow sidebar, if the name alone doesn't say enough. */
  title?: string;
  onClick?: () => void;
}) {
  return (
    <a
      href={to}
      onClick={onClick}
      aria-current={active ? "page" : undefined}
      aria-label={collapsed ? children : undefined}
      title={collapsed ? (title ?? children) : undefined}
      className={cx(
        "flex h-8.5 items-center gap-2.5 rounded-lg text-sm font-medium pointer-coarse:h-11",
        collapsed ? "justify-center" : "px-2.5",
        soft && !collapsed && "mt-1",
        active
          ? "bg-fg/[0.085] text-fg"
          : soft && !collapsed
            ? "bg-fg/[0.04] text-fg outline -outline-offset-1 outline-line hover:bg-fg/[0.075] hover:outline-line-strong"
            : "text-muted hover:bg-fg/[0.045] hover:text-fg",
      )}
    >
      <span aria-hidden className={cx("inline-flex shrink-0", !active && !soft && "text-faint", soft && !active && "text-muted")}>
        {icon}
      </span>
      {collapsed ? null : children}
      {!collapsed && (shortcut || note) ? (
        <span className="ml-auto inline-flex text-2xs font-normal">
          {shortcut ? (
            <span aria-hidden className="pointer-coarse:hidden">
              <Kbd>{shortcut}</Kbd>
            </span>
          ) : (
            note
          )}
        </span>
      ) : null}
    </a>
  );
}

const THEME_CHOICES: { value: ThemePreference; label: string; icon: (size: number) => ReactNode }[] = [
  { value: "system", label: "System", icon: (s) => <IconMonitor size={s} /> },
  { value: "light", label: "Light", icon: (s) => <IconSun size={s} /> },
  { value: "dark", label: "Dark", icon: (s) => <IconMoon size={s} /> },
];

/** Quiet theme toggle in the sidebar footer: segmented System / Light / Dark when expanded, cycle button when collapsed. */
function SidebarThemeToggle({ collapsed }: { collapsed: boolean }) {
  const { preference, dark, set, cycle } = useTheme();
  const current = THEME_CHOICES.find((c) => c.value === preference) ?? THEME_CHOICES[0];
  if (collapsed) {
    return (
      <Tooltip content={`Theme: ${current.label} (click to switch)`} side="right">
        <button
          type="button"
          aria-label={`Theme: ${current.label}`}
          onClick={() => cycle()}
          className="flex h-9 w-full items-center justify-center rounded-lg text-faint hover:bg-fg/[0.045] hover:text-fg pointer-coarse:h-11"
        >
          {preference === "system" ? <IconMonitor size={15} /> : dark ? <IconMoon size={15} /> : <IconSun size={15} />}
        </button>
      </Tooltip>
    );
  }
  return (
    <div className="flex items-center justify-between gap-2 px-2.5 py-1">
      <span className="text-xs font-medium text-faint select-none">Theme</span>
      <div role="radiogroup" aria-label="Color theme" className="inline-flex items-center gap-0.5 rounded-lg bg-fg/[0.045] p-0.5">
        {THEME_CHOICES.map((c) => {
          const active = preference === c.value;
          return (
            <Tooltip key={c.value} content={`${c.label} theme`} side="top">
              <button
                type="button"
                role="radio"
                aria-checked={active}
                aria-label={`${c.label} theme`}
                onClick={() => set(c.value)}
                className={cx(
                  "inline-flex h-6 w-7 items-center justify-center rounded-md select-none pointer-coarse:h-9 pointer-coarse:w-9",
                  active
                    ? "bg-overlay text-fg shadow-sheet outline -outline-offset-1 outline-line-soft"
                    : "text-faint hover:text-fg",
                )}
              >
                {c.icon(13)}
              </button>
            </Tooltip>
          );
        })}
      </div>
    </div>
  );
}

function SidebarAccount({
  collapsed,
  active,
  usageActive,
  onClose,
}: {
  collapsed: boolean;
  active: boolean;
  usageActive: boolean;
  onClose?: () => void;
}) {
  const user = useApp((s) => s.currentUser);
  const label = user ? user.display_name || user.username : null;
  if (collapsed) {
    return (
      <>
        <NavItem to="#/usage" active={usageActive} collapsed icon={<IconUsage size={16} />} onClick={onClose}>
          Usage
        </NavItem>
        {user ? (
          <NavItem to="#/settings/account" active={active} collapsed icon={<IconUser size={16} />} title={`${label} (@${user.username})`} onClick={onClose}>
            Account
          </NavItem>
        ) : null}
      </>
    );
  }
  return (
    <div className="mt-1 flex items-center gap-1 border-t border-line-soft pt-1.5">
      {user ? (
        <a
          href="#/settings/account"
          onClick={onClose}
          aria-current={active ? "page" : undefined}
          className={cx(
            "flex h-8.5 min-w-0 flex-1 items-center gap-2 rounded-lg px-2.5 text-sm font-medium pointer-coarse:h-11",
            active ? "bg-fg/[0.085] text-fg" : "text-muted hover:bg-fg/[0.045] hover:text-fg",
          )}
        >
          <IconUser size={15} className={cx("shrink-0", !active && "text-faint")} />
          <span className="min-w-0 flex-1 truncate">{label}</span>
        </a>
      ) : null}
      <a
        href="#/usage"
        onClick={onClose}
        aria-current={usageActive ? "page" : undefined}
        className={cx(
          "flex h-8.5 shrink-0 items-center gap-1.5 rounded-lg px-2 text-sm font-medium pointer-coarse:h-11",
          !user && "flex-1 gap-2.5 px-2.5",
          usageActive ? "bg-fg/[0.085] text-fg" : "text-muted hover:bg-fg/[0.045] hover:text-fg",
        )}
      >
        <IconUsage size={15} className={cx("shrink-0", !usageActive && "text-faint")} />
        <span>Usage</span>
      </a>
      {user ? (
        <Tooltip content="Sign out" side="top">
          <IconButton
            label="Sign out"
            tooltip={false}
            size="sm"
            onClick={() => {
              onClose?.();
              logout();
            }}
          >
            <IconLogout size={15} />
          </IconButton>
        </Tooltip>
      ) : null}
    </div>
  );
}

// --- header -----------------------------------------------------------------------------

/** Back and forward, at the start of the bar (desk; the phone has Back in place of the logo). */
function HistoryButtons({ back, forward }: { back: boolean; forward: boolean }) {
  const mac = isMac();
  return (
    <span className="-ml-1 hidden shrink-0 items-center desk:inline-flex">
      <Tooltip content="Back" shortcut={mac ? "⌘[" : "Alt ←"} side="bottom">
        <IconButton label="Back" tooltip={false} size="sm" disabled={!back} onClick={goBack} className="disabled:bg-transparent disabled:text-ghost">
          <IconBack size={16} />
        </IconButton>
      </Tooltip>
      <Tooltip content="Forward" shortcut={mac ? "⌘]" : "Alt →"} side="bottom">
        <IconButton label="Forward" tooltip={false} size="sm" disabled={!forward} onClick={goForward} className="disabled:bg-transparent disabled:text-ghost">
          <IconChevron size={16} />
        </IconButton>
      </Tooltip>
    </span>
  );
}

const sep = <IconChevron size={13} className="shrink-0 text-ghost" />;
const crumbLink = "flex min-w-0 items-center gap-1.5 rounded-md px-1.5 py-0.5 text-muted hover:bg-fg/[0.05] hover:text-fg";

/** Where you are, and only that: project › branch ▾ › place › chat (a subagent's parent first). */
function Breadcrumbs({ route, project, branch, place, chat }: { route: Route; project: Project | undefined; branch?: string; place: ReturnType<typeof placeOfRoute>; chat: Block | undefined }) {
  const projectId = project?.id ?? ("projectId" in route ? route.projectId : chat?.project_id);
  const offline = useHubLink().state === "offline";
  const mem = useMemory(projectId);
  const refs = useChatRefs(projectId);
  const parentId = chat?.started_by && !chat.started_by.detached ? chat.started_by.chat : null;
  const parent = useApp((s) => (parentId ? (s.details[parentId]?.block ?? graphBlock(s, parentId)) : undefined));

  const items: ReactNode[] = [];
  if (route.name === "nodes" || route.name === "usage" || route.name === "settings" || route.name === "projects" || !projectId) {
    items.push(
      <span key="page" aria-current="page" className="truncate px-1 font-medium text-fg">
        {route.name === "nodes" ? "Nodes" : route.name === "usage" ? "Usage" : route.name === "settings" ? "Settings" : "Projects"}
      </span>,
    );
  } else {
    items.push(
      <a key="project" href={href({ name: "project", projectId })} className={cx(crumbLink, "shrink-0")}>
        {project ? <ProjectLogo name={project.name} size={18} /> : null}
        <span className="max-w-[12rem] truncate">{project?.name ?? "Project"}</span>
      </a>,
    );
    if (branch) items.push(<PageBranch key="branch" projectId={projectId} branch={branch} route={route} />);
    // The place, a link to it while something more precise follows.
    const placeName = place ? placeLabel(place) : null;
    const deeper = route.name === "block" || route.name === "new-chat";
    if (placeName && branch && isBranchPlace(place) && deeper) items.push(<a key="place" href={placeHref(projectId, branch, place, mem, refs)} className={cx(crumbLink, "shrink-0")}>{placeName}</a>);
    else if (placeName && deeper && place && !isBranchPlace(place)) items.push(<a key="place" href={projectPlaceHref(projectId, place)} className={cx(crumbLink, "shrink-0")}>{placeName}</a>);
    else if (placeName) items.push(<span key="place" aria-current="page" className="shrink-0 px-1 font-medium text-fg">{placeName}</span>);
    if (route.name === "block") {
      if (parent) items.push(<a key="parent" href={href({ name: "block", blockId: parent.id, tab: "session" })} className={cx(crumbLink, "max-w-[12rem] shrink")}><span className="truncate">{parent.title || "Untitled chat"}</span></a>);
      const title = chat?.title || "Chat";
      const full = route.tab !== "session";
      items.push(
        full ? (
          <a key="chat" href={href({ name: "block", blockId: route.blockId, tab: "session" })} className={cx(crumbLink, "shrink")}><span className="truncate">{title}</span></a>
        ) : (
          <span key="chat" aria-current="page" className="flex min-w-0 shrink px-1 font-medium text-fg">
            <span className="truncate" onDoubleClick={chat && !offline ? () => requestRename(chat.id) : undefined} title={chat && !offline ? "Double click to rename" : undefined}>
              {title}
            </span>
          </span>
        ),
      );
      if (full) items.push(<span key="full" aria-current="page" className="shrink-0 px-1 font-medium text-fg">{route.tab === "screen" ? "Screen" : "Browser"}</span>);
    } else if (route.name === "new-chat") {
      items.push(<span key="new" aria-current="page" className="shrink-0 px-1 font-medium text-fg">New chat</span>);
    } else if (route.name === "project-settings") {
      items.push(<span key="settings" aria-current="page" className="shrink-0 px-1 font-medium text-fg">Settings</span>);
    }
  }

  return (
    // Clipped where a narrow window has no room left (the padding keeps the focus ring in).
    <nav aria-label="Breadcrumb" className="-mx-1 min-w-0 flex-1 overflow-hidden px-1">
      <ol className="flex min-w-0 items-center gap-1 py-1 text-sm">
        {items.map((it, i) => (
          // The chat (last) gives way first, then the branch's name; the rest keep their size.
          <li key={i} className={cx("flex min-w-0 items-center gap-1", i === items.length - 1 ? "shrink" : isValidElement(it) && it.key === "branch" ? "shrink-[0.001]" : "shrink-0")}>
            {it}
            {i < items.length - 1 ? sep : null}
          </li>
        ))}
      </ol>
    </nav>
  );
}

/** The phone's title: the branch (its switcher) when the page is about one, else the page's name. */
function PhoneTitle({ route, project, branch, place }: { route: Route; project: Project | undefined; branch?: string; place: ReturnType<typeof placeOfRoute> }) {
  const projectId = project?.id ?? ("projectId" in route ? route.projectId : undefined);
  if (projectId && branch) {
    return (
      <div className="flex min-w-0 flex-1 items-center">
        <PageBranch projectId={projectId} branch={branch} route={route} className="max-w-full" />
      </div>
    );
  }
  const name =
    route.name === "nodes"
      ? "Nodes"
      : route.name === "usage"
        ? "Usage"
        : route.name === "settings" || route.name === "project-settings"
          ? "Settings"
          : route.name === "projects" || !place
            ? route.name === "new-chat"
              ? "New chat"
              : "Projects"
            : placeLabel(place);
  return (
    <h2 className="flex min-w-0 flex-1 items-center gap-2 text-sm font-medium text-fg">
      {project && route.name !== "nodes" && route.name !== "usage" && route.name !== "settings" ? <ProjectLogo name={project.name} size={18} /> : null}
      <span className="truncate">{name}</span>
    </h2>
  );
}

/** The place row of a desk: a branch's four places, or the project's three, as one switch (icon and word; the icon
 * alone where the row is narrow); at its end, what stands beside a chat (`PaneSlot`), quieter. */
function PlaceRow({ projectId, branch, place, paneRef }: { projectId: string; branch?: string; place: ReturnType<typeof placeOfRoute>; paneRef: (el: HTMLElement | null) => void }) {
  const mem = useMemory(projectId);
  const refs = useChatRefs(projectId);
  const mac = isMac();
  const places = branch
    ? BRANCH_PLACES.map((p, i) => ({ key: p.place, label: p.label, href: placeHref(projectId, branch, p.place, mem, refs), active: place === p.place, n: i + 1 }))
    : PROJECT_PLACES.map((p, i) => ({ key: p.place, label: p.label, href: projectPlaceHref(projectId, p.place), active: place === p.place, n: i + 1 }));
  return (
    <div data-chrome className="@container/places flex h-11 shrink-0 items-center gap-3 border-b border-line-soft px-3 select-none pointer-coarse:h-13 in-data-[cramped]:hidden">
      <nav aria-label={branch ? `Places of ${branch}` : "Places of the project"} className="flex shrink-0 items-center gap-0.5 rounded-xl bg-fg/[0.045] p-[3px]">
        {places.map((t) => (
          <Tooltip key={t.key} content={t.label} shortcut={`${mac ? "⌘" : "Ctrl+"}${t.n}`} side="bottom">
            <a
              href={t.href}
              aria-current={t.active ? "page" : undefined}
              aria-keyshortcuts={`${mac ? "Meta" : "Control"}+${t.n}`}
              className={cx(
                "inline-flex h-7 items-center gap-1.5 rounded-lg px-2.5 text-sm font-medium whitespace-nowrap select-none @min-[34rem]/places:pr-3 pointer-coarse:h-11 pointer-coarse:px-3",
                t.active ? "bg-overlay text-fg shadow-[0_1px_2px_oklch(0_0_0/0.08)] outline -outline-offset-1 outline-line-soft" : "text-muted hover:bg-fg/[0.045] hover:text-fg",
              )}
            >
              <PlaceIcon place={t.key} size={15} className={cx("shrink-0", t.active ? "text-fg" : "text-faint")} />
              <span className="sr-only @min-[34rem]/places:not-sr-only">{t.label}</span>
            </a>
          </Tooltip>
        ))}
      </nav>
      <div ref={paneRef} className="flex min-w-0 flex-1 items-center justify-end gap-1" />
    </div>
  );
}

/** Settings and Nodes: back to exactly where you were, said in words. */
function ReturnLink() {
  const last = useLastInside();
  const route = last ? parseRoute(last) : null;
  const projectId = route && "projectId" in route ? route.projectId : undefined;
  const blockId = route?.name === "block" ? route.blockId : undefined;
  const chat = useApp((s) => (blockId ? (s.details[blockId]?.block ?? graphBlock(s, blockId)) : undefined));
  const pid = projectId ?? chat?.project_id;
  const project = useApp((s) => (pid ? s.projects?.find((p) => p.id === pid) : undefined));
  if (!route || !last || !pid) return null;
  const branch = branchOfRoute(route, { chatBranch: chat?.branch, defaultBranch: project?.default_branch });
  const place = placeOfRoute(route);
  const parts = [project?.name ?? "Project", branch, place ? placeLabel(place) : null, route.name === "block" ? chat?.title || "Chat" : route.name === "new-chat" ? "New chat" : null].filter(Boolean);
  return (
    <a href={last} className="flex min-w-0 items-center gap-1.5 text-sm text-muted hover:text-fg pointer-coarse:min-h-11">
      <IconBack size={15} className="shrink-0" />
      <span className="sr-only">Back to </span>
      <span className="truncate">{parts.join(" › ")}</span>
    </a>
  );
}

/** "■ 2": how many chats need you in every project; a list of them, oldest wait first. */
function NeedsYou({ waiting, current }: { waiting: Block[]; current?: string }) {
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLButtonElement>(null);
  const projects = useApp((s) => s.projects);
  if (!waiting.length) return null;
  const n = waiting.length;
  return (
    <>
      <Tooltip content="Needs you" shortcut="N" side="bottom">
        <button
          ref={anchor}
          type="button"
          aria-haspopup="menu"
          aria-expanded={open}
          aria-label={`${n} chat${n === 1 ? " needs" : "s need"} you`}
          onClick={() => setOpen((o) => !o)}
          className={cx("relative flex h-7 shrink-0 items-center gap-1.5 rounded-full bg-warn/10 px-2.5 text-sm font-medium text-warn tabular-nums hover:bg-warn/15 pointer-coarse:h-10 pointer-coarse:after:absolute pointer-coarse:after:-inset-y-1", open && "bg-warn/15")}
        >
          <span className="size-2 rounded-[2.5px] bg-warn" />
          {n}
        </button>
      </Tooltip>
      {open ? (
        <Popover anchor={anchor} align="end" onClose={() => setOpen(false)} className="w-[340px]">
          <div role="menu" aria-label="Needs you">
            <p className="px-2 pt-1 pb-1.5 text-2xs font-medium text-faint">Needs you</p>
            {waiting.map((b) => (
              <a
                key={b.id}
                role="menuitem"
                href={href({ name: "block", blockId: b.id, tab: "session" })}
                aria-current={b.id === current || undefined}
                onClick={() => setOpen(false)}
                className={cx("flex items-start gap-2 rounded-md px-2 py-1.5 text-sm outline-none hover:bg-fg/[0.06] focus-visible:bg-fg/[0.06] pointer-coarse:py-2.5", b.id === current && "bg-fg/[0.06]")}
              >
                <span className="flex h-5 items-center">
                  <StatusMark status="needs_approval" label={false} />
                </span>
                <span className="min-w-0 flex-1">
                  <span className="line-clamp-2 text-fg">{b.title || "Untitled chat"}</span>
                  <span className="flex min-w-0 items-center gap-1 text-2xs text-faint">
                    <span className="truncate">{projects?.find((p) => p.id === b.project_id)?.name ?? "Project"}</span>
                    <IconChevron size={10} className="shrink-0" />
                    <BranchName name={b.branch} size={11} className="min-w-0" />
                  </span>
                </span>
              </a>
            ))}
          </div>
        </Popover>
      ) : null}
    </>
  );
}

// --- phone bottom bar -------------------------------------------------------------------

const tabCls = (active: boolean) =>
  cx(
    // A phone on its side has no height to spare: icon and word side by side, as iOS does.
    "relative flex h-14 min-w-0 flex-col items-center justify-center gap-0.5 text-2xs font-medium short:h-11 short:flex-row short:gap-1.5",
    active ? "text-fg" : "text-muted",
  );

/** The icon of a bottom-bar entry, on the same lifted segment as the desk's place switch when it is the current one. */
const tabIcon = (active: boolean, icon: ReactNode) => (
  <span className={cx("grid h-7 w-12 place-items-center rounded-lg short:w-9", active ? "bg-fg/[0.09] text-fg" : "text-muted")}>{icon}</span>
);

/** Tree (the sidebar as a sheet: projects, the project's places, its branches and chats, Nodes, Settings), then the
 * branch's four places: the page's branch, else the one you were last on, else the project's default. */
function BottomNav({ projectId, branch, place, waiting, onTree, tree }: { projectId?: string; branch?: string; place: ReturnType<typeof placeOfRoute>; waiting: number; onTree: () => void; tree: boolean }) {
  const mem = useMemory(projectId);
  const refs = useChatRefs(projectId);
  const fallback = useApp((s) => (projectId ? s.projects?.find((p) => p.id === projectId)?.default_branch : undefined));
  const b = branch ?? mem.branch ?? fallback;
  return (
    // Under the keyboard while typing, as in a phone's own apps (lib/viewport.ts), not riding on top of it.
    <nav aria-label="Places" className="pb-safe z-30 grid shrink-0 grid-cols-5 border-t border-line bg-surface desk:hidden in-data-[keyboard]:hidden">
      <button type="button" onClick={onTree} aria-expanded={tree} className={tabCls(tree)}>
        {tabIcon(tree, <IconProjects size={19} />)}
        {waiting ? (
          <span role="img" aria-label={`${waiting} need${waiting === 1 ? "s" : ""} you`} className="absolute top-1.5 left-1/2 ml-2.5 grid h-4 min-w-4 place-items-center rounded-full bg-warn px-1 text-2xs leading-none font-semibold text-bg short:static short:order-last short:ml-0">
            {waiting}
          </span>
        ) : null}
        Tree
      </button>
      {BRANCH_PLACES.map((p) =>
        projectId && b ? (
          <a key={p.place} href={placeHref(projectId, b, p.place, mem, refs)} aria-current={place === p.place ? "page" : undefined} className={tabCls(place === p.place)}>
            {tabIcon(place === p.place, <PlaceIcon place={p.place} size={19} />)}
            {p.label}
          </a>
        ) : (
          <span key={p.place} aria-disabled className={cx(tabCls(false), "text-ghost")}>
            <span className="grid h-7 w-12 place-items-center short:w-9">
              <PlaceIcon place={p.place} size={19} />
            </span>
            {p.label}
          </span>
        ),
      )}
    </nav>
  );
}

// --- page header --------------------------------------------------------------------------

/**
 * A view's title and actions. Inside the shell the breadcrumb already names the page, so only
 * the actions (and a short subtitle) show, in the top bar; there is no second header row.
 */
export function PageHeader({ title, subtitle, actions }: { title: ReactNode; subtitle?: ReactNode; actions?: ReactNode }) {
  const slot = useContext(HeaderSlot);
  const bar = (
    <>
      {subtitle ? <span className="mr-1 hidden text-xs text-faint tabular-nums lg:inline">{subtitle}</span> : null}
      {actions}
    </>
  );
  return (
    <>
      <h1 className="sr-only">{title}</h1>
      {slot ? createPortal(bar, slot) : <div className="flex items-center justify-end gap-2 px-4 pt-3">{bar}</div>}
    </>
  );
}
