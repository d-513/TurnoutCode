import { useRef, useState } from "react";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { VoiceSettings } from "../../bindings";
import { api } from "../../api/client";
import { resetHubVoice } from "./hub";
import { MicButton } from "./MicButton";

vi.mock("./capture", () => ({
  microphoneAvailable: () => true,
  startCapture: async () => ({ level: () => 0.5, stop: () => new Float32Array([0, 0.3, -0.3]), cancel: () => {} }),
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

beforeEach(() => {
  resetHubVoice();
  Object.defineProperty(window, "isSecureContext", { value: true, configurable: true });
});
afterEach(() => resetHubVoice());

describe("MicButton", () => {
  it("records, sends the audio through the Hub and puts the text in", async () => {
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

  it("says what to set up when nothing can transcribe", async () => {
    vi.spyOn(api, "getVoice").mockResolvedValue(hub(false));
    render(<Bar />);
    await waitFor(() => expect(screen.getByRole("button", { name: /Set up voice/ })).toBeTruthy());
  });
});
