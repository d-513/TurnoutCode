// Made-up audio for tests: speech-like bursts (a few hundred Hz, syllable-rate swell) and rooms of different quietness.
import { RATE } from "./audio";

/** A deterministic noise in -1..1 (a small LCG, so tests don't flicker). */
export function noise(seed = 1) {
  let x = seed;
  return () => {
    x = (Math.imul(x, 1664525) + 1013904223) >>> 0;
    return (x / 0xffffffff) * 2 - 1;
  };
}

/** `ms` of background noise at RMS about `level`. */
export function room(ms: number, level = 0.003, seed = 7): Float32Array {
  const n = noise(seed);
  const out = new Float32Array(Math.round((ms * RATE) / 1000));
  // Uniform noise has RMS 1/sqrt(3).
  for (let i = 0; i < out.length; i++) out[i] = n() * level * Math.sqrt(3);
  return out;
}

/** `ms` of something that sounds like talking to an energy detector: tones that swell and fall about 4 times a second. */
export function talk(ms: number, level = 0.1, seed = 3): Float32Array {
  const n = noise(seed);
  const out = new Float32Array(Math.round((ms * RATE) / 1000));
  for (let i = 0; i < out.length; i++) {
    const t = i / RATE;
    const swell = 0.35 + 0.65 * Math.abs(Math.sin(Math.PI * 4 * t));
    const voice = Math.sin(2 * Math.PI * 180 * t) + 0.5 * Math.sin(2 * Math.PI * 540 * t) + 0.25 * Math.sin(2 * Math.PI * 1300 * t);
    out[i] = (voice * swell * level) / 0.9 + n() * 0.002;
  }
  return out;
}

export function join(...parts: Float32Array[]): Float32Array {
  const out = new Float32Array(parts.reduce((s, p) => s + p.length, 0));
  let at = 0;
  for (const p of parts) {
    out.set(p, at);
    at += p.length;
  }
  return out;
}

/** The same samples in chunks of the given sizes (cycled), the way a microphone hands them over. */
export function chunks(samples: Float32Array, sizes: number[]): Float32Array[] {
  const out: Float32Array[] = [];
  for (let at = 0, i = 0; at < samples.length; i++) {
    const n = sizes[i % sizes.length];
    out.push(samples.slice(at, at + n));
    at += n;
  }
  return out;
}
