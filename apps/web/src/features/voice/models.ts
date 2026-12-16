// Local Whisper models (ONNX, run by transformers.js in a worker). Downloaded from Hugging Face on demand, kept in
// the page's Cache Storage ("transformers-cache").

export type LocalModelId = "onnx-community/whisper-tiny" | "onnx-community/whisper-base" | "onnx-community/whisper-small";

export const LOCAL_MODELS: { id: LocalModelId; label: string; size: string; hint: string }[] = [
  { id: "onnx-community/whisper-tiny", label: "Whisper tiny", size: "about 40 MB", hint: "Quickest, rough on names and code words" },
  { id: "onnx-community/whisper-base", label: "Whisper base", size: "about 80 MB", hint: "A good balance on most computers" },
  { id: "onnx-community/whisper-small", label: "Whisper small", size: "about 250 MB", hint: "Most accurate, several seconds per sentence" },
];

export const DEFAULT_MODEL: LocalModelId = "onnx-community/whisper-base";

/** The files the worker loads (8-bit weights). Their presence in the cache is what "downloaded" means. */
export const MODEL_FILES = ["onnx/encoder_model_quantized.onnx", "onnx/decoder_model_merged_quantized.onnx"];

export const CACHE_NAME = "transformers-cache";

export function modelLabel(id: LocalModelId): string {
  return LOCAL_MODELS.find((m) => m.id === id)?.label ?? id;
}
