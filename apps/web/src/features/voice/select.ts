// Which way this device turns speech into text. Pure, tested (`select.test.ts`).
//
// The Hub has at most one cloud provider for every device (Settings → Voice, `GET /voice`). Each device follows it
// by default, or chooses for itself (`prefs.ts`, localStorage):
//  * hub:   the Hub's cloud provider if it is ready, else the local model if downloaded, else the browser's own
//           speech recognition (Chrome, Safari), else nothing.
//  * cloud: only the Hub's provider.
//  * local: only the local model; nothing leaves the device.
// Seam for more engines (Apple Speech on macOS 26 through the desktop app, say): add one to `Engine` and decide here.

export type VoiceMode = "hub" | "cloud" | "local";
export type Engine = "cloud" | "local" | "browser";

export type Abilities = {
  /** The Hub has a provider with a key. Null: not known (yet, or the Hub is away). */
  hubReady: boolean | null;
  /** This page can run the local model (WebAssembly, workers, Cache Storage). */
  localSupported: boolean;
  /** The chosen local model is downloaded. */
  localReady: boolean;
  /** The browser has its own speech recognition (Web Speech API). */
  browserSpeech: boolean;
  /** A microphone can be asked for (secure context with getUserMedia). */
  microphone: boolean;
};

export type Choice = { engine: Engine; note?: string } | { engine: null; why: string };

export const SETUP_HINT = "Set up voice in Settings → Voice";

export function chooseEngine(mode: VoiceMode, a: Abilities): Choice {
  const mic = a.microphone ? null : "This page can't use a microphone (it needs https or localhost)";
  if (mode === "cloud") {
    if (mic) return { engine: null, why: mic };
    return a.hubReady ? { engine: "cloud" } : { engine: null, why: "The Hub has no voice provider. Add one in Settings → Voice, or choose Local" };
  }
  if (mode === "local") {
    if (mic) return { engine: null, why: mic };
    if (!a.localSupported) return { engine: null, why: "This browser can't run the local model" };
    return a.localReady ? { engine: "local" } : { engine: null, why: "Download the local model in Settings → Voice" };
  }
  if (!mic && a.hubReady) return { engine: "cloud" };
  if (!mic && a.localSupported && a.localReady) return { engine: "local" };
  // The browser's recognition listens by itself, so it works without our microphone path too.
  if (a.browserSpeech) return { engine: "browser", note: "Using the browser's speech recognition" };
  return { engine: null, why: mic ?? SETUP_HINT };
}

/** Puts dictated text into `value` in place of `start..end`, with a space on either side where words would touch. */
export function insertText(value: string, start: number, end: number, text: string): { value: string; caret: number } {
  const t = text.trim();
  if (!t) return { value, caret: end };
  const s = Math.max(0, Math.min(start, value.length));
  const e = Math.max(s, Math.min(end, value.length));
  const before = value.slice(0, s);
  const after = value.slice(e);
  const lead = before && !/\s$/.test(before) ? " " : "";
  const trail = after && !/^[\s.,;:!?)]/.test(after) ? " " : "";
  const inserted = lead + t + trail;
  return { value: before + inserted + after, caret: s + lead.length + t.length };
}

/** `m:ss` of a recording. */
export function clock(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}
