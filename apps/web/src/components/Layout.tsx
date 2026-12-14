// App shell. OWNER: W5 (design system) / Team 1 (navigation hierarchy).
//  Navigation hierarchy:
//   • Top level (`#/projects`, `#/nodes`, `#/settings`): sidebar shows Projects / Nodes / Settings + a quick project list.
//   • Inside a project (`#/projects/:id`, `#/blocks/:id`): the sidebar locks into that project —
//     project switcher, Timeline, Code, `+ New chat`, the project's active chats (newest first, settle on
//     hover), a collapsed "Settled (N)" group, and a quiet utility footer (Hub, Nodes, Settings, sign out).
//  Health indicators stay calm (muted) when healthy; only anomalies (reconnecting/offline) get colour.
//  ≥md: collapsible left sidebar + one top bar: breadcrumbs, the view's actions (`PageHeader`), and in
//  the desktop app the window buttons. Both bars move the window. Toggle the sidebar with `[`.
//  <md: top bar (menu + breadcrumb) + bottom tab bar; the menu opens a drawer with the same sidebar.
import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import type { Block, Project, UncommittedInfo } from "../bindings";
import { href, navigate, type Route } from "../lib/router";
import { isTauri } from "../lib/tauri";
import { relativeTime } from "../lib/format";
import { loadGraph, loadNodes, logout, useApp } from "../store/app";
import type { AppState } from "../store/reducer";
import { useSettled } from "../store/settled";
import { StatusMark, Uncommitted } from "./status";
import { cx, Dot, IconButton, Kbd, Monogram, Tooltip } from "./ui";
import { dragRegion, trafficLightInset, WindowControls } from "./WindowChrome";
import {
  IconChat,
  IconCheck,
  IconChevron,
  IconChevronUpDown,
  IconCode,
  IconGraph,
  IconLogout,
  IconMenu,
  IconNodes,
  IconPlus,
  IconProjects,
  IconRefresh,
  IconSettings,
  IconSidebar,
  IconUser,
  IconX,
  TurnoutLogo,
} from "./icons";

export type Crumb = { label: ReactNode; href?: string; icon?: ReactNode };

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
  return route.name === "project" || route.name === "new-chat" || route.name === "code" ? route.projectId : fromBlock;
}

type Section = "projects" | "nodes" | "settings";
const section = (r: Route): Section => (r.name === "nodes" ? "nodes" : r.name === "settings" ? "settings" : "projects");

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

/** Where `PageHeader` puts the page's actions: the right side of the top bar. */
const HeaderSlot = createContext<HTMLElement | null>(null);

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
  const trail = crumbs?.length ? crumbs : title ? [{ label: title }] : [];
  const projectId = useActiveProjectId(route);

  // Inside a project the sidebar lists its chats: make sure the graph (and nodes for the footer)
  // are loaded even when a chat URL is opened directly.
  const hasGraph = useApp((s) => (projectId ? !!s.graphs[projectId] : true));
  const hasNodes = useApp((s) => s.nodes !== null);
  useEffect(() => {
    if (projectId && !hasGraph) void loadGraph(projectId).catch(() => {});
  }, [projectId, hasGraph]);
  useEffect(() => {
    if (projectId && !hasNodes) void loadNodes().catch(() => {});
  }, [projectId, hasNodes]);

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

  return (
    <div className="flex h-dvh overflow-hidden bg-bg">
      <aside
        className={cx(
          "hidden shrink-0 flex-col border-r border-line bg-surface transition-[width] duration-200 ease-snappy md:flex",
          collapsed ? "w-[var(--sidebar-w-collapsed)]" : "w-[var(--sidebar-w)]",
        )}
      >
        <SidebarContent route={route} projectId={projectId} collapsed={collapsed} onToggle={toggleCollapsed} />
      </aside>

      <div className="flex min-w-0 flex-1 flex-col">
        <header {...dragRegion()} className="pt-safe z-30 shrink-0 border-b border-line bg-bg select-none">
          <div className="flex h-[var(--header-h)] items-center gap-2 pl-3 md:pl-4">
            <IconButton label="Open menu" tooltip={false} onClick={() => setDrawer(true)} className="md:hidden">
              <IconMenu size={17} />
            </IconButton>
            {collapsed ? (
              <span className={cx("hidden md:inline-flex", trafficLightInset() && "pl-6")}>
                <IconButton label="Expand sidebar" onClick={toggleCollapsed}>
                  <IconSidebar size={16} />
                </IconButton>
              </span>
            ) : null}
            <Breadcrumbs trail={trail} />
            <div className="ml-auto flex shrink-0 items-center gap-2">
              <div ref={setSlot} className="flex items-center gap-2" />
              {actions}
              <span className="md:hidden">
                <HubStatus compact />
              </span>
            </div>
            <WindowControls className="ml-1" />
            {isTauri() && !trafficLightInset() ? null : <span className="w-1 md:w-2" />}
          </div>
        </header>

        <main className="relative min-h-0 flex-1 overflow-y-auto">
          <HeaderSlot.Provider value={slot}>{children}</HeaderSlot.Provider>
        </main>

        <BottomNav route={route} projectId={projectId} onOpenChats={() => setDrawer(true)} />
      </div>

      {drawer ? (
        <div className="fixed inset-0 z-40 animate-fade-in bg-black/60 backdrop-blur-[2px] md:hidden" onClick={() => setDrawer(false)}>
          <div
            className="pt-safe pb-safe flex h-full w-[min(18rem,85vw)] animate-slide-in-left flex-col border-r border-line bg-surface shadow-modal"
            onClick={(e) => e.stopPropagation()}
          >
            <SidebarContent route={route} projectId={projectId} collapsed={false} onClose={() => setDrawer(false)} />
          </div>
        </div>
      ) : null}
    </div>
  );
}

// --- sidebar ----------------------------------------------------------------------------

type SidebarProps = {
  route: Route;
  projectId?: string;
  collapsed: boolean;
  onToggle?: () => void;
  onClose?: () => void;
};

function SidebarContent(props: SidebarProps) {
  return props.projectId ? <ProjectSidebar {...props} projectId={props.projectId} /> : <GlobalSidebar {...props} />;
}

/** Strip above the sidebar for macOS's floating window buttons. */
function TrafficLights({ collapsed }: { collapsed: boolean }) {
  if (!trafficLightInset()) return null;
  return <div {...dragRegion()} className={cx("shrink-0", collapsed ? "h-[var(--header-h)]" : "h-8")} />;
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

// Top level: Projects / Nodes / Settings + quick project entry.
function GlobalSidebar({ route, collapsed, onToggle, onClose }: SidebarProps) {
  const projects = useApp((s) => s.projects);
  const active = section(route);

  return (
    <>
      <TrafficLights collapsed={collapsed} />
      <div {...dragRegion()} className={cx("flex h-[var(--header-h)] shrink-0 items-center gap-2", collapsed ? "justify-center px-2" : "px-3")}>
        <a
          href="#/projects"
          className="flex min-w-0 items-center gap-2.5 rounded-md px-1 py-1 transition-opacity hover:opacity-90"
          aria-label="Turnout home"
        >
          <TurnoutLogo size={22} />
          {!collapsed ? <span className="truncate text-[13.5px] font-semibold tracking-tight text-fg">Turnout</span> : null}
        </a>
        <SidebarChrome collapsed={collapsed} onToggle={onToggle} onClose={onClose} />
      </div>

      <div className={cx("scrollbar-none flex-1 overflow-y-auto pb-3", collapsed ? "px-2" : "px-2.5")}>
        <nav className="flex flex-col gap-px pt-1" aria-label="Main">
          <NavItem to="#/projects" active={active === "projects"} collapsed={collapsed} icon={<IconProjects size={16} />}>
            Projects
          </NavItem>
          <NavItem to="#/nodes" active={active === "nodes"} collapsed={collapsed} icon={<IconNodes size={16} />}>
            Nodes
          </NavItem>
          <NavItem to="#/settings" active={active === "settings"} collapsed={collapsed} icon={<IconSettings size={16} />}>
            Settings
          </NavItem>
        </nav>

        {projects?.length ? (
          <div className="mt-5">
            {!collapsed ? (
              <div className="flex h-7 items-center justify-between px-2 text-2xs font-medium text-faint">
                <span>Projects</span>
                <span className="tabular-nums text-ghost">{projects.length}</span>
              </div>
            ) : (
              <div className="mx-2 mb-2 h-px bg-line" />
            )}
            <ul className="flex flex-col gap-px">
              {projects.map((p) => (
                <li key={p.id}>
                  <a
                    href={href({ name: "project", projectId: p.id })}
                    onClick={onClose}
                    title={collapsed ? p.name : undefined}
                    className={cx(
                      "group flex h-8 items-center gap-2.5 rounded-md text-sm text-muted transition-colors hover:bg-white/[0.035] hover:text-fg",
                      collapsed ? "justify-center" : "px-2",
                    )}
                  >
                    <Monogram name={p.name} size={18} />
                    {!collapsed ? (
                      <>
                        <span className="min-w-0 flex-1 truncate">{p.name}</span>
                        <span className="hidden truncate font-mono text-[10.5px] text-ghost group-hover:inline">{p.default_branch}</span>
                      </>
                    ) : null}
                  </a>
                </li>
              ))}
            </ul>
          </div>
        ) : projects === null && !collapsed ? (
          <div className="mt-5 flex flex-col gap-1.5 px-2">
            <div className="skeleton h-3 w-16 rounded" />
            <div className="skeleton h-6 rounded-md" />
            <div className="skeleton h-6 w-4/5 rounded-md" />
          </div>
        ) : null}
      </div>

      <div className={cx("shrink-0 border-t border-line", collapsed ? "p-2" : "p-2.5")}>
        {!collapsed ? (
          <div className="mb-1.5 px-2">
            <HubStatus />
          </div>
        ) : (
          <div className="mb-2 flex justify-center">
            <HubStatus compact />
          </div>
        )}
        <div className={cx("flex items-center gap-1", collapsed && "flex-col")}>
          {!collapsed ? (
            <div className="flex min-w-0 flex-1 items-center gap-2 rounded-md px-2 py-1.5">
              <span className="flex size-6 shrink-0 items-center justify-center rounded-full bg-white/[0.06] text-muted ring-1 ring-inset ring-line">
                <IconUser size={13} />
              </span>
              <span className="min-w-0 truncate text-sm text-muted">Admin</span>
            </div>
          ) : null}
          <SignOutButton />
        </div>
      </div>
    </>
  );
}

const EMPTY_BLOCKS: Block[] = [];
const ts = (b: Block) => b.updated_at || b.created_at;

/** All chats of a project, newest first (graph lanes ∪ any loaded chat details). */
function useProjectChats(projectId: string): Block[] {
  const graph = useApp((s) => s.graphs[projectId]);
  const details = useApp((s) => s.details);
  return useMemo(() => {
    const byId = new Map<string, Block>();
    for (const lane of graph?.lanes ?? []) for (const b of lane.blocks) byId.set(b.id, b);
    for (const d of Object.values(details)) {
      if (d.block.project_id === projectId && !byId.has(d.block.id)) byId.set(d.block.id, d.block);
    }
    if (!byId.size) return EMPTY_BLOCKS;
    return [...byId.values()].sort((a, b) => ts(b) - ts(a));
  }, [graph, details, projectId]);
}

// Inside a project: locked to that project's workspace.
function ProjectSidebar({ route, projectId, collapsed, onToggle, onClose }: SidebarProps & { projectId: string }) {
  const projects = useApp((s) => s.projects);
  const graphLoaded = useApp((s) => !!s.graphs[projectId]);
  const project = projects?.find((p) => p.id === projectId);
  const chats = useProjectChats(projectId);
  const { settled, settle, unsettle } = useSettled();
  const lanes = useApp((s) => s.graphs[projectId]?.lanes);
  const [showSettled, setShowSettled] = useState(false);
  const [undo, setUndo] = useState<{ id: string; title: string } | null>(null);

  const activeChats = chats.filter((b) => !settled.has(b.id));
  // Uncommitted work belongs to the branch, so only its newest chat says so.
  const dirtyOn = new Map<string, UncommittedInfo>();
  for (const l of lanes ?? []) {
    const newest = l.dirty?.files ? activeChats.find((b) => b.branch === l.branch) : undefined;
    if (newest) dirtyOn.set(newest.id, l.dirty!);
  }
  const settledChats = chats.filter((b) => settled.has(b.id));
  const currentBlock = route.name === "block" ? route.blockId : null;
  const onTimeline = route.name === "project";

  useEffect(() => {
    if (!undo) return;
    const t = setTimeout(() => setUndo(null), 5000);
    return () => clearTimeout(t);
  }, [undo]);

  const doSettle = (b: Block) => {
    settle(b.id);
    setUndo({ id: b.id, title: b.title || "Untitled chat" });
  };

  return (
    <>
      {/* Project switcher */}
      <TrafficLights collapsed={collapsed} />
      <div {...dragRegion()} className={cx("flex h-[var(--header-h)] shrink-0 items-center gap-1", collapsed ? "justify-center px-2" : "pr-2 pl-2")}>
        <ProjectSwitcher project={project} projects={projects} collapsed={collapsed} onPick={onClose} />
        <SidebarChrome collapsed={collapsed} onToggle={onToggle} onClose={onClose} />
      </div>

      <div className={cx("scrollbar-none flex min-h-0 flex-1 flex-col overflow-y-auto pb-3", collapsed ? "px-2" : "px-2.5")}>
        {/* Primary project nav */}
        <nav className="flex flex-col gap-px pt-1" aria-label="Project">
          <NavItem to={href({ name: "project", projectId })} active={onTimeline} collapsed={collapsed} icon={<IconGraph size={16} />}>
            Timeline
          </NavItem>
          <NavItem to={href({ name: "code", projectId })} active={route.name === "code"} collapsed={collapsed} icon={<IconCode size={16} />}>
            Code
          </NavItem>
          <NavItem
            to={href({ name: "new-chat", projectId })}
            active={route.name === "new-chat"}
            collapsed={collapsed}
            icon={<IconPlus size={16} />}
            shortcut="C"
          >
            New chat
          </NavItem>
        </nav>

        {/* Active chats */}
        <section className="mt-5" aria-label="Chats">
          {!collapsed ? (
            <div className="flex h-7 items-center justify-between px-2 text-2xs font-medium text-faint">
              <span>Chats</span>
              <span className="tabular-nums text-ghost" aria-label={`${activeChats.length} active chats`}>
                {activeChats.length}
              </span>
            </div>
          ) : (
            <div className="mx-2 mb-2 h-px bg-line" />
          )}

          {undo && !collapsed ? (
            <div role="status" className="mb-1 flex h-8 animate-fade-in items-center gap-2 rounded-md bg-white/[0.035] px-2 text-xs text-muted">
              <IconCheck size={13} className="shrink-0 text-faint" />
              <span className="min-w-0 flex-1 truncate">Chat settled</span>
              <button
                type="button"
                onClick={() => {
                  unsettle(undo.id);
                  setUndo(null);
                }}
                className="shrink-0 rounded px-1.5 py-0.5 font-medium text-fg transition-colors hover:bg-white/[0.06]"
              >
                Undo
              </button>
            </div>
          ) : null}

          {!graphLoaded && !chats.length ? (
            !collapsed ? (
              <div className="flex flex-col gap-1.5 px-2 pt-1" aria-busy="true">
                <div className="skeleton h-8 rounded-md" />
                <div className="skeleton h-8 w-4/5 rounded-md" />
              </div>
            ) : null
          ) : activeChats.length ? (
            <ul className="flex flex-col gap-px">
              {activeChats.map((b) => (
                <ChatRow key={b.id} block={b} dirty={dirtyOn.get(b.id)} active={b.id === currentBlock} collapsed={collapsed} onOpen={onClose} onSettle={() => doSettle(b)} />
              ))}
            </ul>
          ) : !collapsed ? (
            <p className="px-2 py-1.5 text-xs text-faint">No active chats</p>
          ) : null}

          {settledChats.length && !collapsed ? (
            <div className="mt-3">
              <button
                type="button"
                aria-expanded={showSettled}
                onClick={() => setShowSettled((v) => !v)}
                className="flex h-7 w-full items-center gap-1.5 rounded-md px-2 text-2xs font-medium text-faint transition-colors hover:text-muted"
              >
                <IconChevron size={12} className={cx("shrink-0 transition-transform duration-150", showSettled && "rotate-90")} />
                Settled ({settledChats.length})
              </button>
              {showSettled ? (
                <ul className="flex flex-col gap-px">
                  {settledChats.map((b) => (
                    <ChatRow key={b.id} block={b} active={b.id === currentBlock} collapsed={false} settled onOpen={onClose} onRestore={() => unsettle(b.id)} />
                  ))}
                </ul>
              ) : null}
            </div>
          ) : null}
        </section>
      </div>

      <ProjectFooter collapsed={collapsed} onNavigate={onClose} />
    </>
  );
}

function ProjectSwitcher({
  project,
  projects,
  collapsed,
  onPick,
}: {
  project: Project | undefined;
  projects: Project[] | null;
  collapsed: boolean;
  onPick?: () => void;
}) {
  const [open, setOpen] = useState(false);
  const root = useRef<HTMLDivElement>(null);
  const name = project?.name ?? "Project";

  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      if (!root.current?.contains(e.target as globalThis.Node)) setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        const els = [...(root.current?.querySelectorAll<HTMLElement>('[role="menuitem"]') ?? [])];
        const i = els.indexOf(document.activeElement as HTMLElement);
        els[(i + (e.key === "ArrowDown" ? 1 : -1) + els.length) % els.length]?.focus();
      }
    };
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    root.current?.querySelector<HTMLElement>('[role="menuitem"][aria-current="page"], [role="menuitem"]')?.focus();
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [open]);

  const pick = () => {
    setOpen(false);
    onPick?.();
  };

  const item = "flex h-8 w-full items-center gap-2.5 rounded-md px-2 text-left text-sm outline-none transition-colors hover:bg-white/[0.06] focus:bg-white/[0.06]";

  return (
    <div ref={root} className={cx("relative", collapsed ? "" : "min-w-0 flex-1")}>
      <button
        type="button"
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={`Switch project (current: ${name})`}
        title={collapsed ? name : undefined}
        onClick={() => setOpen((o) => !o)}
        className={cx(
          "flex h-9 items-center gap-2.5 rounded-md transition-colors hover:bg-white/[0.04]",
          collapsed ? "w-9 justify-center" : "w-full min-w-0 px-1.5",
          open && "bg-white/[0.05]",
        )}
      >
        {project ? <Monogram name={project.name} size={22} /> : <span className="skeleton size-[22px] rounded-md" />}
        {!collapsed ? (
          <>
            <span className="min-w-0 flex-1 truncate text-left text-[13.5px] font-semibold tracking-tight text-fg">
              {project ? project.name : <span className="text-muted">Loading…</span>}
            </span>
            <IconChevronUpDown size={14} className="shrink-0 text-faint" />
          </>
        ) : null}
      </button>

      {open ? (
        <div role="menu" aria-label="Projects" className="absolute top-full left-0 z-[65] mt-1 w-60 animate-pop-in rounded-lg bg-overlay p-1 shadow-pop">
          <div className="px-2 pt-1 pb-1 text-2xs font-medium text-faint">Projects</div>
          <div className="max-h-72 overflow-y-auto">
            {(projects ?? []).map((p) => {
              const on = p.id === project?.id;
              return (
                <a
                  key={p.id}
                  role="menuitem"
                  href={href({ name: "project", projectId: p.id })}
                  aria-current={on ? "page" : undefined}
                  onClick={pick}
                  className={cx(item, on ? "text-fg" : "text-muted hover:text-fg")}
                >
                  <Monogram name={p.name} size={18} />
                  <span className="min-w-0 flex-1 truncate">{p.name}</span>
                  {on ? <IconCheck size={14} className="shrink-0 text-muted" /> : null}
                </a>
              );
            })}
          </div>
          <div className="my-1 h-px bg-line" />
          <a role="menuitem" href="#/projects" onClick={pick} className={cx(item, "text-muted hover:text-fg")}>
            <IconProjects size={15} className="text-faint" />
            All projects
          </a>
          <a role="menuitem" href="#/nodes" onClick={pick} className={cx(item, "text-muted hover:text-fg")}>
            <IconNodes size={15} className="text-faint" />
            Nodes
          </a>
          <a role="menuitem" href="#/settings" onClick={pick} className={cx(item, "text-muted hover:text-fg")}>
            <IconSettings size={15} className="text-faint" />
            Settings
          </a>
        </div>
      ) : null}
    </div>
  );
}

function ChatRow({
  block: b,
  dirty,
  active,
  collapsed,
  settled,
  onOpen,
  onSettle,
  onRestore,
}: {
  block: Block;
  dirty?: UncommittedInfo;
  active: boolean;
  collapsed: boolean;
  settled?: boolean;
  onOpen?: () => void;
  onSettle?: () => void;
  onRestore?: () => void;
}) {
  const title = b.title || "Untitled chat";
  const mark = <StatusMark status={b.status} className={settled ? "opacity-60" : undefined} />;

  if (collapsed) {
    return (
      <li>
        <a
          href={href({ name: "block", blockId: b.id, tab: "session" })}
          aria-current={active ? "page" : undefined}
          aria-label={title}
          title={`${title} · ${b.branch}`}
          className={cx(
            "flex h-8 items-center justify-center rounded-md transition-colors",
            active ? "bg-white/[0.06]" : "hover:bg-white/[0.035]",
          )}
        >
          {mark}
        </a>
      </li>
    );
  }

  const action = settled ? (
    <button
      type="button"
      aria-label="Restore chat"
      title="Restore chat to the sidebar"
      onClick={onRestore}
      className="flex size-6 shrink-0 items-center justify-center rounded-[5px] text-faint opacity-0 transition-[opacity,color,background-color] group-hover:opacity-100 group-focus-within:opacity-100 hover:bg-white/[0.06] hover:text-fg focus-visible:opacity-100 [@media(pointer:coarse)]:opacity-100"
    >
      <IconRefresh size={13} />
    </button>
  ) : (
    <button
      type="button"
      aria-label="Settle chat"
      title="Settle chat — remove from sidebar"
      onClick={onSettle}
      className="flex size-6 shrink-0 items-center justify-center rounded-[5px] text-faint opacity-0 transition-[opacity,color,background-color] group-hover:opacity-100 group-focus-within:opacity-100 hover:bg-white/[0.06] hover:text-fg focus-visible:opacity-100 [@media(pointer:coarse)]:opacity-100"
    >
      <IconCheck size={13} />
    </button>
  );

  return (
    <li
      className={cx(
        "group relative flex items-center rounded-md pr-1 transition-colors",
        active ? "bg-white/[0.06]" : "hover:bg-white/[0.035]",
      )}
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
            <span className={cx("min-w-0 flex-1 truncate text-sm leading-[18px]", active ? "text-fg" : settled ? "text-faint" : "text-muted group-hover:text-fg")}>
              {title}
            </span>
            {/* Makes room for the button that appears here. */}
            <span className="shrink-0 text-2xs group-focus-within:invisible group-hover:invisible [@media(pointer:coarse)]:pr-6">
              {b.status === "needs_approval" ? (
                <span className="text-warn">Needs you</span>
              ) : b.status === "failed" && !settled ? (
                <span className="text-err">Failed</span>
              ) : b.status === "running" ? null : (
                <span className="text-ghost tabular-nums">{relativeTime(ts(b)).replace(" ago", "").replace("just now", "now")}</span>
              )}
            </span>
          </span>
          <span className="flex min-w-0 items-center gap-2">
            <span className={cx("truncate font-mono text-[11px] leading-4", settled ? "text-ghost" : "text-faint")}>{b.branch}</span>
            <Uncommitted dirty={dirty} projectId={b.project_id} branch={b.branch} size="count" link={false} />
          </span>
        </span>
      </a>
      <span className="absolute top-1 right-1">{action}</span>
    </li>
  );
}

function ProjectFooter({ collapsed, onNavigate }: { collapsed: boolean; onNavigate?: () => void }) {
  const online = useApp((s) => (s.nodes ? s.nodes.filter((n) => n.status === "online").length : null));
  const linkCls = cx(
    "flex h-8 shrink-0 items-center gap-1.5 rounded-md text-faint transition-colors hover:bg-white/[0.05] hover:text-fg",
    collapsed ? "w-8 justify-center" : "px-2 text-xs",
  );
  const nodes = (
    <a
      href="#/nodes"
      onClick={onNavigate}
      aria-label={online === null ? "Nodes" : `Nodes (${online} online)`}
      title={online === null ? "Nodes" : `Nodes · ${online} online`}
      className={linkCls}
    >
      <IconNodes size={15} />
      {!collapsed && online !== null ? <span className="tabular-nums">{online}</span> : null}
    </a>
  );
  const settings = (
    <a href="#/settings" onClick={onNavigate} aria-label="Settings" title="Settings" className={cx(linkCls, !collapsed && "w-8 justify-center px-0")}>
      <IconSettings size={15} />
    </a>
  );

  return (
    <div className={cx("flex shrink-0 items-center gap-1 border-t border-line", collapsed ? "flex-col p-2" : "px-2.5 py-2")}>
      <span className={cx("flex items-center", collapsed ? "mb-1 justify-center" : "min-w-0 flex-1 overflow-hidden px-2")}>
        <HubStatus compact={collapsed} hideVersion />
      </span>
      {nodes}
      {settings}
      <SignOutButton />
    </div>
  );
}

function SignOutButton() {
  return (
    <button
      type="button"
      onClick={logout}
      aria-label="Sign out"
      title="Sign out"
      className="flex size-8 shrink-0 items-center justify-center rounded-md text-faint transition-colors hover:bg-white/[0.05] hover:text-fg"
    >
      <IconLogout size={15} />
    </button>
  );
}

function NavItem({
  to,
  active,
  icon,
  children,
  collapsed,
  shortcut,
}: {
  to: string;
  active: boolean;
  icon: ReactNode;
  children: string;
  collapsed: boolean;
  shortcut?: string;
}) {
  return (
    <a
      href={to}
      aria-current={active ? "page" : undefined}
      aria-label={collapsed ? children : undefined}
      title={collapsed ? children : undefined}
      className={cx(
        "flex h-8 items-center gap-2.5 rounded-md text-sm font-medium transition-colors",
        collapsed ? "justify-center" : "px-2",
        active ? "bg-white/[0.06] text-fg" : "text-muted hover:bg-white/[0.035] hover:text-fg",
      )}
    >
      <span className={active ? "text-fg" : "text-faint"}>{icon}</span>
      {!collapsed ? children : null}
      {!collapsed && shortcut ? <span aria-hidden className="ml-auto inline-flex opacity-70"><Kbd>{shortcut}</Kbd></span> : null}
    </a>
  );
}

const HUB_STATE = {
  open: { label: "Connected", tone: "muted" },
  connecting: { label: "Reconnecting…", tone: "warn" },
  closed: { label: "Offline", tone: "err" },
} as const;

/** Hub realtime status. Healthy = a quiet grey dot; only reconnecting/offline get colour. */
function HubStatus({ compact, hideVersion }: { compact?: boolean; hideVersion?: boolean }) {
  const c = useApp((s) => s.connection);
  const v = useApp((s) => s.hubVersion);
  const st = HUB_STATE[c];
  const title = `Hub ${st.label.toLowerCase().replace("…", "")}${v ? ` · v${v}` : ""}`;
  return (
    <span className="flex items-center gap-2" title={title}>
      <span className={cx("inline-flex items-center gap-1.5 text-2xs", c === "open" ? "text-faint" : st.tone === "err" ? "text-err" : "text-warn")}>
        <Dot tone={st.tone} pulse={c === "connecting"} className={cx("size-1.5", c === "open" && "opacity-50")} label={compact ? title : undefined} />
        {!compact ? st.label : null}
      </span>
      {!compact && !hideVersion && v ? <span className="font-mono text-[10.5px] text-ghost">v{v}</span> : null}
    </span>
  );
}

// --- header -----------------------------------------------------------------------------

function Breadcrumbs({ trail }: { trail: Crumb[] }) {
  if (!trail.length) return null;
  const last = trail.length - 1;
  return (
    <nav aria-label="Breadcrumb" className="min-w-0 flex-1">
      <ol className="flex min-w-0 items-center gap-1 text-sm">
        {trail.map((c, i) => (
          <li
            key={i}
            className={cx(
              "flex min-w-0 items-center gap-1",
              // On mobile only the current page is shown.
              i < last && "hidden md:flex",
              i === last ? "shrink" : "shrink-0",
            )}
          >
            {c.href && i < last ? (
              <a href={c.href} className="flex items-center gap-1.5 rounded px-1 py-0.5 text-muted transition-colors hover:text-fg">
                {c.icon}
                <span className="max-w-[16rem] truncate">{c.label}</span>
              </a>
            ) : (
              <span aria-current={i === last ? "page" : undefined} className="flex min-w-0 items-center gap-1.5 px-1 font-medium text-fg">
                {c.icon}
                <span className="truncate">{c.label}</span>
              </span>
            )}
            {i < last ? <IconChevron size={13} className="shrink-0 text-ghost" /> : null}
          </li>
        ))}
      </ol>
    </nav>
  );
}

// --- mobile bottom nav --------------------------------------------------------------------

function BottomNav({ route, projectId, onOpenChats }: { route: Route; projectId?: string; onOpenChats: () => void }) {
  if (projectId) {
    // Locked into the project: Timeline / Code / Chats (drawer) / New chat; leave via the drawer's switcher.
    return (
      <nav aria-label="Tabs" className="glass pb-safe z-30 grid shrink-0 grid-cols-4 border-t border-line md:hidden">
        <TabLink to={href({ name: "project", projectId })} active={route.name === "project"} icon={<IconGraph size={19} />} label="Timeline" />
        <TabLink to={href({ name: "code", projectId })} active={route.name === "code"} icon={<IconCode size={19} />} label="Code" />
        <TabButton onClick={onOpenChats} active={route.name === "block"} icon={<IconChat size={19} />} label="Chats" />
        <TabLink to={href({ name: "new-chat", projectId })} active={route.name === "new-chat"} icon={<IconPlus size={19} />} label="New chat" />
      </nav>
    );
  }
  const active = section(route);
  return (
    <nav aria-label="Tabs" className="glass pb-safe z-30 grid shrink-0 grid-cols-3 border-t border-line md:hidden">
      <TabLink to="#/projects" active={active === "projects"} icon={<IconProjects size={19} />} label="Projects" />
      <TabLink to="#/nodes" active={active === "nodes"} icon={<IconNodes size={19} />} label="Nodes" />
      <TabLink to="#/settings" active={active === "settings"} icon={<IconSettings size={19} />} label="Settings" />
    </nav>
  );
}

const tabCls = (active: boolean) =>
  cx(
    "relative flex h-14 flex-col items-center justify-center gap-1 text-[10.5px] font-medium transition-colors",
    active ? "text-fg" : "text-faint",
  );

function TabLink({ to, active, icon, label }: { to: string; active: boolean; icon: ReactNode; label: string }) {
  return (
    <a href={to} aria-current={active ? "page" : undefined} className={tabCls(active)}>
      {active ? <span className="absolute top-0 h-0.5 w-8 rounded-full bg-fg" /> : null}
      {icon}
      {label}
    </a>
  );
}

function TabButton({ onClick, active = false, icon, label }: { onClick: () => void; active?: boolean; icon: ReactNode; label: string }) {
  return (
    <button type="button" onClick={onClick} className={tabCls(active)}>
      {active ? <span className="absolute top-0 h-0.5 w-8 rounded-full bg-fg" /> : null}
      {icon}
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
