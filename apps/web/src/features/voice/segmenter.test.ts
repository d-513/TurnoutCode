import { describe, expect, it } from "vitest";
import { RATE } from "./audio";
import { Segmenter, type Segment } from "./segmenter";
import { chunks, join, room, talk } from "./synthetic";


function run(audio: Float32Array, sizes = [4096], options = {}): { segments: Segment[]; tail: Segment | null; s: Segmenter } {
  const s = new Segmenter(options);
  const segments: Segment[] = [];
  for (const c of chunks(audio, sizes)) segments.push(...s.push(c));
  return { segments, tail: s.flush(), s };
}

const len = (s: Segment) => s.audio.length / RATE;

describe("Segmenter", () => {
  it("hands out nothing for a quiet room", () => {
    const { segments, tail } = run(room(5000));
    expect(segments).toHaveLength(0);
    expect(tail).toBeNull();
    expect(run(new Float32Array(RATE * 3)).tail).toBeNull();
  });

  it("cuts at pauses and keeps the order", () => {
    const audio = join(room(800), talk(1500), room(1000), talk(2000, 0.15), room(1200), talk(900, 0.05), room(300));
    const { segments, tail } = run(audio);
    expect(segments).toHaveLength(2);
    expect(tail).not.toBeNull();
    const all = [...segments, tail!];
    expect(all.map((s) => s.reason)).toEqual(["pause", "pause", "end"]);
    // Each piece is its talk and a little quiet around it, not the whole pause.
    expect(len(all[0])).toBeGreaterThan(1.5);
    expect(len(all[0])).toBeLessThan(1.5 + 0.7);
    expect(len(all[1])).toBeGreaterThan(2);
    expect(len(all[1])).toBeLessThan(2 + 0.7);
    expect(all[0].startMs).toBeGreaterThanOrEqual(800 - 300);
    expect(all[1].startMs).toBeGreaterThan(all[0].endMs);
    expect(all[2].startMs).toBeGreaterThan(all[1].endMs);
    expect(all[0].speechMs).toBeGreaterThan(1200);
    // The quiet one is still found.
    expect(all[2].level).toBeLessThan(all[1].level);
  });

  it("makes the same pieces however the samples are chunked", () => {
    const audio = join(room(500), talk(1300), room(900), talk(1100, 0.2), room(700));
    const whole = run(audio, [audio.length]);
    for (const sizes of [[4096], [1000, 333, 7], [1], [320]]) {
      const r = run(audio.length > 0 ? audio : audio, sizes);
      expect(r.segments.map((s) => [s.startMs, s.endMs])).toEqual(whole.segments.map((s) => [s.startMs, s.endMs]));
      expect(r.tail?.endMs).toBe(whole.tail?.endMs);
    }
  });

  it("does not cut at a short breath between words", () => {
    const audio = join(room(300), talk(1000), room(350), talk(1000), room(300), talk(800), room(900));
    const { segments, tail } = run(audio);
    expect([...segments, ...(tail ? [tail] : [])]).toHaveLength(1);
    expect(len(segments[0])).toBeGreaterThan(3.1);
  });

  it("ignores clicks and coughs", () => {
    const audio = join(room(600), talk(20), room(1000), talk(80, 0.2), room(1000));
    const { segments, tail } = run(audio);
    expect(segments).toHaveLength(0);
    expect(tail).toBeNull();
  });

  it("keeps a short word", () => {
    const audio = join(room(600), talk(300, 0.2), room(1000));
    const { segments } = run(audio);
    expect(segments).toHaveLength(1);
  });

  it("cuts a long stretch of speech at its quietest point, not at a fixed time", () => {
    // 40 s of talk with one breath of 140 ms (too short for a pause) at 21 s.
    const audio = join(room(300), talk(21_000), room(140), talk(19_000), room(1000));
    const { segments, tail } = run(audio);
    const all = [...segments, ...(tail ? [tail] : [])];
    expect(all.length).toBeGreaterThanOrEqual(2);
    expect(all[0].reason).toBe("long");
    for (const s of all) expect(len(s)).toBeLessThanOrEqual(25.1);
    // The cut falls in the breath: 0.3 s of room + 21 s of talk, plus the breath.
    expect(all[0].endMs / 1000).toBeGreaterThan(21.3);
    expect(all[0].endMs / 1000).toBeLessThan(21.6);
    // Nothing is lost: the pieces cover the talk.
    const covered = all.reduce((sum, s) => sum + s.speechMs, 0) / 1000;
    expect(covered).toBeGreaterThan(38);
  });

  it("follows the background: a steady hum is not speech, speech over it still is", () => {
    const hum = (n: number) => room(n, 0.02, 11);
    const quiet = run(join(room(300, 0.002), hum(10_000)));
    // The start of the hum may be taken for speech until the background catches up; nothing long comes out.
    const all = [...quiet.segments, ...(quiet.tail ? [quiet.tail] : [])];
    expect(all.reduce((sum, s) => sum + len(s), 0)).toBeLessThan(4);

    // In a room that has a hum from the start, talk is found and the hum between is a pause.
    const mixed = (n: number) => {
      const t = talk(n, 0.2);
      const h = room(n, 0.012, 5);
      return t.map((v, i) => v + h[i]);
    };
    const r = run(join(room(1500, 0.012, 5), mixed(1500), room(1500, 0.012, 5), mixed(1500), room(1500, 0.012, 5)));
    expect(r.segments.length + (r.tail ? 1 : 0)).toBe(2);
  });

  it("reports whether it is in the middle of speech", () => {
    const s = new Segmenter();
    s.push(room(500));
    expect(s.inSpeech).toBe(false);
    s.push(talk(600));
    expect(s.inSpeech).toBe(true);
    s.push(room(900));
    expect(s.inSpeech).toBe(false);
  });
});
