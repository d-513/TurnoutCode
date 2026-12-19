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
import { href, navigate, type Route, type SettingsTab } from "../../lib/router";
import { isTauri } from "../../lib/tauri";
import { AgentSettings } from "./agents/AgentSettings";
import { CredentialsSettings } from "./CredentialsSettings";
import { HubSettingsTab } from "./HubSettings";
import { AppAndNode, LocalNodeSettings } from "./LocalSettings";
import { searchSettings, TAB_LABEL, TABS, type SettingEntry } from "./searchIndex";
import { VoiceSettings } from "../voice/VoiceSettings";

/** Agent settings are an agent's own page; the first one is what opens by itself. */
const routeOf = (e: SettingEntry): Route => ({ name: "settings", tab: e.tab, ...(e.tab === "agents" && { agent: e.agent ?? "claude_code" }) });

export function SettingsView({ tab = "agents" }: { tab?: SettingsTab }) {
  const [query, setQuery] = useState("");
  const [jump, setJump] = useState<string | null>(null);
  const searching = query.trim() !== "";
  const results = useMemo(() => searchSettings(query), [query]);
  useJump(jump, () => setJump(null));

  const open = (e: SettingEntry) => {
    setQuery("");
    setJump(e.agent ? null : (e.at ?? e.id));
  };

  return (
    <div className="md:[--settings-bar:3rem]">
      <PageHeader title="Settings" />
      <div className="sticky top-0 z-20 border-b border-line bg-bg">
        <div className="mx-auto flex max-w-6xl flex-col px-4 md:h-[var(--settings-bar)] md:flex-row md:items-center md:gap-8 md:px-8">
          <nav aria-label="Settings sections" role="tablist" className="scrollbar-none -mx-4 flex shrink-0 overflow-x-auto overscroll-x-contain px-4 md:mx-0 md:px-0">
            {TABS.map((t) => (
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
                  "-mb-px mr-5 h-11 shrink-0 border-b-2 text-sm font-medium whitespace-nowrap transition-colors md:h-[var(--settings-bar)] pointer-coarse:h-11",
                  !searching && t === tab ? "border-fg text-fg" : "border-transparent text-muted hover:text-fg",
                )}
              >
                {TAB_LABEL[t]}
              </button>
            ))}
          </nav>
          <div className="py-2 md:ml-auto md:w-72 md:py-0">
            <SearchInput
              aria-label="Search settings"
              placeholder="Search settings"
              value={query}
              onValue={setQuery}
              onKeyDown={(e) => {
                if (e.key === "Enter" && results[0]) {
                  e.preventDefault();
                  open(results[0]);
                  navigate(routeOf(results[0]));
                }
              }}
            />
          </div>
        </div>
      </div>
      <div className="mx-auto w-full max-w-6xl px-4 pt-8 pb-16 md:px-8">
        {searching ? (
          <Results query={query.trim()} results={results} onOpen={open} />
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
                {isTauri() ? <AppAndNode /> : null}
                <LocalNodeSettings />
              </>
            ) : (
              <HubSettingsTab />
            )}
          </div>
        )}
      </div>
    </div>
  );
}

function Results({ query, results, onOpen }: { query: string; results: SettingEntry[]; onOpen: (e: SettingEntry) => void }) {
  const desktop = isTauri();
  if (!results.length) {
    return <EmptyState title={`No setting matches “${query}”`} description="Try one word, such as sync, model, token or folder." />;
  }
  return (
    <div className="max-w-3xl" role="region" aria-label="Search results">
      {TABS.map((t) => {
        const here = results.filter((e) => e.tab === t);
        if (!here.length) return null;
        return (
          <section key={t} className="mb-10" aria-label={TAB_LABEL[t]}>
            <h2 className="mb-2 text-base font-semibold tracking-tight text-fg">{TAB_LABEL[t]}</h2>
            <ul className="divide-y divide-line border-y border-line">
              {here.map((e) => (
                <li key={e.id}>
                  <a
                    href={href(routeOf(e))}
                    onClick={() => onOpen(e)}
                    className="flex min-h-12 flex-col gap-0.5 py-2.5 hover:bg-fg/[0.04] sm:flex-row sm:items-baseline sm:gap-6 pointer-coarse:min-h-14"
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
        );
      })}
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
