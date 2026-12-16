// The Hub's voice settings, loaded once per page and shared by every mic button and Settings → Voice.
import { useEffect, useSyncExternalStore } from "react";
import type { VoiceSettings } from "../../bindings";
import { api } from "../../api/client";

let settings: VoiceSettings | null = null;
let loading: Promise<VoiceSettings | null> | null = null;
const listeners = new Set<() => void>();

export function setHubVoice(v: VoiceSettings | null) {
  settings = v;
  listeners.forEach((l) => l());
}

/** Loads the settings if nobody has yet; a failure leaves them unknown and is tried again next time. */
export function loadHubVoice(fresh = false): Promise<VoiceSettings | null> {
  if (loading && !fresh) return loading;
  loading = api.getVoice().then(
    (v) => {
      setHubVoice(v);
      return v;
    },
    () => {
      loading = null;
      return null;
    },
  );
  return loading;
}

export function hubVoice(): VoiceSettings | null {
  return settings;
}

export function useHubVoice(): VoiceSettings | null {
  const v = useSyncExternalStore(
    (l) => {
      listeners.add(l);
      return () => listeners.delete(l);
    },
    () => settings,
  );
  useEffect(() => {
    void loadHubVoice();
  }, []);
  return v;
}

/** Tests. */
export function resetHubVoice() {
  settings = null;
  loading = null;
}
