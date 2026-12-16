// Semi-live dictation without React: samples in, text out while the person is still talking. Pure apart from the
// `transcribe` function it is given, so it is tested with a fake one (`live.test.ts`).
//
// Samples (16 kHz) go to a `Segmenter`; each piece it finishes (a pause, or a long stretch cut at its quietest point)
// is sent to the engine, up to `concurrency` at a time, with the end of what was said before as its prompt. Answers
// can come back in any order: `Sequencer` hands them on in the order they were spoken, in one call when several are
// ready. Pieces whose text is a known hallucination are dropped. `fitCase` is how the caller fits text to what is in
// front of it (spacing is `insertText`'s).
import { isHallucination } from "./hallucination";
import { Segmenter, type Segment, type SegmenterOptions } from "./segmenter";

/** Gives results back in the order they were numbered, whatever order they arrive in. */
export class Sequencer<T> {
  private nextNumber = 0;
  private nextOut = 0;
  private waiting = new Map<number, T | null>();

  /** The number for the next piece. */
  issue(): number {
    return this.nextNumber++;
  }

  /** Piece `n` is settled (`null`: nothing to put in). Returns what can now go out: its value and those before it that were waiting for it. */
  done(n: number, value: T | null): T[] {
    this.waiting.set(n, value);
    const out: T[] = [];
    while (this.waiting.has(this.nextOut)) {
      const v = this.waiting.get(this.nextOut) as T | null;
      this.waiting.delete(this.nextOut++);
      if (v !== null) out.push(v);
    }
    return out;
  }
}

/** Text after a sentence ends, or at the start, begins with a capital. Anything else is left as the engine wrote it. */
export function fitCase(before: string, text: string): string {
  const t = text.replace(/^\s+/, "");
  const first = t[0];
  if (!first || first === first.toUpperCase()) return t;
  const b = before.trimEnd();
  const starts = b === "" || /\n\s*$/.test(before) || /[.!?…]["')\]]*$/.test(b);
  return starts ? first.toUpperCase() + t.slice(1) : t;
}

/** The last `max` characters of `text`, from a word's start. */
export function tail(text: string, max: number): string {
  const t = text.trim();
  if (t.length <= max) return t;
  const cut = t.slice(t.length - max);
  if (/\s/.test(t[t.length - max - 1])) return cut.trim();
  const space = cut.search(/\s/);
  return (space < 0 ? cut : cut.slice(space)).trim();
}

export type LiveOptions = {
  /** 16 kHz samples and the end of what came before → text. */
  transcribe: (audio: Float32Array, prompt: string) => Promise<string>;
  /** Text in the order it was spoken, one call for each piece that is ready (several joined if they were waiting for an earlier one). */
  onText: (text: string) => void;
  /** Called with the number of pieces cut and not yet put in, when it changes. */
  onPending?: (pending: number) => void;
  /** A piece could not be transcribed; the others go on. */
  onError?: (e: unknown) => void;
  /** Pieces in flight at once: the Hub's provider takes several, the local model one (it is one CPU). */
  concurrency?: number;
  /** What is in front of the dictation, for the first prompt. */
  context?: string;
  /** How long a prompt may be. */
  promptChars?: number;
  segmenter?: Partial<SegmenterOptions>;
};

export class LiveDictation {
  private readonly segmenter: Segmenter;
  private readonly sequencer = new Sequencer<string>();
  private queue: { n: number; segment: Segment }[] = [];
  private running = 0;
  private open = 0;
  private said: string;
  private ended = false;
  private cancelled = false;
  private waiters: (() => void)[] = [];
  private cut = 0;
  private put = 0;

  constructor(private readonly o: LiveOptions) {
    this.segmenter = new Segmenter(o.segmenter);
    this.said = o.context?.trim() ?? "";
  }

  /** Pieces cut and not yet put in (being sent, or waiting for an earlier piece). */
  get pending(): number {
    return this.open;
  }

  /** Pieces that were cut so far. */
  get pieces(): number {
    return this.cut;
  }

  /** Pieces whose text went in. */
  get inserted(): number {
    return this.put;
  }

  get noiseLevel(): number {
    return this.segmenter.noiseLevel;
  }

  /** Feeds 16 kHz samples. */
  push(samples: Float32Array) {
    if (this.ended) return;
    for (const s of this.segmenter.push(samples)) this.enqueue(s);
  }

  /** The recording is over: the last piece is sent, and this ends when every piece is in. */
  finish(): Promise<void> {
    if (!this.ended) {
      const last = this.segmenter.flush();
      if (last) this.enqueue(last);
    }
    this.ended = true;
    return new Promise((resolve) => {
      if (this.open === 0) resolve();
      else this.waiters.push(resolve);
    });
  }

  /** Drops everything that is not in yet. */
  cancel() {
    this.ended = true;
    this.cancelled = true;
    this.queue = [];
    this.open = 0;
    this.notify();
    this.waiters.splice(0).forEach((w) => w());
  }

  private notify() {
    this.o.onPending?.(this.open);
  }

  private enqueue(segment: Segment) {
    this.cut++;
    this.queue.push({ n: this.sequencer.issue(), segment });
    this.open++;
    this.notify();
    this.pump();
  }

  private pump() {
    const limit = this.o.concurrency ?? 2;
    for (;;) {
      if (this.cancelled || this.running >= limit) return;
      const job = this.queue.shift();
      if (!job) return;
      this.running++;
      // The prompt is made when the piece is sent, so it has everything that came in before.
      void this.run(job, tail(this.said, this.o.promptChars ?? 200));
    }
  }

  private async run(job: { n: number; segment: Segment }, prompt: string) {
    const { segment } = job;
    let text: string | null = null;
    let failed: { error: unknown } | null = null;
    try {
      const t = (await this.o.transcribe(segment.audio, prompt)).trim();
      if (!isHallucination(t, { speechMs: segment.speechMs, level: segment.level }, prompt)) text = t;
    } catch (e) {
      failed = { error: e };
    }
    if (this.cancelled) return;
    this.running--;
    if (failed) this.o.onError?.(failed.error);
    const ready = this.sequencer.done(job.n, text);
    this.open--;
    if (ready.length) {
      // Pieces that were waiting for an earlier one are joined as the person would have written them.
      const joined = ready.reduce((all, t) => (all ? `${all} ${fitCase(all, t)}` : t), "");
      this.said = `${this.said} ${joined}`.trim();
      this.put += ready.length;
      this.o.onText(joined);
    }
    this.notify();
    if (this.open === 0) this.waiters.splice(0).forEach((w) => w());
    this.pump();
  }
}
