// The microphone as plain samples (Web Audio), not MediaRecorder: every engine wants 16 kHz PCM, and MediaRecorder's
// containers differ between WebKitGTK, WKWebView and Chrome.
import { concat, downsample, level, RATE } from "./audio";

export type Capture = {
  /** 0..1, the latest loudness. */
  level: () => number;
  /** Ends the recording: 16 kHz mono samples. */
  stop: () => Float32Array;
  cancel: () => void;
};

export function microphoneAvailable(): boolean {
  return typeof navigator !== "undefined" && !!navigator.mediaDevices?.getUserMedia && typeof AudioContext === "function";
}

export async function startCapture(): Promise<Capture> {
  const stream = await navigator.mediaDevices.getUserMedia({
    audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true },
  });
  const ctx = new AudioContext();
  await ctx.resume().catch(() => {});
  const source = ctx.createMediaStreamSource(stream);
  // ScriptProcessor is deprecated but everywhere, and needs no module of its own like an AudioWorklet.
  const node = ctx.createScriptProcessor(4096, 1, 1);
  const chunks: Float32Array[] = [];
  let last = 0;
  node.onaudioprocess = (e) => {
    const data = new Float32Array(e.inputBuffer.getChannelData(0));
    chunks.push(data);
    last = level(data);
  };
  source.connect(node);
  // Some engines only run a processor that is connected to the output; it writes silence.
  node.connect(ctx.destination);
  const close = () => {
    node.onaudioprocess = null;
    source.disconnect();
    node.disconnect();
    stream.getTracks().forEach((t) => t.stop());
    void ctx.close().catch(() => {});
  };
  return {
    level: () => last,
    stop: () => {
      close();
      return downsample(concat(chunks), ctx.sampleRate, RATE);
    },
    cancel: close,
  };
}
