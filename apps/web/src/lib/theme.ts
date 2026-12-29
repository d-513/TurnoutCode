// App colour theme: "system" (follows OS prefers-color-scheme), "light", or "dark".
// Persisted in localStorage and reflected onto `<html data-theme="light|dark">` + `color-scheme`
// so CSS tokens, native scrollbars, xterm terminals, Catppuccin file icons, Mermaid, Excalidraw,
// dashboards, and the Tauri window backdrop all switch together without reload.
import { useSyncExternalStore } from "react";

export type ThemePreference = "system" | "light" | "dark";
export type ResolvedTheme = "light" | "dark";

export const THEME_STORAGE_KEY = "turnout.theme";

const ORDER: ThemePreference[] = ["system", "light", "dark"];
const listeners = new Set<() => void>();

function mediaQuery(): MediaQueryList | null {
  return typeof window !== "undefined" && typeof window.matchMedia === "function"
    ? window.matchMedia("(prefers-color-scheme: dark)")
    : null;
}

function readStored(): ThemePreference {
  if (typeof window === "undefined") return "system";
  try {
    const raw = window.localStorage.getItem(THEME_STORAGE_KEY);
    if (raw === "light" || raw === "dark" || raw === "system") return raw;
  } catch {
    /* private mode / blocked storage */
  }
  return "system";
}

let preference: ThemePreference = readStored();
let systemDark: boolean = mediaQuery()?.matches ?? false;
let mqAttached = false;

function resolve(pref: ThemePreference, sysDark: boolean): ResolvedTheme {
  return pref === "system" ? (sysDark ? "dark" : "light") : pref;
}

function applyDom(resolved: ResolvedTheme) {
  if (typeof document === "undefined") return;
  const root = document.documentElement;
  root.dataset.theme = resolved;
  root.style.colorScheme = resolved;
  const bg = resolved === "dark" ? "#11100e" : "#fdfcfa";
  const metas = document.querySelectorAll<HTMLMetaElement>('meta[name="theme-color"]');
  if (metas.length === 1 && !metas[0].media) {
    metas[0].content = bg;
  } else {
    metas.forEach((m) => {
      if (!m.media) m.content = bg;
    });
  }
}

function emit() {
  applyDom(resolve(preference, systemDark));
  listeners.forEach((fn) => fn());
}

function attachMedia() {
  if (mqAttached) return;
  const mq = mediaQuery();
  if (!mq) return;
  mqAttached = true;
  systemDark = mq.matches;
  mq.addEventListener("change", (e) => {
    systemDark = e.matches;
    if (preference === "system") emit();
  });
}

// Sync initial state on module load so CSS and JS agree immediately.
attachMedia();
applyDom(resolve(preference, systemDark));

export function getThemePreference(): ThemePreference {
  return preference;
}

export function resolvedTheme(): ResolvedTheme {
  attachMedia();
  return resolve(preference, systemDark);
}

export function isDark(): boolean {
  return resolvedTheme() === "dark";
}

export function setThemePreference(next: ThemePreference) {
  if (next === preference) {
    applyDom(resolve(preference, systemDark));
    return;
  }
  preference = next;
  try {
    if (next === "system") window.localStorage.removeItem(THEME_STORAGE_KEY);
    else window.localStorage.setItem(THEME_STORAGE_KEY, next);
  } catch {
    /* ignore storage failures */
  }
  emit();
}

export function cycleTheme(): ThemePreference {
  const next = ORDER[(ORDER.indexOf(preference) + 1) % ORDER.length];
  setThemePreference(next);
  return next;
}

export function subscribeTheme(listener: () => void): () => void {
  attachMedia();
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function useDark(): boolean {
  return useSyncExternalStore(subscribeTheme, isDark, () => false);
}

export function useTheme(): {
  preference: ThemePreference;
  resolved: ResolvedTheme;
  dark: boolean;
  set: (next: ThemePreference) => void;
  cycle: () => ThemePreference;
} {
  const pref = useSyncExternalStore<ThemePreference>(subscribeTheme, getThemePreference, () => "system");
  const dark = useDark();
  return {
    preference: pref,
    resolved: dark ? "dark" : "light",
    dark,
    set: setThemePreference,
    cycle: cycleTheme,
  };
}

/** For unit tests: reload state from storage & matchMedia. */
export function resetThemeForTest() {
  preference = readStored();
  systemDark = mediaQuery()?.matches ?? false;
  applyDom(resolve(preference, systemDark));
}
