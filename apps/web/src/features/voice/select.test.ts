import { describe, expect, it } from "vitest";
import { chooseEngine, clock, insertText, SETUP_HINT, type Abilities } from "./select";
import { concat, downsample, encodeWav, level, silent } from "./audio";

const all: Abilities = { hubReady: true, localSupported: true, localReady: true, browserSpeech: true, microphone: true };

describe("chooseEngine", () => {
  it("follows the Hub's provider by default", () => {
    expect(chooseEngine("hub", all)).toEqual({ engine: "cloud" });
  });

  it("falls back to the local model, then the browser, when the Hub has none", () => {
    expect(chooseEngine("hub", { ...all, hubReady: false })).toEqual({ engine: "local" });
    expect(chooseEngine("hub", { ...all, hubReady: null })).toEqual({ engine: "local" });
    expect(chooseEngine("hub", { ...all, hubReady: false, localReady: false }).engine).toBe("browser");
    expect(chooseEngine("hub", { ...all, hubReady: false, localSupported: false }).engine).toBe("browser");
    expect(chooseEngine("hub", { ...all, hubReady: false, localReady: false, browserSpeech: false })).toEqual({ engine: null, why: SETUP_HINT });
  });

  it("uses the browser's recognition when there is no microphone path", () => {
    expect(chooseEngine("hub", { ...all, microphone: false }).engine).toBe("browser");
    const none = chooseEngine("hub", { ...all, microphone: false, browserSpeech: false });
    expect(none.engine).toBeNull();
    expect("why" in none && none.why).toMatch(/microphone/);
  });

  it("cloud never falls back to something else", () => {
    expect(chooseEngine("cloud", all)).toEqual({ engine: "cloud" });
    const c = chooseEngine("cloud", { ...all, hubReady: false });
    expect(c.engine).toBeNull();
    expect("why" in c && c.why).toMatch(/no voice provider/);
  });

  it("local never sends audio anywhere", () => {
    expect(chooseEngine("local", all)).toEqual({ engine: "local" });
    const notYet = chooseEngine("local", { ...all, localReady: false });
    expect(notYet.engine).toBeNull();
    expect("why" in notYet && notYet.why).toMatch(/Download/);
    expect(chooseEngine("local", { ...all, localSupported: false }).engine).toBeNull();
  });
});

describe("insertText", () => {
  it("puts the text at the cursor with spaces where words would touch", () => {
    expect(insertText("", 0, 0, " hello ")).toEqual({ value: "hello", caret: 5 });
    expect(insertText("fix the", 7, 7, "bug")).toEqual({ value: "fix the bug", caret: 11 });
    expect(insertText("fix  please", 4, 4, "it")).toEqual({ value: "fix it please", caret: 6 });
    expect(insertText("say.", 3, 3, "hi")).toEqual({ value: "say hi.", caret: 6 });
  });

  it("replaces a selection and ignores empty text", () => {
    expect(insertText("a XXX b", 2, 5, "word").value).toBe("a word b");
    expect(insertText("abc", 1, 1, "  ")).toEqual({ value: "abc", caret: 1 });
    expect(insertText("abc", 10, 12, "d").value).toBe("abc d");
  });
});

describe("audio", () => {
  it("downsamples by averaging", () => {
    const out = downsample(new Float32Array([1, 1, 1, 0, 0, 0]), 48_000, 16_000);
    expect(Array.from(out)).toEqual([1, 0]);
    expect(downsample(new Float32Array([0.5]), 16_000)).toHaveLength(1);
  });

  it("writes a 16-bit mono WAV", async () => {
    const wav = encodeWav(concat([new Float32Array([0, 1]), new Float32Array([-1])]), 16_000);
    const v = new DataView(await wav.arrayBuffer());
    expect(wav.size).toBe(44 + 6);
    expect(String.fromCharCode(v.getUint8(0), v.getUint8(1), v.getUint8(2), v.getUint8(3))).toBe("RIFF");
    expect(v.getUint32(24, true)).toBe(16_000);
    expect(v.getInt16(46, true)).toBe(0x7fff);
    expect(v.getInt16(48, true)).toBe(-0x8000);
  });

  it("knows silence and loudness", () => {
    expect(silent(new Float32Array(100))).toBe(true);
    expect(silent(new Float32Array([0, 0.2]))).toBe(false);
    expect(level(new Float32Array([0.5, -0.5]))).toBe(1);
    expect(level(new Float32Array())).toBe(0);
  });

  it("formats the recording time", () => {
    expect(clock(0)).toBe("0:00");
    expect(clock(65_400)).toBe("1:05");
  });
});
