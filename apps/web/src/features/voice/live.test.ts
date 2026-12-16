import { describe, expect, it, vi } from "vitest";
import { RATE } from "./audio";
import { fitCase, LiveDictation, Sequencer, tail } from "./live";
import { chunks, join, room, talk } from "./synthetic";

describe("Sequencer", () => {
  it("hands results on in the order they were issued", () => {
    const s = new Sequencer<string>();
    const [a, b, c, d] = [s.issue(), s.issue(), s.issue(), s.issue()];
    expect(s.done(c, "three")).toEqual([]);
    expect(s.done(b, "two")).toEqual([]);
    expect(s.done(a, "one")).toEqual(["one", "two", "three"]);
    expect(s.done(d, "four")).toEqual(["four"]);
  });

  it("passes over pieces that came to nothing", () => {
    const s = new Sequencer<string>();
    const [a, b, c] = [s.issue(), s.issue(), s.issue()];
    expect(s.done(b, null)).toEqual([]);
    expect(s.done(c, "three")).toEqual([]);
    expect(s.done(a, "one")).toEqual(["one", "three"]);
  });
});

describe("fitCase and tail", () => {
  it("capitalises after a sentence, at the start and after a line break, and otherwise leaves the text", () => {
    expect(fitCase("", "fix it")).toBe("Fix it");
    expect(fitCase("Done. ", "next, the login")).toBe("Next, the login");
    expect(fitCase("Is it? ", "yes")).toBe("Yes");
    expect(fitCase("first line\n", "second")).toBe("Second");
    expect(fitCase("Please ", "fix it")).toBe("fix it");
    expect(fitCase("Please ", "Turnout")).toBe("Turnout");
    expect(fitCase("a. ", "3 cats")).toBe("3 cats");
    expect(fitCase("a. ", "  spaced")).toBe("Spaced");
  });

  it("keeps the end of a text, from a word", () => {
    expect(tail("one two three", 100)).toBe("one two three");
    expect(tail("one two three four", 10)).toBe("three four");
    expect(tail("one two three four", 11)).toBe("three four");
    expect(tail("  ", 5)).toBe("");
  });
});

const say = (ms: number, level = 0.1, seed = 3) => talk(ms, level, seed);

/** Feeds audio in microphone-sized chunks. */
function feed(live: LiveDictation, audio: Float32Array) {
  for (const c of chunks(audio, [4096, 2731])) live.push(c);
}

describe("LiveDictation", () => {
  it("sends each piece as soon as its pause is over, and inserts the text before the recording ends", async () => {
    const sent: { seconds: number; prompt: string }[] = [];
    const texts: string[] = [];
    const answers = ["first part", "second part"];
    const live = new LiveDictation({
      transcribe: async (audio, prompt) => {
        sent.push({ seconds: audio.length / RATE, prompt });
        return answers[sent.length - 1];
      },
      onText: (t) => texts.push(t),
    });
    feed(live, join(room(400), say(1500), room(1200)));
    await vi.waitFor(() => expect(texts).toEqual(["first part"]));
    expect(sent).toHaveLength(1);
    expect(sent[0].prompt).toBe("");
    feed(live, join(say(1200, 0.15), room(1200)));
    await vi.waitFor(() => expect(texts).toEqual(["first part", "second part"]));
    // The second one was told what came before.
    expect(sent[1].prompt).toBe("first part");
    await live.finish();
    expect(live.pending).toBe(0);
    expect(live.pieces).toBe(2);
    expect(live.inserted).toBe(2);
  });

  it("keeps the order when answers come back the wrong way round", async () => {
    const texts: string[] = [];
    const gates: ((s: string) => void)[] = [];
    const live = new LiveDictation({
      concurrency: 3,
      transcribe: () => new Promise<string>((res) => gates.push(res)),
      onText: (t) => texts.push(t),
    });
    feed(live, join(room(300), say(900), room(900), say(900), room(900), say(900), room(900)));
    await vi.waitFor(() => expect(gates).toHaveLength(3));
    expect(live.pending).toBe(3);
    gates[2]("three");
    gates[1]("two");
    await Promise.resolve();
    expect(texts).toEqual([]);
    gates[0]("one");
    await vi.waitFor(() => expect(texts).toEqual(["one two three"]));
    expect(live.pending).toBe(0);
  });

  it("sends one at a time when told to, with the latest text as the prompt", async () => {
    const prompts: string[] = [];
    let running = 0;
    let most = 0;
    const live = new LiveDictation({
      concurrency: 1,
      context: "Please fix",
      transcribe: async (_a, prompt) => {
        prompts.push(prompt);
        most = Math.max(most, ++running);
        await new Promise((r) => setTimeout(r, 15));
        running--;
        return `piece ${prompts.length}`;
      },
      onText: () => {},
    });
    feed(live, join(room(300), say(900), room(900), say(900), room(900), say(900), room(900)));
    await live.finish();
    expect(most).toBe(1);
    expect(prompts).toEqual(["Please fix", "Please fix piece 1", "Please fix piece 1 piece 2"]);
  });

  it("sends nothing for silence, and drops hallucinated answers", async () => {
    const transcribe = vi.fn(async () => "Thank you.");
    const texts: string[] = [];
    const live = new LiveDictation({ transcribe, onText: (t) => texts.push(t) });
    feed(live, room(8000));
    await live.finish();
    expect(transcribe).not.toHaveBeenCalled();
    expect(live.pieces).toBe(0);

    // Weak speech that the model turns into a stock phrase.
    const live2 = new LiveDictation({ transcribe, onText: (t) => texts.push(t) });
    feed(live2, join(room(300), say(300, 0.017), room(900)));
    await live2.finish();
    expect(texts).toEqual([]);
    expect(live2.pieces).toBe(1);
    expect(live2.inserted).toBe(0);
  });

  it("finish sends the last piece and waits for every one", async () => {
    const texts: string[] = [];
    const live = new LiveDictation({
      transcribe: async () => {
        await new Promise((r) => setTimeout(r, 20));
        return "the end";
      },
      onText: (t) => texts.push(t),
    });
    feed(live, join(room(300), say(1000)));
    expect(live.pieces).toBe(0);
    await live.finish();
    expect(texts).toEqual(["the end"]);
    live.push(say(1000));
    expect(live.pieces).toBe(1);
  });

  it("reports failures and goes on with the others", async () => {
    const errors: unknown[] = [];
    const texts: string[] = [];
    let n = 0;
    const live = new LiveDictation({
      transcribe: async () => {
        if (++n === 1) throw new Error("offline");
        return "works";
      },
      onText: (t) => texts.push(t),
      onError: (e) => errors.push(e),
    });
    feed(live, join(room(300), say(900), room(900), say(900), room(900)));
    await live.finish();
    expect(errors).toHaveLength(1);
    expect(texts).toEqual(["works"]);
  });

  it("cancel drops what is not in yet and ignores late answers", async () => {
    const texts: string[] = [];
    let release: (s: string) => void = () => {};
    const live = new LiveDictation({
      transcribe: () => new Promise<string>((r) => (release = r)),
      onText: (t) => texts.push(t),
    });
    feed(live, join(room(300), say(900), room(900)));
    await vi.waitFor(() => expect(live.pending).toBe(1));
    const done = live.finish();
    live.cancel();
    await done;
    release("too late");
    await Promise.resolve();
    expect(texts).toEqual([]);
    expect(live.pending).toBe(0);
  });
});
