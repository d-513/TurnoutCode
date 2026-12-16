import { useRef, useState } from "react";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { VoiceSettings } from "../../bindings";
import { api } from "../../api/client";
import { resetHubVoice } from "./hub";
import { MicButton } from "./MicButton";
import { setVoicePrefs } from "./prefs";
import { join, room, talk } from "./synthetic";

// The microphone: `mic.feed` plays 16 kHz samples into whoever listens (live dictation), `stop()` is the whole recording.
const mic = vi.hoisted(() => ({ feed: (_: Float32Array) => {}, cancelled: 0 }));
vi.mock("./capture", () => ({
  microphoneAvailable: () => true,
  startCapture: async (onSamples?: (s: Float32Array) => void) => {
    mic.feed = (s) => onSamples?.(s);
    return { level: () => 0.5, stop: () => (onSamples ? new Float32Array(0) : new Float32Array([0, 0.3, -0.3])), cancel: () => mic.cancelled++ };
  },
}));

const hub = (ready: boolean): VoiceSettings => ({
  provider: ready ? "openai" : null,
  model: ready ? "gpt-4o-mini-transcribe" : "",
  language: null,
  key_set: ready,
  ready,
  providers: [],
});

function Bar() {
  const field = useRef<HTMLTextAreaElement>(null);
  const [text, setText] = useState("Please ");
  return (
    <>
      <textarea aria-label="Prompt" ref={field} value={text} onChange={(e) => setText(e.target.value)} />
      <MicButton field={field} value={text} onValue={setText} />
    </>
  );
}

const field = () => screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Prompt" });

async function press(name: string | RegExp) {
  const b = await screen.findByRole("button", { name });
  await act(async () => {
    fireEvent.pointerDown(b, { button: 0 });
    fireEvent.pointerUp(b);
    fireEvent.click(b, { detail: 1 });
  });
}

beforeEach(() => {
  localStorage.clear();
  mic.cancelled = 0;
  resetHubVoice();
  Object.defineProperty(window, "isSecureContext", { value: true, configurable: true });
});
afterEach(() => resetHubVoice());

describe("MicButton", () => {
  it("with live insertion off, sends the whole recording at the stop", async () => {
    setVoicePrefs({ live: false });
    vi.spyOn(api, "getVoice").mockResolvedValue(hub(true));
    const transcribe = vi.spyOn(api, "transcribe").mockResolvedValue({ text: "fix the login", provider: "openai", model: "m" });
    render(<Bar />);
    const mic = await screen.findByRole("button", { name: /Dictate \(/ });
    await act(async () => {
      fireEvent.pointerDown(mic, { button: 0 });
      fireEvent.pointerUp(mic);
      fireEvent.click(mic, { detail: 1 });
    });
    await screen.findByRole("status", { name: "Recording" });
    const stop = screen.getByRole("button", { name: "Stop dictating" });
    await act(async () => {
      fireEvent.pointerDown(stop, { button: 0 });
      fireEvent.pointerUp(stop);
      fireEvent.click(stop, { detail: 1 });
    });
    await waitFor(() => expect(screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Prompt" }).value).toBe("Please fix the login"));
    expect(transcribe).toHaveBeenCalledOnce();
    const [audio] = transcribe.mock.calls[0];
    expect((audio as Blob).type).toBe("audio/wav");
  });

  it("puts text in at every pause while it records, in order, and finishes at the stop", async () => {
    vi.spyOn(api, "getVoice").mockResolvedValue(hub(true));
    const answers: ((text: string) => void)[] = [];
    const transcribe = vi
      .spyOn(api, "transcribe")
      .mockImplementation(() => new Promise((res) => answers.push((text) => res({ text, provider: "openai", model: "m" }))));
    render(<Bar />);
    await press(/Dictate \(/);
    await screen.findByRole("status", { name: "Recording" });

    await act(async () => mic.feed(join(room(300), talk(1200), room(900))));
    await waitFor(() => expect(transcribe).toHaveBeenCalledTimes(1));
    expect(transcribe.mock.calls[0][2]).toBe("Please");
    await act(async () => answers[0]("fix the login"));
    // In the field while the recording goes on.
    await waitFor(() => expect(field().value).toBe("Please fix the login"));
    expect(screen.getByRole("status", { name: "Recording" })).toBeTruthy();

    await act(async () => mic.feed(join(talk(900, 0.15), room(900))));
    await waitFor(() => expect(transcribe).toHaveBeenCalledTimes(2));
    expect(transcribe.mock.calls[1][2]).toBe("Please fix the login");

    // The last piece is still being said when the stop comes; it goes out at once.
    await act(async () => mic.feed(talk(800)));
    await press("Stop dictating");
    await waitFor(() => expect(transcribe).toHaveBeenCalledTimes(3));
    // Answers the wrong way round: the third waits for the second.
    await act(async () => answers[2]("and add a test."));
    expect(field().value).toBe("Please fix the login");
    await act(async () => answers[1]("then ship it."));
    await waitFor(() => expect(field().value).toBe("Please fix the login then ship it. And add a test."));
    await screen.findByRole("button", { name: /Dictate \(/ });
  });

  it("Escape drops what is not in yet and keeps what is", async () => {
    vi.spyOn(api, "getVoice").mockResolvedValue(hub(true));
    const answers: ((text: string) => void)[] = [];
    vi.spyOn(api, "transcribe").mockImplementation(() => new Promise((res) => answers.push((text) => res({ text, provider: "openai", model: "m" }))));
    render(<Bar />);
    await press(/Dictate \(/);
    await screen.findByRole("status", { name: "Recording" });
    await act(async () => mic.feed(join(room(300), talk(1000), room(900))));
    await waitFor(() => expect(answers).toHaveLength(1));
    await act(async () => answers[0]("first"));
    await waitFor(() => expect(field().value).toBe("Please first"));
    await act(async () => mic.feed(join(talk(1000), room(900))));
    await waitFor(() => expect(answers).toHaveLength(2));
    fireEvent.keyDown(field(), { key: "Escape" });
    await screen.findByRole("button", { name: /Dictate \(/ });
    await act(async () => answers[1]("never"));
    expect(field().value).toBe("Please first");
    expect(mic.cancelled).toBe(1);
  });

  it("hold to talk: letting go stops, and the click after the release doesn't start it again", async () => {
    setVoicePrefs({ live: false });
    vi.spyOn(api, "getVoice").mockResolvedValue(hub(true));
    const transcribe = vi.spyOn(api, "transcribe").mockResolvedValue({ text: "held", provider: "openai", model: "m" });
    let now = 1_000_000;
    const clock = vi.spyOn(Date, "now").mockImplementation(() => now);
    render(<Bar />);
    const mic = await screen.findByRole("button", { name: /Dictate \(/ });
    await act(async () => {
      fireEvent.pointerDown(mic, { button: 0 });
    });
    await screen.findByRole("status", { name: "Recording" });
    now += 900;
    await act(async () => {
      fireEvent.pointerUp(mic);
      fireEvent.click(mic, { detail: 1 });
    });
    await waitFor(() => expect(field().value).toBe("Please held"));
    expect(transcribe).toHaveBeenCalledOnce();
    expect(screen.queryByRole("status", { name: "Recording" })).toBeNull();
    clock.mockRestore();
  });

  it("a hold let go off the button still stops", async () => {
    setVoicePrefs({ live: false });
    vi.spyOn(api, "getVoice").mockResolvedValue(hub(true));
    vi.spyOn(api, "transcribe").mockResolvedValue({ text: "outside", provider: "openai", model: "m" });
    let now = 1_000_000;
    const clock = vi.spyOn(Date, "now").mockImplementation(() => now);
    render(<Bar />);
    const mic = await screen.findByRole("button", { name: /Dictate \(/ });
    await act(async () => {
      fireEvent.pointerDown(mic, { button: 0 });
    });
    await screen.findByRole("status", { name: "Recording" });
    now += 900;
    // The pointer left (touch scroll, or the mouse slid away): the browser cancels the press.
    await act(async () => {
      fireEvent.pointerCancel(mic);
    });
    await waitFor(() => expect(field().value).toBe("Please outside"));
    clock.mockRestore();
  });

  it("sends nothing for a recording of silence", async () => {
    vi.spyOn(api, "getVoice").mockResolvedValue(hub(true));
    const transcribe = vi.spyOn(api, "transcribe");
    render(<Bar />);
    await press(/Dictate \(/);
    await screen.findByRole("status", { name: "Recording" });
    await act(async () => mic.feed(room(4000)));
    await press("Stop dictating");
    await screen.findByRole("button", { name: /Dictate \(/ });
    expect(transcribe).not.toHaveBeenCalled();
    expect(field().value).toBe("Please ");
  });

  describe("the browser's own recognition", () => {
    type Result = { transcript: string; final: boolean };
    let recognition: { start: () => void; stop: () => void; abort: () => void; emit: (from: number, results: Result[]) => void; interimResults: boolean } | null;

    beforeEach(() => {
      recognition = null;
      class Fake {
        lang = "";
        continuous = false;
        interimResults = false;
        onresult: ((e: unknown) => void) | null = null;
        onerror = null;
        onend: (() => void) | null = null;
        constructor() {
          // eslint-disable-next-line @typescript-eslint/no-this-alias
          recognition = this as never;
        }
        start() {}
        stop() {
          this.onend?.();
        }
        abort() {}
        emit(from: number, results: Result[]) {
          const list = results.map((r) => Object.assign([{ transcript: r.transcript }], { isFinal: r.final }));
          this.onresult?.({ resultIndex: from, results: list });
        }
      }
      (window as unknown as { SpeechRecognition: unknown }).SpeechRecognition = Fake;
    });
    afterEach(() => {
      delete (window as unknown as { SpeechRecognition?: unknown }).SpeechRecognition;
    });

    it("shows what it hears as it is said and puts the final text in its place", async () => {
      vi.spyOn(api, "getVoice").mockResolvedValue(hub(false));
      render(<Bar />);
      await press(/Dictate \(/);
      await screen.findByRole("status", { name: "Recording" });
      expect(recognition!.interimResults).toBe(true);
      await act(async () => recognition!.emit(0, [{ transcript: "fix the", final: false }]));
      expect(field().value).toBe("Please fix the");
      await act(async () => recognition!.emit(0, [{ transcript: "fix the log in", final: false }]));
      expect(field().value).toBe("Please fix the log in");
      await act(async () => recognition!.emit(0, [{ transcript: "fix the login", final: true }]));
      expect(field().value).toBe("Please fix the login");
      // The next sentence goes after it.
      await act(async () =>
        recognition!.emit(1, [
          { transcript: "fix the login", final: true },
          { transcript: "then add", final: false },
        ]),
      );
      expect(field().value).toBe("Please fix the login then add");
      await press("Stop dictating");
      await screen.findByRole("button", { name: /Dictate \(/ });
      // What was guessed when it stopped stays.
      expect(field().value).toBe("Please fix the login then add");
    });

    it("Escape takes a guess back", async () => {
      vi.spyOn(api, "getVoice").mockResolvedValue(hub(false));
      render(<Bar />);
      await press(/Dictate \(/);
      await screen.findByRole("status", { name: "Recording" });
      await act(async () => recognition!.emit(0, [{ transcript: "fix the login", final: true }]));
      await act(async () =>
        recognition!.emit(1, [
          { transcript: "fix the login", final: true },
          { transcript: "and then", final: false },
        ]),
      );
      expect(field().value).toBe("Please fix the login and then");
      fireEvent.keyDown(field(), { key: "Escape" });
      await waitFor(() => expect(field().value).toBe("Please fix the login"));
    });

    it("with live insertion off, waits for the stop", async () => {
      setVoicePrefs({ live: false });
      vi.spyOn(api, "getVoice").mockResolvedValue(hub(false));
      render(<Bar />);
      await press(/Dictate \(/);
      await screen.findByRole("status", { name: "Recording" });
      expect(recognition!.interimResults).toBe(false);
      await act(async () => recognition!.emit(0, [{ transcript: "fix the login", final: true }]));
      expect(field().value).toBe("Please ");
      await press("Stop dictating");
      await waitFor(() => expect(field().value).toBe("Please fix the login"));
    });
  });

  it("says what to set up when nothing can transcribe", async () => {
    vi.spyOn(api, "getVoice").mockResolvedValue(hub(false));
    render(<Bar />);
    await waitFor(() => expect(screen.getByRole("button", { name: /Set up voice/ })).toBeTruthy());
  });
});
