import { describe, expect, it } from "vitest";
import { isHallucination, looping, normalise } from "./hallucination";

const clear = { speechMs: 2000, level: 0.1 };
const weak = { speechMs: 250, level: 0.015 };

describe("isHallucination", () => {
  it("drops what has nothing in it", () => {
    for (const t of ["", "  ", ".", "...", "♪", "[BLANK_AUDIO]", "(music)", "*sigh*", "[ Silence ]", "♪ ♪"]) expect(isHallucination(t, clear), t).toBe(true);
  });

  it("drops the sign-offs Whisper writes for silence, loud or not", () => {
    for (const t of ["Thanks for watching!", "Thank you for watching.", "Please subscribe to my channel", "Subtitles by the Amara.org community", "Untertitel im Auftrag des ZDF", "See you next time."])
      expect(isHallucination(t, clear), t).toBe(true);
  });

  it("drops stray words only when the speech was weak", () => {
    for (const t of ["Thank you.", "you", "Bye.", "Um...", "Thank you very much."]) {
      expect(isHallucination(t, weak), t).toBe(true);
      expect(isHallucination(t, clear), t).toBe(false);
    }
    expect(isHallucination("Thank you.", { speechMs: 900, level: 0.01 })).toBe(true);
  });

  it("keeps real sentences, weak or not", () => {
    expect(isHallucination("Fix the login bug.", weak)).toBe(false);
    expect(isHallucination("Fix the (login) bug", clear)).toBe(false);
    expect(isHallucination("No.", { speechMs: 300, level: 0.1 })).toBe(false);
    expect(isHallucination("Thank you, now add a test for the parser.", weak)).toBe(false);
  });

  it("drops a loop on one word", () => {
    expect(looping("the the the the the the the")).toBe(true);
    expect(looping("go go go")).toBe(false);
    expect(looping("add a test and then add a test again")).toBe(false);
    expect(isHallucination("la la la la la la la la", clear)).toBe(true);
  });

  it("drops the prompt echoed back", () => {
    expect(isHallucination("Fix the login for Turnout.", clear, "Fix the login for Turnout.")).toBe(true);
    expect(isHallucination("for Turnout.", { speechMs: 600, level: 0.1 }, "Fix the login for Turnout.")).toBe(true);
    // The same words said for real, at length, are fine.
    expect(isHallucination("for Turnout.", clear, "Fix the login for Turnout.")).toBe(false);
  });

  it("normalises", () => {
    expect(normalise("  Thank-you,   FRIENDS! ")).toBe("thank you friends");
    expect(normalise("I'm here")).toBe("i'm here");
  });
});
