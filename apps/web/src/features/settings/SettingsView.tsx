// Settings, five sections (`#/settings/<tab>`), under one sticky bar with the sections and a search over all of them:
//  * Agents: dotfiles, MCP servers, variables and instructions per agent (`AgentSettings`).
//  * Credentials: logins for agents and their tools (`CredentialsSettings`).
//  * Voice: the Hub's cloud transcription and this device's choice (`features/voice/VoiceSettings`).
//  * This computer: the desktop app's node and settings, and the local node's `settings.json` (`LocalSettings`).
//  * Hub: global settings, the agent for small jobs, Git hosts and the SSH key for Git (`HubSettings`).
// The search (`searchIndex.ts`) lists every setting with its words. A result opens its section and scrolls to the
// setting (`data-setting`), which stays tinted until the next jump.
import { useEffect, useMemo, useState } from "react";
import { PageHeader } from "../../components/Layout";
import { SearchInput } from "../../components/form";
import { cx, EmptyState } from "../../components/ui";
import { href, navigate, replaceRoute, useRoute, type Route, type SettingsTab } from "../../lib/router";
import { isTauri } from "../../lib/tauri";
import { useApp } from "../../store/app";
import { AccountSettings } from "./AccountSettings";
import { AgentSettings } from "./agents/AgentSettings";
import { CredentialsSettings } from "./CredentialsSettings";
import { HubSettingsTab } from "./HubSettings";
import { AppAndNode, LocalNodeSettings } from "./LocalSettings";
import { searchSettings, SETTINGS, TAB_LABEL, TABS, type SettingEntry } from "./searchIndex";
import { UsersSettings } from "./UsersSettings";
import { VoiceSettings } from "../voice/VoiceSettings";

/** Agent settings are an agent's own page; keep the agent already open when jumping to one of its sections. */
const routeOf = (e: SettingEntry, currentAgent?: string): Route => ({
  name: "settings",
  tab: e.tab,
  ...(e.tab === "agents" && { agent: e.agent ?? currentAgent ?? "claude_code" }),
});

/** Group search results by tab, ordered by each tab's best-ranked entry so the first shown is the best match. */
function groupResults(results: SettingEntry[]): { tab: SettingsTab; entries: SettingEntry[] }[] {
  const byTab = new Map<SettingsTab, SettingEntry[]>();
  for (const e of results) {
    const list = byTab.get(e.tab);
    if (list) list.push(e);
    else byTab.set(e.tab, [e]);
  }
  return [...byTab.entries()].map(([tab, entries]) => ({ tab, entries }));
}

export function SettingsView({ tab = "agents", at }: { tab?: SettingsTab; at?: string }) {
  const route = useRoute();
  const currentAgent = route.name === "settings" ? route.agent : undefined;
  const [query, setQuery] = useState("");
  const [jump, setJump] = useState<string | null>(at ?? null);
  const [active, setActive] = useState(0);
  const searching = query.trim() !== "";
  const desktop = isTauri();
  const currentUser = useApp((s) => s.currentUser);
  const isAdmin = currentUser?.role === "admin";
  const visibleTabs = useMemo(() => TABS.filter((t) => t !== "users" || isAdmin), [isAdmin]);
  const results = useMemo(() => searchSettings(query, SETTINGS, { desktop, admin: isAdmin }), [query, desktop, isAdmin]);
  const groups = useMemo(() => groupResults(results), [results]);
  const flat = useMemo(() => groups.flatMap((g) => g.entries), [groups]);

  useEffect(() => {
    setActive(0);
  }, [query]);

  useEffect(() => {
    if (at) setJump(at);
  }, [at]);

  useJump(jump, () => {
    setJump(null);
    if (route.name === "settings" && route.at) {
      replaceRoute({ name: "settings", tab: route.tab, agent: route.agent, compare: route.compare });
    }
  });

  const open = (e: SettingEntry) => {
    setQuery("");
    setJump(e.agent ? null : (e.at ?? e.id));
  };

  return (
    <div className="md:[--settings-bar:3rem]">
      <PageHeader title="Settings" />
      <div className="sticky top-0 z-20 border-b border-line bg-bg">
        <div className="mx-auto flex max-w-6xl flex-col px-4 md:h-[var(--settings-bar)] md:flex-row md:items-center md:gap-6 md:px-8">
          <nav aria-label="Settings sections" role="tablist" className="scrollbar-none -mx-4 flex shrink-0 overflow-x-auto overscroll-x-contain px-4 md:mx-0 md:px-0">
            {visibleTabs.map((t) => (
              <button
                key={t}
                type="button"
                role="tab"
                aria-selected={!searching && t === tab}
                onClick={() => {
                  setQuery("");
                  navigate({ name: "settings", tab: t });
                }}
                className={cx(
                  "-mb-px mr-5 h-11 shrink-0 border-b-2 text-sm font-medium whitespace-nowrap md:h-[var(--settings-bar)] pointer-coarse:h-11",
                  !searching && t === tab ? "border-fg text-fg" : "border-transparent text-muted hover:text-fg",
                )}
              >
                {TAB_LABEL[t]}
              </button>
            ))}
          </nav>
          <div className="py-2 md:ml-auto md:min-w-0 md:flex-1 md:max-w-72 md:py-0">
            <SearchInput
              aria-label="Search settings"
              placeholder="Search settings"
              value={query}
              onValue={setQuery}
              onKeyDown={(e) => {
                if (!flat.length) return;
                if (e.key === "ArrowDown") {
                  e.preventDefault();
                  setActive((i) => (i + 1) % flat.length);
                } else if (e.key === "ArrowUp") {
                  e.preventDefault();
                  setActive((i) => (i - 1 + flat.length) % flat.length);
                } else if (e.key === "Enter") {
                  const chosen = flat[active] ?? flat[0];
                  if (!chosen) return;
                  e.preventDefault();
                  open(chosen);
                  navigate(routeOf(chosen, currentAgent));
                }
              }}
            />
          </div>
        </div>
      </div>
      <div className="mx-auto w-full max-w-6xl px-4 pt-8 pb-16 md:px-8">
        {searching ? (
          <Results query={query.trim()} groups={groups} activeId={flat[active]?.id} currentAgent={currentAgent} onOpen={open} />
        ) : (
          <div className={cx(tab !== "agents" && "max-w-3xl")} role="tabpanel" aria-label={TAB_LABEL[tab]}>
            {tab === "agents" ? (
              <AgentSettings />
            ) : tab === "credentials" ? (
              <CredentialsSettings />
            ) : tab === "voice" ? (
              <VoiceSettings />
            ) : tab === "local" ? (
              <>
                {desktop ? <AppAndNode /> : null}
                <LocalNodeSettings />
              </>
            ) : tab === "account" ? (
              <AccountSettings />
            ) : tab === "users" ? (
              <UsersSettings />
            ) : (
              <HubSettingsTab />
            )}
          </div>
        )}
      </div>
    </div>
  );
}

function Results({
  query,
  groups,
  activeId,
  currentAgent,
  onOpen,
}: {
  query: string;
  groups: { tab: SettingsTab; entries: SettingEntry[] }[];
  activeId?: string;
  currentAgent?: string;
  onOpen: (e: SettingEntry) => void;
}) {
  const desktop = isTauri();
  if (!groups.length) {
    return <EmptyState title={`No setting matches “${query}”`} description="Try one word, such as sync, model, token or folder." />;
  }
  return (
    <div className="max-w-3xl" role="region" aria-label="Search results">
      {groups.map(({ tab, entries }) => (
        <section key={tab} className="mb-10" aria-label={TAB_LABEL[tab]}>
          <h2 className="mb-2 text-lg font-semibold tracking-tight text-fg">{TAB_LABEL[tab]}</h2>
          <ul className="divide-y divide-line border-y border-line">
            {entries.map((e) => (
              <li key={e.id}>
                <a
                  href={href(routeOf(e, currentAgent))}
                  onClick={() => onOpen(e)}
                  className={cx(
                    "flex min-h-12 flex-col gap-0.5 py-2.5 hover:bg-fg/[0.04] sm:flex-row sm:items-baseline sm:gap-6 pointer-coarse:min-h-14",
                    e.id === activeId && "bg-fg/[0.05]",
                  )}
                >
                  <span className="min-w-0 flex-1 text-sm font-medium text-fg">{e.label}</span>
                  <span className="text-xs text-faint sm:text-right">
                    {[e.section === TAB_LABEL[e.tab] || e.section === e.label ? "" : e.section, e.desktop && !desktop ? "desktop app only" : ""].filter(Boolean).join(", ")}
                  </span>
                </a>
              </li>
            ))}
          </ul>
        </section>
      ))}
    </div>
  );
}

/** Scrolls to the setting `id` once its section has drawn (sections load their data first) and tints it. */
function useJump(id: string | null, done: () => void) {
  useEffect(() => {
    if (!id) return;
    let tries = 0;
    const timer = setInterval(() => {
      const el = document.querySelector<HTMLElement>(`[data-setting="${CSS.escape(id)}"]`);
      if (!el && ++tries < 50) return;
      clearInterval(timer);
      if (el) reveal(el);
      done();
    }, 80);
    return () => clearInterval(timer);
    // `done` only clears the request.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [id]);
}

function reveal(el: HTMLElement) {
  document.querySelectorAll(".found").forEach((f) => f.classList.remove("found"));
  const scroller = el.closest("main") ?? document.scrollingElement;
  if (scroller) {
    const bar = document.querySelector<HTMLElement>('[aria-label="Settings sections"]')?.parentElement?.offsetHeight ?? 0;
    const top = el.getBoundingClientRect().top - scroller.getBoundingClientRect().top + scroller.scrollTop - bar - 72;
    scroller.scrollTop = Math.max(0, top);
  }
  el.classList.add("found");
}
