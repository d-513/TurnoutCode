// The browser's own speech recognition (Web Speech API: Chrome, Edge, Safari): the last fallback when the Hub has no
// provider and no local model is downloaded. Chrome sends the audio to Google; WebKitGTK has none.

type Recognition = {
  lang: string;
  continuous: boolean;
  interimResults: boolean;
  onresult: ((e: { resultIndex: number; results: ArrayLike<ArrayLike<{ transcript: string }> & { isFinal: boolean }> }) => void) | null;
  onerror: ((e: { error: string }) => void) | null;
  onend: (() => void) | null;
  start: () => void;
  stop: () => void;
  abort: () => void;
};

function ctor(): (new () => Recognition) | null {
  const w = window as unknown as { SpeechRecognition?: new () => Recognition; webkitSpeechRecognition?: new () => Recognition };
  return w.SpeechRecognition ?? w.webkitSpeechRecognition ?? null;
}

export function browserSpeechAvailable(): boolean {
  return typeof window !== "undefined" && !!ctor();
}

export type Listening = { stop: () => Promise<string>; cancel: () => void };

/** What the browser has heard since the last update: `final` is new text that will not change, `interim` is a guess at what is being said now. */
export type Heard = { final: string; interim: string };

/**
 * With `onHeard` the browser's interim results are on and every change is reported as it happens; `stop()` then ends
 * the listening and returns the final text all the same. Without, text is only returned by `stop()`.
 */
export function startBrowserSpeech(language: string | null, onHeard?: (heard: Heard) => void): Listening {
  const R = ctor();
  if (!R) throw new Error("This browser has no speech recognition");
  const r = new R();
  r.lang = language ?? navigator.language;
  r.continuous = true;
  r.interimResults = !!onHeard;
  const parts: string[] = [];
  let failed: string | null = null;
  let done: () => void = () => {};
  const ended = new Promise<void>((res) => (done = res));
  r.onresult = (e) => {
    let final = "";
    let interim = "";
    for (let i = e.resultIndex; i < e.results.length; i++) {
      const text = e.results[i][0].transcript;
      if (e.results[i].isFinal) {
        parts.push(text);
        final += text;
      } else interim += text;
    }
    onHeard?.({ final: final.trim(), interim: interim.trim() });
  };
  r.onerror = (e) => {
    if (e.error !== "no-speech" && e.error !== "aborted") failed = e.error === "not-allowed" ? "The microphone was not allowed" : `Speech recognition failed (${e.error})`;
  };
  r.onend = () => done();
  r.start();
  return {
    stop: async () => {
      r.stop();
      await ended;
      if (failed) throw new Error(failed);
      return parts.join(" ").trim();
    },
    cancel: () => r.abort(),
  };
}
