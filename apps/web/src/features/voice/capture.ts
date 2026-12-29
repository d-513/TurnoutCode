// The microphone as plain samples (Web Audio), not MediaRecorder: every engine wants 16 kHz PCM, and MediaRecorder's
// containers differ between WebKitGTK, WKWebView and Chrome.
import { concat, Downsampler, level } from "./audio";

export type Capture = {
  /** 0..1, the latest loudness. */
  level: () => number;
  /** Ends the recording: all of it as 16 kHz mono samples (empty when it was only streamed to `onSamples`). */
  stop: () => Float32Array;
  cancel: () => void;
};

function audioContextCtor(): typeof AudioContext | null {
  if (typeof window === "undefined") return typeof AudioContext === "function" ? AudioContext : null;
  const w = window as unknown as { AudioContext?: typeof AudioContext; webkitAudioContext?: typeof AudioContext };
  return w.AudioContext ?? w.webkitAudioContext ?? null;
}

export function microphoneAvailable(): boolean {
  return typeof navigator !== "undefined" && !!navigator.mediaDevices?.getUserMedia && !!audioContextCtor();
}

/**
 * `onSamples` gets the recording as it comes in (16 kHz mono), for live dictation; then it is not kept for `stop` (a
 * long recording would otherwise sit in memory twice).
 */
export async function startCapture(onSamples?: (samples: Float32Array) => void): Promise<Capture> {
  const Ctx = audioContextCtor();
  if (!Ctx) throw new Error("Web Audio is not available in this browser");
  // Create and unlock AudioContext synchronously inside the user gesture BEFORE awaiting getUserMedia:
  // on iOS Safari the gesture expires while waiting for the mic permission prompt, leaving a late AudioContext suspended.
  const ctx = new Ctx();
  void ctx.resume().catch(() => {});
  let stream: MediaStream;
  try {
    stream = await navigator.mediaDevices.getUserMedia({
      audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true },
    });
  } catch (err) {
    void ctx.close().catch(() => {});
    throw err;
  }
  await ctx.resume().catch(() => {});
  const source = ctx.createMediaStreamSource(stream);
  // ScriptProcessor is deprecated but everywhere, and needs no module of its own like an AudioWorklet.
  const node = ctx.createScriptProcessor(4096, 1, 1);
  const chunks: Float32Array[] = [];
  const down = new Downsampler(ctx.sampleRate);
  let last = 0;
  node.onaudioprocess = (e) => {
    const data = new Float32Array(e.inputBuffer.getChannelData(0));
    last = level(data);
    const pcm = down.push(data);
    if (onSamples) onSamples(pcm);
    else chunks.push(pcm);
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
      return concat(chunks);
    },
    cancel: close,
  };
}
