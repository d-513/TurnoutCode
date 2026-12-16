// The local model: download, status, removal and transcription, through one worker (`whisper.worker.ts`).
import { useSyncExternalStore } from "react";
import type { FromWorker, ToWorker } from "./whisper.worker";
import { CACHE_NAME, MODEL_FILES, type LocalModelId } from "./models";

/** WebAssembly, module workers and Cache Storage (which needs https or localhost). */
export function localSupported(): boolean {
  return typeof WebAssembly === "object" && typeof Worker === "function" && typeof caches === "object" && window.isSecureContext;
}

export type ModelState =
  | { state: "unknown" }
  | { state: "absent" }
  | { state: "downloading"; loaded: number; total: number }
  | { state: "ready" }
  | { state: "failed"; message: string };

const states = new Map<LocalModelId, ModelState>();
const listeners = new Set<() => void>();
const UNKNOWN: ModelState = { state: "unknown" };

function setState(model: LocalModelId, s: ModelState) {
  states.set(model, s);
  listeners.forEach((l) => l());
}

export function modelState(model: LocalModelId): ModelState {
  return states.get(model) ?? UNKNOWN;
}

export function useModelState(model: LocalModelId): ModelState {
  return useSyncExternalStore(
    (l) => {
      listeners.add(l);
      return () => listeners.delete(l);
    },
    () => modelState(model),
  );
}

const fileUrl = (model: LocalModelId, file: string) => `/${model}/resolve/main/${file}`;

/** Whether the model's weights are in the cache (looks once, then follows downloads and removals). */
export async function checkModel(model: LocalModelId): Promise<ModelState> {
  const known = modelState(model);
  if (known.state !== "unknown") return known;
  if (!localSupported()) return known;
  try {
    const cache = await caches.open(CACHE_NAME);
    const keys = (await cache.keys()).map((r) => r.url);
    const have = MODEL_FILES.every((f) => keys.some((k) => k.endsWith(fileUrl(model, f))));
    if (modelState(model).state === "unknown") setState(model, have ? { state: "ready" } : { state: "absent" });
  } catch {
    setState(model, { state: "absent" });
  }
  return modelState(model);
}

let worker: Worker | null = null;
let nextId = 1;
const pending = new Map<number, { resolve: (t: string) => void; reject: (e: Error) => void }>();

function getWorker(): Worker {
  if (worker) return worker;
  worker = new Worker(new URL("./whisper.worker.ts", import.meta.url), { type: "module" });
  worker.onmessage = (e: MessageEvent<FromWorker>) => {
    const m = e.data;
    const model = "model" in m ? (m.model as LocalModelId) : null;
    if (m.type === "progress" && model) setState(model, { state: "downloading", loaded: m.loaded, total: m.total });
    else if (m.type === "ready" && model) setState(model, { state: "ready" });
    else if (m.type === "failed" && model) setState(model, { state: "failed", message: m.message });
    else if (m.type === "result" || m.type === "error") {
      const p = pending.get(m.id);
      pending.delete(m.id);
      if (m.type === "result") p?.resolve(m.text);
      else p?.reject(new Error(m.message));
    }
  };
  worker.onerror = (e) => {
    pending.forEach((p) => p.reject(new Error(e.message || "The local model stopped")));
    pending.clear();
    worker?.terminate();
    worker = null;
  };
  return worker;
}

const send = (m: ToWorker, transfer: Transferable[] = []) => getWorker().postMessage(m, transfer);

/** Downloads the model into the cache and loads it. Progress arrives through `useModelState`. */
export function downloadModel(model: LocalModelId) {
  setState(model, { state: "downloading", loaded: 0, total: 0 });
  send({ type: "load", model });
}

export async function removeModel(model: LocalModelId) {
  const cache = await caches.open(CACHE_NAME);
  for (const req of await cache.keys()) if (req.url.includes(`/${model}/`)) await cache.delete(req);
  // A loaded copy would still answer; start the worker afresh.
  worker?.terminate();
  worker = null;
  pending.forEach((p) => p.reject(new Error("The local model was removed")));
  pending.clear();
  setState(model, { state: "absent" });
}

/** 16 kHz mono samples → text. */
export function transcribeLocal(model: LocalModelId, audio: Float32Array, language: string | null): Promise<string> {
  return new Promise((resolve, reject) => {
    const id = nextId++;
    pending.set(id, { resolve, reject });
    send({ type: "transcribe", id, model, audio, language: language?.split("-")[0] ?? null }, [audio.buffer]);
  });
}
