// App shell. OWNER: W5 (design system) / Team 1 (navigation hierarchy).
//  One sidebar that stays the same everywhere: the Turnout mark and Projects on top, Nodes and Settings at
//  the bottom, and one project in between: its switcher, Timeline, Code, New chat, its chats (newest
//  first, settle on hover) and a collapsed "Settled (N)" group. Outside a project that is the last one
//  you were in (`useShownProject`). Chats of other projects only show up when they need you.
//  The Hub is only mentioned while it is not connected. Its version and signing out are in Settings > Hub.
//  `desk:` (wide): collapsible left sidebar + one top bar: breadcrumbs, the view's actions (`PageHeader`), and
//  in the desktop app the window buttons. Both bars move the window. Toggle the sidebar with `[`.
//  Otherwise (narrow, or a phone on its side): top bar (menu + breadcrumb) + bottom tab bar; the menu opens a
//  drawer with the same sidebar. Only `main` scrolls, never the page (see lib/viewport.ts).
//  The branch a page is about (`PageBranch`) sits right after the project in the bar ("api › feat/x ›
//  Code"), in the phone shell in a row under the bar. Pages without a single branch leave it empty.
//  Under the bar, the project's open tabs (`PlaceTabs.tsx`); on a phone the title opens them as a sheet.
import { OfflineNote } from "./Offline";
import { useHubLink } from "../api/hub";
import { createContext, Fragment, useCallback, useContext, useEffect, useMemo, useRef, useState, type KeyboardEvent as ReactKeyboardEvent, type ReactNode } from "react";
import { createPortal } from "react-dom";
import type { Block, Project, UncommittedInfo } from "../bindings";
import { href, navigate, type Route } from "../lib/router";
import { inInk, relativeTime, STATUS_LABEL, statusWord } from "../lib/format";
import { appStore, loadGraph, loadNodes, loadProjects, useApp } from "../store/app";
import type { AppState } from "../store/reducer";
import { useSettled } from "../store/settled";
import { SETTLE, settleTone, UNSETTLE } from "./Settle";
import { useProjectChats } from "../store/chats";
import { buildFamily, descendants, needsYouInFamily, shownBelow, spent, subagentWords, summarise, type Summary } from "../lib/family";
import { isArchived } from "../lib/graph";
import { Popover } from "./Popover";
import { AgentLogo } from "./AgentLogo";
import { StatusMark, Uncommitted } from "./status";
import { cx, IconButton, Kbd, ProjectLogo, Tooltip } from "./ui";
import { fraction } from "../lib/plans";
import { dragRegion, useWindowButtons, WindowControls } from "./WindowChrome";
import { BranchSlot, barSlotClass, rowSlotClass } from "./PageBranch";
import { useMedia } from "../lib/media";
import { IconArtifacts } from "../features/artifacts/glyphs";
import {
  IconChat,
  IconCheck,
  IconChevron,
  IconChevronUpDown,
  IconApp,
  IconBack,
  IconCode,
  IconSettle,
  IconGraph,
  IconMenu,
  IconNodes,
  IconPlus,
  IconProjects,
  IconSettings,
  IconSidebar,
  IconTerminal,
  IconX,
  TurnoutLogo,
} from "./icons";
import { BranchName } from "./BranchName";
import { keepOnWork, PlaceMenu, TabStrip, useTabKeys, useTabs } from "./PlaceTabs";
import { updateStrip } from "../store/tabs";
import { keep } from "../lib/tabs";
import { goBack, goForward, useHistorySteps } from "../lib/history";

export type Crumb = { label: ReactNode; href?: string; icon?: ReactNode; /** Double click renames (a chat's title). */ onRename?: () => void };

// --- active project + new chat --------------------------------------------------------------

/** Open the full-page composer, where branch, mode, agent and node are picked in the message bar. */
export function requestNewChat(projectId: string) {
  navigate({ name: "new-chat", projectId });
}

/** True while typing somewhere, so single-key shortcuts stay out of the way. */
export function isTyping(e: KeyboardEvent): boolean {
  const t = e.target as HTMLElement | null;
  return !!t && (t.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(t.tagName) || !!t.closest(".xterm,[role=dialog],[role=listbox],[role=menu]"));
}

function graphProjectOf(s: AppState, blockId: string): string | undefined {
  for (const [pid, g] of Object.entries(s.graphs)) {
    if (g.lanes.some((l) => l.blocks.some((b) => b.id === blockId))) return pid;
  }
  return undefined;
}

/** The project the route is "inside" (project timeline or one of its chats), if any. */
export function useActiveProjectId(route: Route): string | undefined {
  const blockId = route.name === "block" ? route.blockId : null;
  const fromBlock = useApp((s) => (blockId ? (s.details[blockId]?.block.project_id ?? graphProjectOf(s, blockId)) : undefined));
  return route.name === "project" || route.name === "new-chat" || route.name === "code" || route.name === "artifacts" || route.name === "app" || route.name === "terminal" || route.name === "trial"
    ? route.projectId
    : fromBlock;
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

/** Where `PageHeader` puts the page's actions: the right side of the top bar. */
/** Where `PageHeader` puts a page's actions: the right end of the top bar. */
export const HeaderSlot = createContext<HTMLElement | null>(null);

export function Layout({
  route,
  title,
  crumbs,
  actions,
  children,
}: {
  route: Route;
  /** Mobile title fallback (legacy). Prefer `crumbs`. */
  title?: ReactNode;
  crumbs?: Crumb[];
  /** Right side of the top bar (contextual, global-ish actions). */
  actions?: ReactNode;
  children: ReactNode;
}) {
  const [collapsed, toggleCollapsed] = useCollapsed();
  const [drawer, setDrawer] = useState(false);
  const [slot, setSlot] = useState<HTMLElement | null>(null);
  // Where `PageBranch` goes: after the project in the bar, on a phone a row under it.
  const [branchBar, setBranchBar] = useState<HTMLElement | null>(null);
  const [branchRow, setBranchRow] = useState<HTMLElement | null>(null);
  // The phone shell is everything that is not `desk:` (index.css), also a phone on its side.
  const phone = !useMedia("(width >= 48rem) and (pointer: fine), (width >= 48rem) and (pointer: none), (width >= 48rem) and (height >= 30rem)");
  const branchSlot = useMemo(() => ({ el: phone ? branchRow : branchBar, phone }), [phone, branchBar, branchRow]);
  const trail = crumbs?.length ? crumbs : title ? [{ label: title }] : [];
  const projectId = useActiveProjectId(route);

  const shown = useShownProject(projectId);
  // The project's open tabs (a strip under the bar; on a phone a sheet from the title) and the branch the page is about.
  const tabs = useTabs(route, projectId);
  useTabKeys(projectId);
  const steps = useHistorySteps();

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

  useEffect(() => {
    if (!drawer) return;
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && setDrawer(false);
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [drawer]);

  // `C`: new chat, from anywhere inside a project.
  useEffect(() => {
    if (!projectId) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key.toLowerCase() !== "c" || e.metaKey || e.ctrlKey || e.altKey || e.shiftKey || isTyping(e)) return;
      e.preventDefault();
      requestNewChat(projectId);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [projectId]);

  // Close the mobile drawer on navigation (route objects are rebuilt per render; key by href).
  const routeKey = href(route);
  useEffect(() => setDrawer(false), [routeKey]);
  const { left, right, leftWidth } = useWindowButtons();

  return (
    // Fixed to what can be seen (above an iPhone's keyboard), clear of a notch on the side. Only `main` and the
    // lists inside it scroll; the bars never move.
    <div className="inset-view px-safe flex overflow-hidden bg-bg">
      <aside
        // Double click on a chat or a page keeps the tab its first click opened.
        onDoubleClick={(e) => projectId && (e.target as HTMLElement).closest("a") && updateStrip(projectId, (s) => keep(s))}
        className={cx(
          "hidden shrink-0 flex-col border-r border-line bg-surface transition-[width] duration-200 ease-snappy desk:flex",
          collapsed ? "w-[var(--sidebar-w-collapsed)]" : "w-[var(--sidebar-w)]",
        )}
      >
        <SidebarContent route={route} project={shown} branch={tabs.branch} collapsed={collapsed} onToggle={toggleCollapsed} />
      </aside>

      <div className="flex min-w-0 flex-1 flex-col">
        {/* A phone on its side with the keyboard up has room for the page and its message bar only. */}
        <header {...dragRegion()} className="pt-safe z-30 shrink-0 border-b border-line bg-bg select-none in-data-[cramped]:hidden">
          <div className="flex h-[var(--header-h)] items-center gap-2 pl-3 md:pl-4">
            {/* Narrow windows have no sidebar, so what sits in its corner sits here. */}
            {left.length ? <WindowControls buttons={left} className="-ml-3 desk:hidden" /> : leftWidth ? <span className="shrink-0 desk:hidden" style={{ width: leftWidth - 12 }} /> : null}
            <IconButton label="Open menu" tooltip={false} onClick={() => setDrawer(true)} className="-ml-1.5 desk:hidden">
              <IconMenu size={17} />
            </IconButton>
            {/* A phone (and the installed app) has no browser bar: Back is here once there is a step to go back to. */}
            {steps.back ? (
              <IconButton label="Back" tooltip={false} onClick={goBack} className="-ml-1 desk:hidden">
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
            <Breadcrumbs
              trail={trail}
              chat={route.name === "block"}
              branchRef={setBranchBar}
              place={
                phone && projectId && (tabs.views.length || tabs.places)
                  ? (label) => (
                      <PlaceMenu projectId={projectId} strip={tabs.strip} views={tabs.views} branch={tabs.branch} places={tabs.places}>
                        {label}
                      </PlaceMenu>
                    )
                  : undefined
              }
            />
            <div className="ml-auto flex shrink-0 items-center gap-2">
              <div ref={setSlot} className="flex items-center gap-2" />
              {actions}
              <OfflineNote />
            </div>
            {right.length ? <WindowControls buttons={right} className="-ml-1" /> : <span className="w-1 md:w-2" />}
          </div>
          <div ref={setBranchRow} className={rowSlotClass} />
        </header>
        {projectId && !phone ? <TabStrip projectId={projectId} strip={tabs.strip} views={tabs.views} /> : null}

        <main {...keepOnWork(projectId)} className="relative min-h-0 flex-1 overflow-x-hidden overflow-y-auto overscroll-contain">
          <HeaderSlot.Provider value={slot}>
            <BranchSlot.Provider value={branchSlot}>{children}</BranchSlot.Provider>
          </HeaderSlot.Provider>
        </main>

        <BottomNav route={route} onOpenChats={() => setDrawer(true)} />
      </div>

      {drawer ? (
        <div className="inset-view z-40 animate-fade-in bg-scrim desk:hidden" onClick={() => setDrawer(false)}>
          <div
            className="pt-safe pb-safe flex h-full w-[min(calc(18rem+env(safe-area-inset-left)),85vw)] animate-slide-in-left flex-col overscroll-contain border-r border-line bg-surface pl-[env(safe-area-inset-left)] shadow-modal"
            onClick={(e) => e.stopPropagation()}
          >
            <SidebarContent route={route} project={shown} branch={tabs.branch} collapsed={false} onClose={() => setDrawer(false)} />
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
  /** The branch the page is about: Code, Terminal and Application open on it. */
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
        <a
          href="#/projects"
          onClick={onClose}
          className="flex min-w-0 items-center gap-2.5 rounded-md px-1 py-1 transition-opacity hover:opacity-90"
          aria-label="Turnout home"
        >
          <TurnoutLogo size={22} />
          {!collapsed ? <span className="truncate text-sm font-semibold tracking-tight text-fg">Turnout</span> : null}
        </a>
        <SidebarChrome collapsed={collapsed} onToggle={onToggle} onClose={onClose} />
      </div>

      <nav aria-label="Main" className="flex min-h-0 flex-1 flex-col">
        <div className={cx("shrink-0 pt-1", collapsed ? "px-2" : "px-2.5")}>
          <NavItem to="#/projects" active={route.name === "projects"} collapsed={collapsed} icon={<IconProjects size={16} />} onClick={onClose}>
            Projects
          </NavItem>
        </div>
        {projects === null ? (
          <div className="flex-1 px-4 pt-6" aria-busy="true">
            <div className="skeleton h-5 rounded-md" />
          </div>
        ) : project ? (
          <div role="group" aria-label={project.name} className={cx("mt-2 flex min-h-0 flex-1 flex-col border-t border-line pt-2", collapsed ? "px-2" : "px-2.5")}>
            <ProjectSwitcher project={project} projects={projects} collapsed={collapsed} onPick={onClose} />
            <div className="scrollbar-none -mx-1 -mt-1 min-h-0 flex-1 overflow-y-auto overscroll-contain px-1 pt-1 pb-3">
              {/* Keyed: an open Settled group belongs to one project. */}
              <ProjectContents key={project.id} route={route} project={project} branch={branch} collapsed={collapsed} onClose={onClose} />
            </div>
          </div>
        ) : (
          <div className="flex-1" />
        )}

        <WaitingElsewhere shownId={project?.id} collapsed={collapsed} onOpen={onClose} />
        <div className={cx("flex shrink-0 flex-col gap-px border-t border-line", collapsed ? "p-2" : "px-2.5 py-2")}>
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
        </div>
      </nav>
    </>
  );
}

/** The project's logo and name; opens a menu of all projects. */
function ProjectSwitcher({ project, projects, collapsed, onPick }: { project: Project; projects: Project[]; collapsed: boolean; onPick?: () => void }) {
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);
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

  return (
    <>
      <button
        ref={anchor}
        type="button"
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={`Switch project (current: ${project.name})`}
        title={collapsed ? project.name : undefined}
        onClick={() => setOpen((o) => !o)}
        className={cx(
          "mb-1 flex h-9 w-full shrink-0 items-center gap-2 rounded-md transition-colors hover:bg-fg/[0.05] pointer-coarse:h-11",
          collapsed ? "justify-center" : "pr-2 pl-1.5",
          open && "bg-fg/[0.05]",
        )}
      >
        <ProjectLogo name={project.name} size={22} />
        {collapsed ? null : (
          <>
            <span className="min-w-0 flex-1 truncate text-left text-sm font-semibold text-fg">{project.name}</span>
            <IconChevronUpDown size={14} className="shrink-0 text-faint" />
          </>
        )}
      </button>
      {open ? (
        <Popover anchor={anchor} onClose={() => setOpen(false)} className="w-[220px]">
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
                className="flex h-9 items-center gap-2 rounded-md px-1.5 text-sm text-fg outline-none hover:bg-fg/[0.06] focus-visible:bg-fg/[0.06] focus-visible:shadow-none pointer-coarse:h-11"
              >
                <ProjectLogo name={p.name} size={20} />
                <span className="min-w-0 flex-1 truncate">{p.name}</span>
                {p.id === project.id ? <IconCheck size={14} className="shrink-0 text-muted" /> : null}
              </a>
            ))}
          </div>
        </Popover>
      ) : null}
    </>
  );
}

/** One line for all other projects with chats that need you; gone when there are none. */
function WaitingElsewhere({ shownId, collapsed, onOpen }: { shownId?: string; collapsed: boolean; onOpen?: () => void }) {
  const projects = useApp((s) => s.projects);
  const graphs = useApp((s) => s.graphs);
  const waiting = (projects ?? [])
    .filter((p) => p.id !== shownId)
    .map((p) => ({ project: p, chats: (graphs[p.id]?.lanes ?? []).flatMap((l) => l.blocks).filter((b) => b.status === "needs_approval") }))
    .filter((w) => w.chats.length);
  if (!waiting.length) return null;

  const [{ project, chats }] = waiting;
  const many = waiting.length > 1;
  const name = many ? `${waiting.length} projects` : project.name;
  const need = many ? "need you" : chats.length > 1 ? `${chats.length} need you` : "Needs you";
  // As close to the question as one link can get.
  const to = many ? href({ name: "projects" }) : chats.length > 1 ? href({ name: "project", projectId: project.id }) : href({ name: "block", blockId: chats[0].id, tab: "session" });
  return (
    <div className={cx("shrink-0 py-2", collapsed ? "px-2" : "px-2.5")}>
      <a
        href={to}
        onClick={onOpen}
        aria-label={`${name}: ${need}`}
        title={collapsed ? `${name}: ${need}` : many ? undefined : chats[0].title}
        className={cx("flex h-8 items-center gap-2.5 rounded-md bg-warn/10 text-sm transition-colors hover:bg-warn/15 pointer-coarse:h-11", collapsed ? "justify-center" : "px-2")}
      >
        <StatusMark status="needs_approval" label={false} className="w-4!" />
        {collapsed ? null : (
          <>
            <span className="min-w-0 flex-1 truncate font-medium text-fg">{name}</span>
            <span className="shrink-0 text-2xs text-warn">{need}</span>
          </>
        )}
      </a>
    </div>
  );
}

const ts = (b: Block) => b.updated_at || b.created_at;

/** A project's pages, then its chats. */
function ProjectContents({ route, project, branch, collapsed, onClose }: { route: Route; project: Project; branch?: string; collapsed: boolean; onClose?: () => void }) {
  const projectId = project.id;
  const graphLoaded = useApp((s) => !!s.graphs[projectId]);
  const chats = useProjectChats(projectId);
  const { settled, settle, unsettle } = useSettled();
  const lanes = useApp((s) => s.graphs[projectId]?.lanes);
  const [showSettled, setShowSettled] = useState(false);
  const [showArchived, setShowArchived] = useState(false);
  const [unfolded, setUnfolded] = useState<ReadonlySet<string>>(new Set());
  const here = "projectId" in route && route.projectId === projectId ? route.name : null;

  // Subagents go with the chat that started them: into its settled state too, and under it.
  const family = useMemo(() => buildFamily(chats), [chats]);
  // The chats of archived branches are put away with them: a group of their own, closed until asked for.
  const archivedOn = new Set((lanes ?? []).filter(isArchived).map((l) => l.branch));
  const allTops = chats.filter((b) => !family.parent.has(b.id));
  const archivedChats = allTops.filter((b) => archivedOn.has(b.branch));
  const tops = allTops.filter((b) => !archivedOn.has(b.branch));
  const activeChats = tops.filter((b) => !settled.has(b.id));
  // Uncommitted work belongs to the branch, so only its newest chat says so.
  const dirtyOn = new Map<string, UncommittedInfo>();
  for (const l of lanes ?? []) {
    const newest = l.dirty?.files ? activeChats.find((b) => b.branch === l.branch) : undefined;
    if (newest) dirtyOn.set(newest.id, l.dirty!);
  }
  const settledChats = tops.filter((b) => settled.has(b.id));
  const currentBlock = route.name === "block" ? route.blockId : null;
  // Folded unless asked, or the chat that is open is one of them.
  const shown = (b: Block) => unfolded.has(b.id) || (!!currentBlock && descendants(family, b.id).some((d) => d.block.id === currentBlock));
  const toggle = (id: string) =>
    setUnfolded((o) => {
      const next = new Set(o);
      if (!next.delete(id)) next.add(id);
      return next;
    });
  const rowsOf = (b: Block, inSettled: boolean, grouped = false) => {
    // Finished one-shot subagents are not listed (their reports are in the parent's chat), unless one is open.
    const below = shownBelow(family, b.id, currentBlock);
    const sum = summarise(below.filter((d) => !spent(d.block)).map((d) => d.block));
    const lifted = family.children.has(b.id) ? needsYouInFamily(family, b) : false;
    const open = shown(b);
    return (
      <Fragment key={b.id}>
        <ChatRow
          block={b}
          dirty={inSettled ? undefined : dirtyOn.get(b.id)}
          active={b.id === currentBlock}
          collapsed={collapsed && !inSettled}
          settled={inSettled}
          onOpen={onClose}
          onSettle={() => settle(b.id)}
          onRestore={() => unsettle(b.id)}
          family={below.length ? { summary: sum, open, onToggle: () => toggle(b.id) } : undefined}
          lifted={lifted}
          grouped={grouped}
        />
        {open && !collapsed
          ? below.map((d) => (
              <ChatRow
                key={d.block.id}
                block={d.block}
                depth={d.depth}
                sameBranch={family.parent.get(d.block.id)?.branch === d.block.branch}
                active={d.block.id === currentBlock}
                collapsed={false}
                settled={inSettled}
                onOpen={onClose}
              />
            ))
          : null}
      </Fragment>
    );
  };

  const page = (name: string) => (collapsed ? `${name}, ${project.name}` : undefined);
  return (
    <>
      <div className="flex flex-col gap-px">
        <NavItem to={href({ name: "project", projectId })} active={here === "project"} collapsed={collapsed} icon={<IconGraph size={16} />} title={page("Timeline")} onClick={onClose}>
          Timeline
        </NavItem>
        <NavItem to={href({ name: "code", projectId, branch })} active={here === "code"} collapsed={collapsed} icon={<IconCode size={16} />} title={page("Code")} onClick={onClose}>
          Code
        </NavItem>
        <NavItem to={href({ name: "artifacts", projectId })} active={here === "artifacts"} collapsed={collapsed} icon={<IconArtifacts size={16} />} title={page("Artifacts")} onClick={onClose}>
          Artifacts
        </NavItem>
        <NavItem to={href({ name: "terminal", projectId, branch })} active={here === "terminal"} collapsed={collapsed} icon={<IconTerminal size={16} />} title={page("Terminal")} onClick={onClose}>
          Terminal
        </NavItem>
        <NavItem to={href({ name: "app", projectId, branch })} active={here === "app"} collapsed={collapsed} icon={<IconApp size={16} />} title={page("Application")} onClick={onClose}>
          Application
        </NavItem>
        <NavItem
          to={href({ name: "new-chat", projectId })}
          active={here === "new-chat"}
          collapsed={collapsed}
          icon={<IconPlus size={16} />}
          title={page("New chat")}
          onClick={onClose}
          // The key works on the project you are in.
          shortcut={here || chats.some((b) => b.id === currentBlock) ? "C" : undefined}
        >
          New chat
        </NavItem>
      </div>

      {chats.length || !graphLoaded ? (
        <section className="mt-2" aria-label="Chats">
          {!graphLoaded && !chats.length ? (
            !collapsed ? (
              <div className="flex flex-col gap-1.5 px-2 pt-1" aria-busy="true">
                <div className="skeleton h-8 rounded-md" />
                <div className="skeleton h-8 w-4/5 rounded-md" />
              </div>
            ) : null
          ) : activeChats.length ? (
            // Project › branch › chats: the branches with the newest work first, each with its chats under it.
            <div className="flex flex-col gap-2">
              {byBranch(activeChats).map(([branch, list]) => (
                <BranchGroup
                  key={branch}
                  branch={branch}
                  dirty={(lanes ?? []).find((l) => l.branch === branch)?.dirty ?? undefined}
                  projectId={projectId}
                  collapsed={collapsed}
                >
                  {list.map((b) => rowsOf(b, false, true))}
                </BranchGroup>
              ))}
            </div>
          ) : null}

          {settledChats.length && !collapsed ? (
            <div className="mt-1">
              <button
                type="button"
                aria-expanded={showSettled}
                onClick={() => setShowSettled((v) => !v)}
                className="flex h-7 w-full items-center gap-1.5 rounded-md px-2 text-2xs font-medium text-faint transition-colors hover:text-muted"
              >
                <IconChevron size={12} className={cx("shrink-0 transition-transform duration-150", showSettled && "rotate-90")} />
                <IconSettle size={12} className="shrink-0" />
                Settled ({settledChats.length})
              </button>
              {showSettled ? (
                <ul className="flex flex-col gap-px">
                  {settledChats.map((b) => rowsOf(b, true))}
                </ul>
              ) : null}
            </div>
          ) : null}

          {archivedChats.length && !collapsed ? (
            <div className="mt-1">
              <button
                type="button"
                aria-expanded={showArchived || archivedChats.some((b) => b.id === currentBlock)}
                onClick={() => setShowArchived((v) => !v)}
                className="flex h-7 w-full items-center gap-1.5 rounded-md px-2 text-2xs font-medium text-faint transition-colors hover:text-muted"
              >
                <IconChevron size={12} className={cx("shrink-0 transition-transform duration-150", (showArchived || archivedChats.some((b) => b.id === currentBlock)) && "rotate-90")} />
                Archived ({archivedChats.length})
              </button>
              {showArchived || archivedChats.some((b) => b.id === currentBlock) ? (
                <ul className="flex flex-col gap-px">
                  {archivedChats.map((b) => rowsOf(b, true))}
                </ul>
              ) : null}
            </div>
          ) : null}
        </section>
      ) : null}
    </>
  );
}

/** The chats of one branch in the sidebar: the branch's name, then its chats without it. */
function BranchGroup({ branch, dirty, projectId, collapsed, children }: { branch: string; dirty?: UncommittedInfo; projectId: string; collapsed: boolean; children: ReactNode }) {
  if (collapsed) return <ul className="flex flex-col gap-px border-t border-line pt-2 first:border-t-0 first:pt-0">{children}</ul>;
  return (
    <section aria-label={branch} className="flex flex-col gap-px">
      <a
        href={href({ name: "code", projectId, branch })}
        title={`Code on ${branch}`}
        className="flex h-6 min-w-0 items-center gap-2 rounded-md px-2 text-2xs text-faint transition-colors hover:text-fg"
      >
        <BranchName name={branch} iconClassName="text-ghost" className="min-w-0" />
        <Uncommitted dirty={dirty} projectId={projectId} branch={branch} size="count" link={false} />
      </a>
      <ul className="flex flex-col gap-px">{children}</ul>
    </section>
  );
}

/** Chats by branch: each branch where its newest chat is, the chats in their own order. */
export function byBranch(chats: Block[]): [string, Block[]][] {
  const groups = new Map<string, Block[]>();
  for (const b of chats) groups.set(b.branch, [...(groups.get(b.branch) ?? []), b]);
  return [...groups];
}

function ChatRow({
  block: b,
  dirty,
  active,
  collapsed,
  settled,
  depth = 0,
  sameBranch,
  family,
  lifted,
  grouped,
  onOpen,
  onSettle,
  onRestore,
}: {
  block: Block;
  dirty?: UncommittedInfo;
  active: boolean;
  collapsed: boolean;
  settled?: boolean;
  /** How far below the chat that started it (0: a chat of its own). */
  depth?: number;
  /** A subagent on the branch of the chat that started it: one line, the branch is the one above. */
  sameBranch?: boolean;
  /** Its subagents, folded under it. */
  family?: { summary: Summary; open: boolean; onToggle: () => void };
  /** A subagent (or the pause of its family) needs the user: so does this one, which is what is opened. */
  lifted?: boolean;
  /** Under its branch's name: the branch is not repeated, nor its uncommitted work. */
  grouped?: boolean;
  onOpen?: () => void;
  onSettle?: () => void;
  onRestore?: () => void;
}) {
  const title = b.title || "Untitled chat";
  const needs = b.status === "needs_approval" || !!lifted || (b.family_paused && !depth);
  // Collapsed, the link says everything: a tooltip on the mark would hide which chat it is.
  const shown = needs ? "needs_approval" : b.status;
  const mark = <StatusMark status={shown} label={!collapsed} className={cx("w-4!", settled && "opacity-60")} />;

  if (collapsed) {
    return (
      <li>
        <a
          href={href({ name: "block", blockId: b.id, tab: "session" })}
          aria-current={active ? "page" : undefined}
          aria-label={`${title}, ${needs ? "Needs you" : STATUS_LABEL[b.status]}`}
          title={`${title}, on ${b.branch}.${needs ? " Needs you" : statusWord(b.status) ? ` ${statusWord(b.status)}` : ""}`}
          className={cx(
            "flex h-8 items-center justify-center rounded-md transition-colors",
            active ? "bg-fg/[0.09]" : "hover:bg-fg/[0.05]",
          )}
        >
          {mark}
        </a>
      </li>
    );
  }

  // The settle mark; held down on a settled (or archived) chat, where pressing it brings the chat back.
  const action = (
    <button
      type="button"
      aria-label={settled ? UNSETTLE : SETTLE}
      title={settled ? "Bring this chat back among the others" : "Done with it: take this chat out of the sidebar"}
      onClick={settled ? onRestore : onSettle}
      className={cx(
        "flex size-6 shrink-0 items-center justify-center rounded-[5px] opacity-0 transition-[opacity,color,background-color] group-hover:opacity-100 group-focus-within:opacity-100 focus-visible:opacity-100 [@media(pointer:coarse)]:opacity-100",
        settleTone(!!settled),
      )}
    >
      <IconSettle size={13} />
    </button>
  );

  return (
    <li
      className={cx(
        "group relative flex items-center rounded-md pr-1 transition-colors",
        active ? "bg-fg/[0.09]" : "hover:bg-fg/[0.05]",
      )}
      // Under the chat that started it, in steps of the width of the mark.
      style={depth ? { marginLeft: Math.min(depth, 3) * 14 } : undefined}
      data-depth={depth || undefined}
    >
      <a
        href={href({ name: "block", blockId: b.id, tab: "session" })}
        onClick={onOpen}
        aria-current={active ? "page" : undefined}
        title={title}
        className="flex min-w-0 flex-1 items-start gap-2.5 rounded-md py-1.5 pr-1 pl-2 outline-none"
      >
        <span className="flex h-[18px] shrink-0 items-center">{mark}</span>
        <span className="min-w-0 flex-1">
          <span className="flex items-baseline gap-2">
            <span className={cx("min-w-0 flex-1 truncate text-sm leading-[18px]", active || (!settled && (needs || inInk(b.status))) ? "text-fg" : settled ? "text-faint" : "text-muted group-hover:text-fg")}>
              {title}
            </span>
            {grouped && !family ? <AgentLogo agent={b.harness} size={12} mono title className="shrink-0 self-center text-ghost group-hover:text-faint" /> : null}
            {/* Makes room for the button that appears here. */}
            <span className="shrink-0 text-2xs group-focus-within:invisible group-hover:invisible [@media(pointer:coarse)]:pr-6">
              {needs ? (
                <span className="text-warn">Needs you</span>
              ) : b.status === "failed" && !settled ? (
                <span className="text-err">Failed</span>
              ) : b.status === "running" ? (
                b.plan ? <span className="text-faint tabular-nums" title={b.plan.current ?? "Plan"}>{fraction(b.plan)}</span> : <span className="inline-block w-4" />
              ) : b.status === "planned" || b.status === "blocked" || b.status === "queued_for_lease" ? (
                // Without a mark, the word says it hasn't begun.
                <span className="text-faint">{STATUS_LABEL[b.status]}</span>
              ) : (
                <span className="text-faint tabular-nums">{relativeTime(ts(b)).replace(" ago", "").replace("just now", "now")}</span>
              )}
            </span>
          </span>
          {sameBranch || (grouped && !family) ? null : (
            <span className={cx("flex min-w-0 items-center gap-2", family && "pr-11")}>
              {grouped ? null : <BranchName name={b.branch} iconClassName="text-ghost" className="text-2xs leading-4 text-faint" />}
              {grouped ? null : <Uncommitted dirty={dirty} projectId={b.project_id} branch={b.branch} size="count" link={false} />}
              {/* Which agent: the logos are told apart at a glance, where names would be read. */}
              <AgentLogo agent={b.harness} size={12} mono title className="ml-auto shrink-0 text-ghost group-hover:text-faint" />
            </span>
          )}
        </span>
      </a>
      <span className="absolute top-1 right-1">{depth ? null : action}</span>
      {family ? (
        <button
          type="button"
          aria-expanded={family.open}
          aria-label={`${subagentWords(family.summary)}`}
          onClick={family.onToggle}
          className="absolute right-1 bottom-1 flex h-5 items-center gap-1 rounded-[5px] px-1 text-2xs text-faint transition-colors hover:text-fg"
        >
          {family.summary.running ? <StatusMark status="running" label={false} /> : null}
          <span className="tabular-nums">{family.summary.total}</span>
          <IconChevron size={11} className={cx("shrink-0 transition-transform duration-150", family.open && "rotate-90")} />
        </button>
      ) : null}
    </li>
  );
}

function NavItem({
  to,
  active,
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
        "flex h-8 items-center gap-2.5 rounded-md text-sm font-medium transition-colors pointer-coarse:h-11",
        collapsed ? "justify-center" : "px-2",
        active ? "bg-fg/[0.09] text-fg" : "text-muted hover:bg-fg/[0.05] hover:text-fg",
      )}
    >
      <span aria-hidden className={cx("inline-flex shrink-0", !active && "text-faint")}>
        {icon}
      </span>
      {collapsed ? null : children}
      {!collapsed && (shortcut || note) ? <span className="ml-auto inline-flex text-2xs font-normal">{shortcut ? <span aria-hidden className="pointer-coarse:hidden"><Kbd>{shortcut}</Kbd></span> : note}</span> : null}
    </a>
  );
}

/** Says so while the Hub can't be reached; a working connection is not news. */
// --- header -----------------------------------------------------------------------------

/** Back and forward, at the start of the bar (desk; the phone has Back in place of the logo). */
function HistoryButtons({ back, forward }: { back: boolean; forward: boolean }) {
  const mac = typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.platform);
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

function Breadcrumbs({
  trail,
  chat,
  branchRef,
  place,
}: {
  trail: Crumb[];
  chat: boolean;
  branchRef: (el: HTMLElement | null) => void;
  /** Phone: the last crumb opens the branch's places. */
  place?: (label: ReactNode) => ReactNode;
}) {
  if (!trail.length) return null;
  const last = trail.length - 1;
  return (
    <nav aria-label="Breadcrumb" className="min-w-0 flex-1">
      <ol className="flex min-w-0 items-center gap-1 text-sm">
        {trail.map((c, i) => (
          <Fragment key={i}>
            <li
              className={cx(
                "flex min-w-0 items-center gap-1",
                // A chat's title needs the whole phone.
                i < last && chat && "max-md:hidden",
                i === last ? "shrink" : "shrink-0",
              )}
            >
              {c.href && i < last ? (
                <a href={c.href} className="flex items-center gap-1.5 rounded px-1 py-0.5 text-muted transition-colors hover:text-fg">
                  {c.icon}
                  <span className="max-w-[16rem] truncate max-md:max-w-[8rem]">{c.label}</span>
                </a>
              ) : i === last && place ? (
                <span aria-current="page" className="flex min-w-0 items-center">
                  {place(c.label)}
                </span>
              ) : (
                <span aria-current={i === last ? "page" : undefined} className="flex min-w-0 items-center gap-1.5 px-1 font-medium text-fg">
                  <span className="truncate" onDoubleClick={c.onRename} title={c.onRename ? "Double click to rename" : undefined}>
                    {c.label}
                  </span>
                </span>
              )}
              {i < last ? <IconChevron size={13} className="shrink-0 text-ghost" /> : null}
            </li>
            {/* Inside a project, the branch the page is about comes right after the project: `PageBranch`. */}
            {i === 0 && last > 0 ? <li ref={branchRef} className={barSlotClass} /> : null}
          </Fragment>
        ))}
      </ol>
    </nav>
  );
}

// --- mobile bottom nav --------------------------------------------------------------------

/** Chats waiting for the user, in one project or in all that are loaded. */
function useWaiting(projectId?: string): number {
  return useApp((s) =>
    Object.entries(s.graphs).reduce(
      (n, [id, g]) => (projectId && id !== projectId ? n : n + g.lanes.reduce((m, l) => m + l.blocks.filter((b) => b.status === "needs_approval").length, 0)),
      0,
    ),
  );
}

/** The same four everywhere, like the sidebar. `Chats` opens it, on the project you are in. */
function BottomNav({ route, onOpenChats }: { route: Route; onOpenChats: () => void }) {
  const waiting = useWaiting();
  return (
    // Under the keyboard while typing, as in a phone's own apps (lib/viewport.ts), not riding on top of it.
    <nav aria-label="Tabs" className="pb-safe bg-surface z-30 grid shrink-0 grid-cols-4 border-t border-line desk:hidden in-data-[keyboard]:hidden">
      <TabLink to="#/projects" active={!["block", "nodes", "settings"].includes(route.name)} icon={<IconProjects size={19} />} label="Projects" />
      <TabButton onClick={onOpenChats} active={route.name === "block"} icon={<IconChat size={19} />} label="Chats" waiting={waiting} />
      <TabLink to="#/nodes" active={route.name === "nodes"} icon={<IconNodes size={19} />} label="Nodes" />
      <TabLink to="#/settings" active={route.name === "settings"} icon={<IconSettings size={19} />} label="Settings" />
    </nav>
  );
}

const tabCls = (active: boolean) =>
  cx(
    // A phone on its side has no height to spare: icon and word side by side, as iOS does.
    "relative flex h-14 flex-col items-center justify-center gap-1 text-2xs font-medium transition-colors short:h-11 short:flex-row short:gap-2",
    active ? "text-fg" : "text-muted",
  );

/** The amber square of a chat that needs you, with how many there are. */
function WaitingCount({ n }: { n: number }) {
  if (!n) return null;
  return (
    <span role="img" aria-label={`${n} need${n === 1 ? "s" : ""} you`} className="absolute top-1.5 left-1/2 ml-2.5 grid h-4 min-w-4 place-items-center rounded-sm bg-warn px-1 text-2xs leading-none font-semibold text-bg short:static short:order-last short:ml-0">
      {n}
    </span>
  );
}

function TabLink({ to, active, icon, label }: { to: string; active: boolean; icon: ReactNode; label: string }) {
  return (
    <a href={to} aria-current={active ? "page" : undefined} className={tabCls(active)}>
      {active ? <span className="absolute top-0 h-0.5 w-8 bg-fg" /> : null}
      {icon}
      {label}
    </a>
  );
}

function TabButton({ onClick, active = false, icon, label, waiting = 0 }: { onClick: () => void; active?: boolean; icon: ReactNode; label: string; waiting?: number }) {
  return (
    <button type="button" onClick={onClick} className={tabCls(active)}>
      {active ? <span className="absolute top-0 h-0.5 w-8 bg-fg" /> : null}
      {icon}
      <WaitingCount n={waiting} />
      {label}
    </button>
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
