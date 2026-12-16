// This device's voice choice (localStorage `turnout.voice.v1`): follow the Hub, cloud or local, which local model, and
// whether text goes in while you talk (`live`) or when you stop.
import { useSyncExternalStore } from "react";
import type { VoiceMode } from "./select";
import { DEFAULT_MODEL, LOCAL_MODELS, type LocalModelId } from "./models";

export type VoicePrefs = { mode: VoiceMode; model: LocalModelId; live: boolean };

const KEY = "turnout.voice.v1";
const DEFAULTS: VoicePrefs = { mode: "hub", model: DEFAULT_MODEL, live: true };
const listeners = new Set<() => void>();
let cached: { raw: string | null; prefs: VoicePrefs } | null = null;

function read(): VoicePrefs {
  let raw: string | null = null;
  try {
    raw = localStorage.getItem(KEY);
  } catch {
    // Storage blocked: defaults.
  }
  if (cached && cached.raw === raw) return cached.prefs;
  let prefs = DEFAULTS;
  try {
    const p = raw ? (JSON.parse(raw) as Partial<VoicePrefs>) : {};
    prefs = {
      mode: p.mode === "cloud" || p.mode === "local" ? p.mode : "hub",
      model: LOCAL_MODELS.some((m) => m.id === p.model) ? (p.model as LocalModelId) : DEFAULT_MODEL,
      live: p.live !== false,
    };
  } catch {
    // Unreadable: defaults.
  }
  cached = { raw, prefs };
  return prefs;
}

export function voicePrefs(): VoicePrefs {
  return read();
}

export function setVoicePrefs(patch: Partial<VoicePrefs>) {
  try {
    localStorage.setItem(KEY, JSON.stringify({ ...read(), ...patch }));
  } catch {
    // Not kept, but nothing else breaks.
  }
  listeners.forEach((l) => l());
}

function subscribe(l: () => void) {
  listeners.add(l);
  const storage = (e: StorageEvent) => e.key === KEY && l();
  window.addEventListener("storage", storage);
  return () => {
    listeners.delete(l);
    window.removeEventListener("storage", storage);
  };
}

export function useVoicePrefs(): VoicePrefs {
  return useSyncExternalStore(subscribe, read, () => DEFAULTS);
}
