// Recorded samples → what Whisper and the Hub take: 16 kHz mono, and that as a WAV file. Pure, tested.

/** Whisper's sample rate; also what goes to the Hub (a minute is under 2 MB). */
export const RATE = 16_000;

export function concat(chunks: Float32Array[]): Float32Array {
  const out = new Float32Array(chunks.reduce((n, c) => n + c.length, 0));
  let at = 0;
  for (const c of chunks) {
    out.set(c, at);
    at += c.length;
  }
  return out;
}

/** Averages each output sample over the input samples it covers (a box filter: enough against aliasing for speech). */
export function downsample(input: Float32Array, from: number, to = RATE): Float32Array {
  if (from === to) return input;
  if (from < to) throw new Error(`can't upsample ${from} Hz to ${to} Hz`);
  const ratio = from / to;
  const out = new Float32Array(Math.floor(input.length / ratio));
  for (let i = 0; i < out.length; i++) {
    const a = Math.floor(i * ratio);
    const b = Math.min(input.length, Math.floor((i + 1) * ratio));
    let sum = 0;
    for (let j = a; j < b; j++) sum += input[j];
    out[i] = b > a ? sum / (b - a) : 0;
  }
  return out;
}

/**
 * `downsample` for a stream: the same samples as doing it on the whole recording, whatever the chunk sizes (the
 * ratio is rarely whole: 44.1 kHz / 16 kHz), so live dictation can cut the audio while it is still coming in.
 */
export class Downsampler {
  private readonly ratio: number;
  private buf: Float32Array = new Float32Array(0);
  /** Index (in input samples, from the start) of `buf[0]`. */
  private start = 0;
  /** Next output sample to make. */
  private made = 0;

  constructor(
    private readonly from: number,
    private readonly to = RATE,
  ) {
    if (from < to) throw new Error(`can't upsample ${from} Hz to ${to} Hz`);
    this.ratio = from / to;
  }

  push(input: Float32Array): Float32Array {
    if (this.from === this.to) return input;
    this.buf = this.buf.length ? concat([this.buf, input]) : input;
    const have = this.start + this.buf.length;
    const out: number[] = [];
    for (;;) {
      const a = Math.floor(this.made * this.ratio);
      const b = Math.floor((this.made + 1) * this.ratio);
      if (b > have) break;
      let sum = 0;
      for (let j = a; j < b; j++) sum += this.buf[j - this.start];
      out.push(b > a ? sum / (b - a) : 0);
      this.made++;
    }
    const keep = Math.floor(this.made * this.ratio);
    if (keep > this.start) {
      this.buf = this.buf.slice(keep - this.start);
      this.start = keep;
    }
    return Float32Array.from(out);
  }
}

/** 16-bit PCM WAV. */
export function encodeWav(samples: Float32Array, rate = RATE): Blob {
  const buf = new ArrayBuffer(44 + samples.length * 2);
  const v = new DataView(buf);
  const str = (at: number, s: string) => [...s].forEach((c, i) => v.setUint8(at + i, c.charCodeAt(0)));
  str(0, "RIFF");
  v.setUint32(4, 36 + samples.length * 2, true);
  str(8, "WAVE");
  str(12, "fmt ");
  v.setUint32(16, 16, true);
  v.setUint16(20, 1, true); // PCM
  v.setUint16(22, 1, true); // mono
  v.setUint32(24, rate, true);
  v.setUint32(28, rate * 2, true);
  v.setUint16(32, 2, true);
  v.setUint16(34, 16, true);
  str(36, "data");
  v.setUint32(40, samples.length * 2, true);
  for (let i = 0; i < samples.length; i++) {
    const s = Math.max(-1, Math.min(1, samples[i]));
    v.setInt16(44 + i * 2, s < 0 ? s * 0x8000 : s * 0x7fff, true);
  }
  return new Blob([buf], { type: "audio/wav" });
}

/** Loudness of a chunk, 0..1, for the level line (RMS, scaled so speech fills most of it). */
export function level(chunk: Float32Array): number {
  if (!chunk.length) return 0;
  let sum = 0;
  for (let i = 0; i < chunk.length; i++) sum += chunk[i] * chunk[i];
  return Math.min(1, Math.sqrt(sum / chunk.length) * 4);
}

/** True when nothing above a whisper was recorded: not worth sending anywhere. */
export function silent(samples: Float32Array, threshold = 0.01): boolean {
  for (let i = 0; i < samples.length; i++) if (Math.abs(samples[i]) > threshold) return false;
  return true;
}
