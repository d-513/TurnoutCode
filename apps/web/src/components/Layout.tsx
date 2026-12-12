// App shell: sidebar on ≥md, top bar + bottom tab bar on mobile. OWNER: W5.
import { useState, type ReactNode } from "react";
import { href, type Route } from "../lib/router";
import { logout, useApp } from "../store/app";
import { cx, Dot } from "./ui";
import { IconLogout, IconMenu, IconNodes, IconProjects, IconX } from "./icons";
import type { ConnectionStatus } from "../api/ws";

const CONN: Record<ConnectionStatus, { tone: "ok" | "warn" | "muted"; label: string }> = {
  open: { tone: "ok", label: "Live" },
  connecting: { tone: "warn", label: "Connecting" },
  closed: { tone: "muted", label: "Offline" },
};

function Connection() {
  const c = useApp((s) => s.connection);
  const v = useApp((s) => s.hubVersion);
  const info = CONN[c];
  return (
    <span className="flex items-center gap-1.5 text-[11px] text-muted" title={v ? `Hub v${v}` : undefined}>
      <Dot tone={info.tone} pulse={c === "connecting"} />
      {info.label}
    </span>
  );
}

function Brand() {
  return (
    <a href="#/projects" className="flex items-center gap-2 font-semibold tracking-tight">
      <svg width="20" height="20" viewBox="0 0 24 24" aria-hidden className="text-accent">
        <path d="M4 20 L12 4 M12 4 L20 20 M8 13 h8" stroke="currentColor" strokeWidth="2" fill="none" strokeLinecap="round" />
      </svg>
      <span>Turnout</span>
    </a>
  );
}

const section = (r: Route): "projects" | "nodes" => (r.name === "nodes" ? "nodes" : "projects");

export function Layout({ route, title, children }: { route: Route; title?: ReactNode; children: ReactNode }) {
  const projects = useApp((s) => s.projects);
  const active = section(route);
  const [drawer, setDrawer] = useState(false);
  const currentProject = route.name === "project" ? route.projectId : null;

  const nav = (onNav?: () => void) => (
    <nav className="flex flex-col gap-0.5 text-[13px]" aria-label="Main">
      <NavLink to="#/projects" active={active === "projects"} icon={<IconProjects />} onClick={onNav}>
        Projects
      </NavLink>
      {projects?.length ? (
        <div className="mb-1 ml-3 flex flex-col border-l border-line pl-2">
          {projects.map((p) => (
            <a
              key={p.id}
              href={href({ name: "project", projectId: p.id })}
              onClick={onNav}
              className={cx(
                "truncate rounded px-2 py-1 text-xs hover:bg-hover hover:text-fg",
                currentProject === p.id ? "text-fg" : "text-muted",
              )}
            >
              {p.name}
            </a>
          ))}
        </div>
      ) : null}
      <NavLink to="#/nodes" active={active === "nodes"} icon={<IconNodes />} onClick={onNav}>
        Nodes
      </NavLink>
    </nav>
  );

  return (
    <div className="flex h-dvh overflow-hidden">
      <aside className="hidden w-56 shrink-0 flex-col border-r border-line bg-surface md:flex">
        <div className="flex h-12 items-center justify-between border-b border-line px-4">
          <Brand />
          <Connection />
        </div>
        <div className="flex-1 overflow-y-auto p-2">{nav()}</div>
        <div className="border-t border-line p-2">
          <button
            type="button"
            onClick={logout}
            className="flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-muted hover:bg-hover hover:text-fg"
          >
            <IconLogout /> Sign out
          </button>
        </div>
      </aside>

      <div className="flex min-w-0 flex-1 flex-col">
        <header className="flex h-12 shrink-0 items-center gap-3 border-b border-line bg-surface px-3 md:hidden">
          <button type="button" aria-label="Open menu" onClick={() => setDrawer(true)} className="rounded p-1 text-muted hover:text-fg">
            <IconMenu size={18} />
          </button>
          <div className="min-w-0 flex-1 truncate font-medium">{title ?? <Brand />}</div>
          <Connection />
        </header>
        <main className="min-h-0 flex-1 overflow-y-auto">{children}</main>
        <nav
          aria-label="Tabs"
          className="pb-safe grid shrink-0 grid-cols-2 border-t border-line bg-surface md:hidden"
        >
          <TabLink to="#/projects" active={active === "projects"} icon={<IconProjects size={18} />} label="Projects" />
          <TabLink to="#/nodes" active={active === "nodes"} icon={<IconNodes size={18} />} label="Nodes" />
        </nav>
      </div>

      {drawer ? (
        <div className="fixed inset-0 z-40 bg-black/60 md:hidden" onClick={() => setDrawer(false)}>
          <div className="flex h-full w-64 flex-col border-r border-line bg-surface" onClick={(e) => e.stopPropagation()}>
            <div className="flex h-12 items-center justify-between border-b border-line px-4">
              <Brand />
              <button type="button" aria-label="Close menu" onClick={() => setDrawer(false)} className="text-muted">
                <IconX />
              </button>
            </div>
            <div className="flex-1 overflow-y-auto p-2">{nav(() => setDrawer(false))}</div>
            <div className="pb-safe border-t border-line p-2">
              <button type="button" onClick={logout} className="flex w-full items-center gap-2 rounded-md px-2 py-2 text-muted">
                <IconLogout /> Sign out
              </button>
            </div>
          </div>
        </div>
      ) : null}
    </div>
  );
}

function NavLink({ to, active, icon, children, onClick }: { to: string; active: boolean; icon: ReactNode; children: ReactNode; onClick?: () => void }) {
  return (
    <a
      href={to}
      onClick={onClick}
      aria-current={active ? "page" : undefined}
      className={cx(
        "flex items-center gap-2 rounded-md px-2 py-1.5",
        active ? "bg-hover text-fg" : "text-muted hover:bg-hover hover:text-fg",
      )}
    >
      {icon}
      {children}
    </a>
  );
}

function TabLink({ to, active, icon, label }: { to: string; active: boolean; icon: ReactNode; label: string }) {
  return (
    <a
      href={to}
      aria-current={active ? "page" : undefined}
      className={cx("flex flex-col items-center gap-0.5 py-2 text-[11px]", active ? "text-accent" : "text-muted")}
    >
      {icon}
      {label}
    </a>
  );
}

/** Page header used by every view (title row + right-aligned actions). */
export function PageHeader({ title, subtitle, actions, back }: { title: ReactNode; subtitle?: ReactNode; actions?: ReactNode; back?: string }) {
  return (
    <div className="flex flex-wrap items-start justify-between gap-3 border-b border-line px-4 py-3 md:px-6 md:py-4">
      <div className="min-w-0">
        {back ? (
          <a href={back} className="mb-1 inline-block text-xs text-muted hover:text-fg">
            ← Back
          </a>
        ) : null}
        <h1 className="truncate text-base font-semibold tracking-tight">{title}</h1>
        {subtitle ? <div className="mt-0.5 text-xs text-muted">{subtitle}</div> : null}
      </div>
      {actions ? <div className="flex flex-wrap items-center gap-2">{actions}</div> : null}
    </div>
  );
}
