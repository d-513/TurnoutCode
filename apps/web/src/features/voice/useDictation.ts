// Dictation into one text field: start, stop, cancel, and the text put in where the cursor was.
import { useCallback, useEffect, useRef, useState, type RefObject } from "react";
import { api, errorMessage } from "../../api/client";
import { notify } from "../../store/app";
import { encodeWav, silent } from "./audio";
import { browserSpeechAvailable, startBrowserSpeech, type Listening } from "./browserSpeech";
import { microphoneAvailable, startCapture, type Capture } from "./capture";
import { useHubVoice } from "./hub";
import { checkModel, localSupported, transcribeLocal, useModelState } from "./local";
import { useVoicePrefs } from "./prefs";
import { chooseEngine, insertText, type Choice, type Engine } from "./select";

/** Recordings end by themselves after this (a WAV of it is well under the Hub's 25 MB). */
const MAX_MS = 10 * 60_000;

export type Phase =
  | { phase: "idle" }
  | { phase: "starting"; engine: Engine }
  | { phase: "recording"; engine: Engine; since: number }
  | { phase: "transcribing"; engine: Engine };

export function useVoiceChoice(): Choice {
  const prefs = useVoicePrefs();
  const hub = useHubVoice();
  const model = useModelState(prefs.model);
  useEffect(() => {
    if (prefs.mode !== "cloud") void checkModel(prefs.model);
  }, [prefs.mode, prefs.model]);
  return chooseEngine(prefs.mode, {
    hubReady: hub ? hub.ready : null,
    localSupported: localSupported(),
    localReady: model.state === "ready",
    browserSpeech: browserSpeechAvailable(),
    microphone: microphoneAvailable() && window.isSecureContext,
  });
}

export function useDictation({
  field,
  value,
  onValue,
}: {
  field: RefObject<HTMLTextAreaElement | null>;
  value: string;
  onValue: (value: string) => void;
}) {
  const prefs = useVoicePrefs();
  const hub = useHubVoice();
  const choice = useVoiceChoice();
  const [state, setState] = useState<Phase>({ phase: "idle" });
  const latest = useRef({ value, onValue, prefs, language: hub?.language ?? null });
  latest.current = { value, onValue, prefs, language: hub?.language ?? null };
  const session = useRef<{ capture?: Capture; listening?: Listening; selection: [number, number]; timer?: ReturnType<typeof setTimeout> } | null>(null);
  const phase = useRef<Phase>(state);
  const go = (p: Phase) => {
    phase.current = p;
    setState(p);
  };

  const put = useCallback(
    (text: string) => {
      const el = field.current;
      const { value: v, onValue: set } = latest.current;
      const s = session.current?.selection ?? [v.length, v.length];
      const [a, b] = el && document.activeElement === el ? [el.selectionStart, el.selectionEnd] : s;
      const next = insertText(v, a, b, text);
      set(next.value);
      requestAnimationFrame(() => {
        if (!el) return;
        el.focus();
        el.setSelectionRange(next.caret, next.caret);
      });
    },
    [field],
  );

  const cancel = useCallback(() => {
    const s = session.current;
    session.current = null;
    if (s?.timer) clearTimeout(s.timer);
    s?.capture?.cancel();
    s?.listening?.cancel();
    go({ phase: "idle" });
  }, []);

  const stop = useCallback(async () => {
    const s = session.current;
    const p = phase.current;
    if (!s || p.phase !== "recording") return;
    if (s.timer) clearTimeout(s.timer);
    go({ phase: "transcribing", engine: p.engine });
    const { prefs, language } = latest.current;
    try {
      let text = "";
      if (s.listening) text = await s.listening.stop();
      else if (s.capture) {
        const samples = s.capture.stop();
        if (silent(samples)) {
          notify("info", "Nothing was heard");
        } else if (p.engine === "cloud") {
          text = (await api.transcribe(encodeWav(samples), language)).text;
        } else {
          text = await transcribeLocal(prefs.model, samples, language);
        }
      }
      if (session.current === s && text) put(text);
    } catch (e) {
      if (session.current === s) notify("error", `Dictation failed: ${errorMessage(e)}`);
    } finally {
      if (session.current === s) {
        session.current = null;
        go({ phase: "idle" });
      }
    }
  }, [put]);

  const start = useCallback(async () => {
    if (phase.current.phase !== "idle") return;
    if (choice.engine === null) {
      notify("warn", choice.why);
      return;
    }
    const engine = choice.engine;
    const el = field.current;
    const v = latest.current.value;
    // Where the cursor is; at the end when the field doesn't have it.
    const selection: [number, number] = el && document.activeElement === el ? [el.selectionStart, el.selectionEnd] : [v.length, v.length];
    const s: NonNullable<typeof session.current> = { selection };
    session.current = s;
    go({ phase: "starting", engine });
    try {
      if (engine === "browser") s.listening = startBrowserSpeech(latest.current.language);
      else s.capture = await startCapture();
    } catch (e) {
      if (session.current === s) {
        session.current = null;
        go({ phase: "idle" });
        const denied = e instanceof DOMException && (e.name === "NotAllowedError" || e.name === "SecurityError");
        notify("error", denied ? "The microphone was not allowed" : `The microphone can't be used: ${errorMessage(e)}`);
      }
      return;
    }
    if (session.current !== s) {
      // Cancelled while the microphone was being asked for.
      s.capture?.cancel();
      s.listening?.cancel();
      return;
    }
    s.timer = setTimeout(() => void stop(), MAX_MS);
    go({ phase: "recording", engine, since: Date.now() });
  }, [choice, field, stop]);

  const toggle = useCallback(() => {
    if (phase.current.phase === "idle") void start();
    else if (phase.current.phase === "recording") void stop();
    else if (phase.current.phase === "starting") cancel();
  }, [start, stop, cancel]);

  // Leaving the page drops a recording.
  useEffect(() => cancel, [cancel]);

  const level = useCallback(() => session.current?.capture?.level() ?? 0, []);

  return { state, choice, start, stop, cancel, toggle, level };
}
