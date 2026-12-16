// Whisper in a worker (transformers.js on onnxruntime-web, WebAssembly on the CPU): the same in WebKitGTK, WKWebView,
// Chrome and Firefox, with no native build. Messages: `local.ts`.
import { env, pipeline, type AutomaticSpeechRecognitionPipeline } from "@huggingface/transformers";

export type ToWorker =
  | { type: "load"; model: string }
  | { type: "transcribe"; id: number; model: string; audio: Float32Array; language: string | null };

export type FromWorker =
  | { type: "progress"; model: string; loaded: number; total: number }
  | { type: "ready"; model: string }
  | { type: "failed"; model: string; message: string }
  | { type: "result"; id: number; text: string }
  | { type: "error"; id: number; message: string };

env.allowLocalModels = false;
// Our own copy of the runtime (vite.config.ts `ortWasm`), not a CDN's.
const onnx = env.backends.onnx as { wasm?: { wasmPaths?: unknown; numThreads?: number } };
if (onnx.wasm) {
  onnx.wasm.wasmPaths = {
    mjs: new URL("/voice/ort/ort-wasm-simd-threaded.mjs", self.location.origin).href,
    wasm: new URL("/voice/ort/ort-wasm-simd-threaded.wasm", self.location.origin).href,
  };
  // Threads need cross-origin isolation, which the Hub's pages don't have.
  onnx.wasm.numThreads = 1;
}

const post = (m: FromWorker) => (self as unknown as Worker).postMessage(m);
const loading = new Map<string, Promise<AutomaticSpeechRecognitionPipeline>>();

function load(model: string): Promise<AutomaticSpeechRecognitionPipeline> {
  let p = loading.get(model);
  if (p) return p;
  const files = new Map<string, { loaded: number; total: number }>();
  p = pipeline("automatic-speech-recognition", model, {
    device: "wasm",
    dtype: "q8",
    progress_callback: (info: { status: string; file?: string; loaded?: number; total?: number }) => {
      if (info.status !== "progress" || !info.file) return;
      files.set(info.file, { loaded: info.loaded ?? 0, total: info.total ?? 0 });
      let loaded = 0;
      let total = 0;
      for (const f of files.values()) {
        loaded += f.loaded;
        total += f.total;
      }
      post({ type: "progress", model, loaded, total });
    },
  }) as Promise<AutomaticSpeechRecognitionPipeline>;
  loading.set(model, p);
  p.catch(() => loading.delete(model));
  return p;
}

self.onmessage = async (e: MessageEvent<ToWorker>) => {
  const m = e.data;
  if (m.type === "load") {
    try {
      await load(m.model);
      post({ type: "ready", model: m.model });
    } catch (err) {
      post({ type: "failed", model: m.model, message: err instanceof Error ? err.message : String(err) });
    }
    return;
  }
  try {
    const asr = await load(m.model);
    const out = await asr(m.audio, {
      ...(m.language ? { language: m.language } : {}),
      task: "transcribe",
      chunk_length_s: 30,
      stride_length_s: 5,
    });
    const text = Array.isArray(out) ? out.map((o) => o.text).join(" ") : out.text;
    post({ type: "result", id: m.id, text: text.trim() });
  } catch (err) {
    post({ type: "error", id: m.id, message: err instanceof Error ? err.message : String(err) });
  }
};
