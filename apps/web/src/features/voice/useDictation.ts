// Dictation into one text field: start, stop, cancel, and the text put in where the cursor was.
//
// Semi-live (the default, `prefs.live`): while the microphone records, `LiveDictation` (`live.ts`) cuts the audio at
// every pause and sends each piece to the engine at once; its text goes in at the cursor as it comes, in the order it
// was spoken, while the recording goes on. Stop sends the last piece and ends when every piece is in; Escape drops
// whatever is not in yet. The browser's own recognition shows its interim guesses in the field the same way and
// replaces them with the final text. With `live` off nothing goes in until stop (the whole recording, once).
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";
import { api, errorMessage } from "../../api/client";
import { notify } from "../../store/app";
import { encodeWav, silent } from "./audio";
import { browserSpeechAvailable, startBrowserSpeech, type Heard, type Listening } from "./browserSpeech";
import { microphoneAvailable, startCapture, type Capture } from "./capture";
import { useHubVoice } from "./hub";
import { fitCase, LiveDictation, tail } from "./live";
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

type Session = {
  capture?: Capture;
  listening?: Listening;
  live?: LiveDictation;
  /** The browser's guesses are put in the field as they come (and replaced by the final text). */
  showsInterim?: boolean;
  /** Where the cursor was, and after each piece that went in. */
  selection: [number, number];
  timer?: ReturnType<typeof setTimeout>;
  /** The browser's guess that is in the field now. */
  interim?: { start: number; text: string };
  /** A failure has been shown; the next ones are not. */
  failed?: boolean;
};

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
  /** Pieces that are cut and not in the field yet (live dictation). */
  const [pending, setPending] = useState(0);
  const latest = useRef({ value, onValue, prefs, language: hub?.language ?? null });
  latest.current = { value, onValue, prefs, language: hub?.language ?? null };
  const session = useRef<Session | null>(null);
  const phase = useRef<Phase>(state);
  const go = (p: Phase) => {
    phase.current = p;
    setState(p);
  };

  // Text goes in a few times a second while talking, and React has not always shown the last one yet: until it has, the
  // value and cursor are ours.
  const ours = useRef<{ value: string; caret: number } | null>(null);
  const caretTo = useRef<{ value: string; caret: number } | null>(null);
  const forget = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useLayoutEffect(() => {
    if (ours.current && value === ours.current.value) ours.current = null;
    const want = caretTo.current;
    const el = field.current;
    if (want && el && value === want.value) {
      caretTo.current = null;
      el.focus();
      el.setSelectionRange(want.caret, want.caret);
    }
  }, [value, field]);

  const current = () => ours.current?.value ?? latest.current.value;
  /** The selection to put text in: ours right after an insertion, the field's if it has the focus, else where it was. */
  const cursor = (): [number, number] => {
    if (ours.current) return [ours.current.caret, ours.current.caret];
    const el = field.current;
    const v = latest.current.value;
    if (el && document.activeElement === el) return [el.selectionStart, el.selectionEnd];
    return session.current?.selection ?? [v.length, v.length];
  };
  const commit = (next: string, caret: number) => {
    ours.current = { value: next, caret };
    caretTo.current = { value: next, caret };
    if (session.current) session.current.selection = [caret, caret];
    clearTimeout(forget.current);
    forget.current = setTimeout(() => (ours.current = null), 500);
    latest.current.onValue(next);
  };

  /** Puts finished text in at the cursor. */
  const put = useCallback((text: string) => {
    const v = current();
    const [a, b] = cursor();
    const next = insertText(v, a, b, fitCase(v.slice(0, Math.min(a, v.length)), text));
    if (next.value !== v) commit(next.value, next.caret);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  /** The browser's guess at what is being said: in the field where the last guess was, until the final text replaces it. */
  const guess = useCallback((text: string, final: boolean) => {
    const s = session.current;
    if (!s) return;
    let v = current();
    let [a, b] = cursor();
    const old = s.interim;
    s.interim = undefined;
    if (old && v.slice(old.start, old.start + old.text.length) === old.text) {
      v = v.slice(0, old.start) + v.slice(old.start + old.text.length);
      a = b = old.start;
    } else if (!text.trim()) return;
    if (!text.trim()) {
      commit(v, a);
      return;
    }
    const next = insertText(v, a, b, fitCase(v.slice(0, Math.min(a, v.length)), text));
    const length = next.value.length - (v.length - (b - a));
    if (!final) s.interim = { start: a, text: next.value.slice(a, a + length) };
    commit(next.value, next.caret);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const cancel = useCallback((leaving = false) => {
    const s = session.current;
    session.current = null;
    if (s?.timer) clearTimeout(s.timer);
    s?.capture?.cancel();
    s?.listening?.cancel();
    s?.live?.cancel();
    // A guess is not text yet: Escape takes it back.
    if (s?.interim && !leaving) {
      const v = current();
      const old = s.interim;
      if (v.slice(old.start, old.start + old.text.length) === old.text) {
        commit(v.slice(0, old.start) + v.slice(old.start + old.text.length), old.start);
      }
    }
    setPending(0);
    go({ phase: "idle" });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const stop = useCallback(async () => {
    const s = session.current;
    const p = phase.current;
    if (!s || p.phase !== "recording") return;
    if (s.timer) clearTimeout(s.timer);
    go({ phase: "transcribing", engine: p.engine });
    const { prefs, language } = latest.current;
    try {
      if (s.listening) {
        const text = await s.listening.stop();
        if (session.current === s && !s.showsInterim && text) put(text);
      } else if (s.live) {
        s.capture?.stop();
        await s.live.finish();
        if (session.current === s && s.live.pieces === 0 && !s.failed) notify("info", "Nothing was heard");
      } else if (s.capture) {
        const samples = s.capture.stop();
        let text = "";
        if (silent(samples)) {
          notify("info", "Nothing was heard");
        } else if (p.engine === "cloud") {
          text = (await api.transcribe(encodeWav(samples), language)).text;
        } else {
          text = await transcribeLocal(prefs.model, samples, language);
        }
        if (session.current === s && text) put(text);
      }
    } catch (e) {
      if (session.current === s) notify("error", `Dictation failed: ${errorMessage(e)}`);
    } finally {
      if (session.current === s) {
        session.current = null;
        setPending(0);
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
    const s: Session = { selection };
    session.current = s;
    go({ phase: "starting", engine });
    const { prefs, language } = latest.current;
    try {
      if (engine === "browser") {
        s.showsInterim = prefs.live;
        s.listening = startBrowserSpeech(
          language,
          prefs.live
            ? (heard: Heard) => {
                if (session.current !== s) return;
                if (heard.final) guess(heard.final, true);
                guess(heard.interim, false);
              }
            : undefined,
        );
      } else if (prefs.live) {
        s.live = new LiveDictation({
          context: tail(v.slice(0, selection[0]), 300),
          // The Hub's provider takes several pieces at once; the local model is one CPU thread.
          concurrency: engine === "cloud" ? 3 : 1,
          transcribe: async (audio, prompt) =>
            engine === "cloud" ? (await api.transcribe(encodeWav(audio), language, prompt)).text : transcribeLocal(prefs.model, audio, language),
          onText: (text) => {
            if (session.current === s) put(text);
          },
          onPending: (n) => {
            if (session.current === s) setPending(n);
          },
          onError: (e) => {
            if (session.current !== s || s.failed) return;
            s.failed = true;
            notify("error", `Dictation failed: ${errorMessage(e)}`);
          },
        });
        s.capture = await startCapture((pcm) => s.live?.push(pcm));
      } else {
        s.capture = await startCapture();
      }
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
      s.live?.cancel();
      return;
    }
    s.timer = setTimeout(() => void stop(), MAX_MS);
    go({ phase: "recording", engine, since: Date.now() });
  }, [choice, field, stop, put, guess]);

  const toggle = useCallback(() => {
    if (phase.current.phase === "idle") void start();
    else if (phase.current.phase === "recording") void stop();
    else if (phase.current.phase === "starting") cancel();
  }, [start, stop, cancel]);

  // Leaving the page drops a recording.
  useEffect(() => () => cancel(true), [cancel]);

  const level = useCallback(() => session.current?.capture?.level() ?? 0, []);

  return { state, choice, pending, start, stop, cancel, toggle, level };
}
