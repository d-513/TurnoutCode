// Cuts a stream of 16 kHz samples into the pieces of speech between pauses, as they come in (live dictation). Pure, tested.
//
// Energy based, on 20 ms frames: a frame is speech when its RMS is above `max(minLevel, noise × ratio)`, where `noise` is
// the background level, followed by a minimum tracker (down fast, up slowly: a quiet moment pulls it down at once, a new
// hum or a fan moves it up in a few seconds, speech hardly moves it). Speech starts after `startMs` of it in a row, and
// goes on until `pauseMs` of quiet (a lower threshold on the way out, so that the end of a word doesn't flicker). Then
// the piece, with a little quiet around it so that no word is clipped, is done. A piece that grows to `maxMs` is cut at
// the quietest moment of its last `searchMs`. Pieces with next to no speech (a click, a cough) are dropped, and so is
// everything before the first word: pure silence is never handed out.
import { RATE } from "./audio";

export type SegmenterOptions = {
  /** Quiet after speech that ends a piece. */
  pauseMs: number;
  /** A piece is cut at the quietest point once it gets this long. */
  maxMs: number;
  /** How far back from the end the quietest point is looked for. */
  searchMs: number;
  /** Quiet kept before the first word and after the last one. */
  padMs: number;
  /** Speech in a row that starts a piece. */
  startMs: number;
  /** Less speech than this in a piece: not worth sending. */
  minSpeechMs: number;
  /** RMS below which nothing is speech, however still the room (0..1). */
  minLevel: number;
  /** Speech is this many times louder than the background. */
  ratio: number;
};

export const SEGMENTER_DEFAULTS: SegmenterOptions = {
  pauseMs: 600,
  maxMs: 25_000,
  searchMs: 8_000,
  padMs: 240,
  startMs: 40,
  minSpeechMs: 160,
  minLevel: 0.012,
  ratio: 3,
};

export type Segment = {
  audio: Float32Array;
  /** Time of the first and last sample, from where the stream began. */
  startMs: number;
  endMs: number;
  /** Time of speech in it. */
  speechMs: number;
  /** Mean RMS of its speech frames. */
  level: number;
  /** Why it ended: a pause, its length, or the end of the recording. */
  reason: "pause" | "long" | "end";
};

const FRAME_MS = 20;
const FRAME = (RATE * FRAME_MS) / 1000;
/** The background is never taken to be louder than this: a loud room is not an excuse to ignore a quiet voice. */
const MAX_NOISE = 0.015;
/** A speech frame ends speech only below this fraction of the threshold. */
const HYSTERESIS = 0.6;

function rms(frame: Float32Array): number {
  let sum = 0;
  for (let i = 0; i < frame.length; i++) sum += frame[i] * frame[i];
  return Math.sqrt(sum / frame.length);
}

export class Segmenter {
  private readonly o: SegmenterOptions;
  private readonly pauseFrames: number;
  private readonly maxFrames: number;
  private readonly searchFrames: number;
  private readonly padFrames: number;
  private readonly startFrames: number;
  private readonly minFrames: number;

  /** Samples that don't fill a frame yet. */
  private rest = new Float32Array(0);
  /** Frames of the piece that is being made (or the quiet before it, at most `padFrames`). */
  private frames: Float32Array[] = [];
  private levels: number[] = [];
  private voiced: boolean[] = [];
  /** Frames dropped from the front since the start of the stream: time of `frames[0]`. */
  private offset = 0;
  private speaking = false;
  private run = 0;
  private quiet = 0;
  /** The background level; null until the first frames have been seen. */
  private noise: number | null = null;
  private seen = 0;
  private calibration: number[] = [];

  constructor(options: Partial<SegmenterOptions> = {}) {
    this.o = { ...SEGMENTER_DEFAULTS, ...options };
    const f = (ms: number) => Math.max(1, Math.round(ms / FRAME_MS));
    this.pauseFrames = f(this.o.pauseMs);
    this.maxFrames = f(this.o.maxMs);
    this.searchFrames = Math.min(f(this.o.searchMs), this.maxFrames - 1);
    this.padFrames = f(this.o.padMs);
    this.startFrames = f(this.o.startMs);
    this.minFrames = f(this.o.minSpeechMs);
  }

  /** The background level now, 0..1. */
  get noiseLevel(): number {
    return this.noise ?? 0;
  }

  /** Whether a piece is going on (the speaker is talking or has only just stopped). */
  get inSpeech(): boolean {
    return this.speaking;
  }

  private threshold(): number {
    return Math.max(this.o.minLevel, (this.noise ?? 0) * this.o.ratio);
  }

  /** Feeds samples; returns the pieces that this finished, in order. */
  push(samples: Float32Array): Segment[] {
    let data = samples;
    if (this.rest.length) {
      const joined = new Float32Array(this.rest.length + samples.length);
      joined.set(this.rest);
      joined.set(samples, this.rest.length);
      data = joined;
    }
    const out: Segment[] = [];
    let at = 0;
    for (; at + FRAME <= data.length; at += FRAME) {
      const seg = this.frame(data.slice(at, at + FRAME));
      if (seg) out.push(seg);
    }
    this.rest = data.slice(at);
    return out;
  }

  /** The recording is over: the piece in progress, if it has speech in it. */
  flush(): Segment | null {
    // Samples that never made a whole frame are at most 20 ms: nothing to say.
    this.rest = new Float32Array(0);
    if (!this.speaking) {
      this.reset();
      return null;
    }
    const last = this.lastVoiced();
    const seg = this.take(Math.min(this.frames.length, last + 1 + this.padFrames), "end");
    this.reset();
    return seg;
  }

  private reset() {
    this.frames = [];
    this.levels = [];
    this.voiced = [];
    this.speaking = false;
    this.run = 0;
    this.quiet = 0;
  }

  private frame(f: Float32Array): Segment | null {
    const level = rms(f);
    this.seen++;
    if (this.noise === null) {
      // The minimum of the first moments: speech that begins at once doesn't raise it.
      this.calibration.push(level);
      this.noise = Math.min(...this.calibration);
      if (this.calibration.length >= 10) this.calibration = [];
    }
    const thr = this.threshold();
    const voiced = level > (this.speaking ? thr * HYSTERESIS : thr);
    // The background follows quiet frames closely and speech frames hardly at all.
    if (level < this.noise) this.noise += (level - this.noise) * 0.3;
    else this.noise = Math.min(MAX_NOISE, this.noise + (level - this.noise) * (voiced ? 0.004 : 0.04));

    this.frames.push(f);
    this.levels.push(level);
    this.voiced.push(voiced);

    if (!this.speaking) {
      this.run = voiced ? this.run + 1 : 0;
      if (this.run >= this.startFrames) {
        this.speaking = true;
        this.quiet = 0;
        // The quiet before the first word, no more than the pad (and the frames of the start itself).
        const keep = this.run + this.padFrames;
        this.drop(this.frames.length - keep);
      } else {
        this.drop(this.frames.length - this.padFrames - this.startFrames);
      }
      return null;
    }

    this.quiet = voiced ? 0 : this.quiet + 1;
    if (this.quiet >= this.pauseFrames) {
      const last = this.lastVoiced();
      const seg = this.take(Math.min(this.frames.length, last + 1 + this.padFrames), "pause");
      this.speaking = false;
      this.run = 0;
      this.quiet = 0;
      // What is left (the quiet after the pad) is the start of the next stretch: keep its end only.
      this.drop(this.frames.length - this.padFrames - this.startFrames);
      return seg;
    }
    if (this.frames.length >= this.maxFrames) return this.cut();
    return null;
  }

  private drop(n: number) {
    if (n <= 0) return;
    this.frames.splice(0, n);
    this.levels.splice(0, n);
    this.voiced.splice(0, n);
    this.offset += n;
  }

  private lastVoiced(): number {
    for (let i = this.voiced.length - 1; i >= 0; i--) if (this.voiced[i]) return i;
    return -1;
  }

  /** A piece that got too long: ends at the quietest moment of its last stretch, the rest carries on. */
  private cut(): Segment | null {
    const n = this.frames.length;
    const from = Math.max(this.padFrames, n - this.searchFrames);
    // Quiet is judged over 100 ms, so one soft consonant doesn't look like a pause.
    const span = 2;
    let best = n - 1;
    let bestLevel = Infinity;
    for (let i = from; i < n - span; i++) {
      let sum = 0;
      for (let j = -span; j <= span; j++) sum += this.levels[Math.max(0, i + j)];
      if (sum <= bestLevel) {
        bestLevel = sum;
        best = i;
      }
    }
    const seg = this.take(Math.min(n, best + 1), "long");
    this.drop(best + 1);
    // The rest goes on as speech if it has any; if it is only quiet, it waits for the next word.
    if (this.lastVoiced() < 0) {
      this.speaking = false;
      this.run = 0;
    }
    this.quiet = this.voiced.length - 1 - this.lastVoiced();
    return seg;
  }

  /** The first `count` frames as a piece; null if it has too little speech. */
  private take(count: number, reason: Segment["reason"]): Segment | null {
    const speech = this.voiced.slice(0, count);
    const frames = speech.filter(Boolean).length;
    if (frames < this.minFrames || count <= 0) return null;
    let sum = 0;
    for (let i = 0; i < count; i++) if (speech[i]) sum += this.levels[i];
    const audio = new Float32Array(count * FRAME);
    for (let i = 0; i < count; i++) audio.set(this.frames[i], i * FRAME);
    return {
      audio,
      startMs: (this.offset + 0) * FRAME_MS,
      endMs: (this.offset + count) * FRAME_MS,
      speechMs: frames * FRAME_MS,
      level: sum / frames,
      reason,
    };
  }
}
