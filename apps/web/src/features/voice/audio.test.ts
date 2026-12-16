import { describe, expect, it } from "vitest";
import { concat, Downsampler, downsample } from "./audio";
import { chunks } from "./synthetic";

describe("Downsampler", () => {
  const input = Float32Array.from({ length: 44_100 }, (_, i) => Math.sin(i / 37) * 0.5 + (i % 7) / 50);

  it("gives the same samples as downsampling the whole recording, whatever the chunk sizes", () => {
    for (const [from, sizes] of [
      [48_000, [4096]],
      [44_100, [4096, 1000, 3]],
      [44_100, [1]],
      [32_000, [333]],
    ] as const) {
      const whole = downsample(input, from);
      const d = new Downsampler(from);
      const parts = chunks(input, [...sizes]).map((c) => d.push(c));
      const got = concat(parts);
      // A last partial sample waits for more input.
      expect(Math.abs(got.length - whole.length)).toBeLessThanOrEqual(1);
      for (let i = 0; i < got.length; i++) expect(got[i]).toBeCloseTo(whole[i], 6);
    }
  });

  it("passes 16 kHz through and refuses to upsample", () => {
    const x = new Float32Array([1, 2, 3]);
    expect(new Downsampler(16_000).push(x)).toBe(x);
    expect(() => new Downsampler(8_000)).toThrow();
  });
});
