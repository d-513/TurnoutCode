import { describe, expect, it } from "vitest";
import { startOpen } from "./Patch";

const f = (n: number) => ({ added: n, deleted: 0 });

describe("PatchList", () => {
  it("opens files until the budget of shown lines is spent", () => {
    expect(startOpen([f(300), f(300), f(399), f(399), f(399), f(399), f(10)])).toEqual([true, true, true, true, true, false, false]);
  });

  // An added 20 000-line file used to spend the whole budget while staying collapsed itself, so
  // every file after it started collapsed too.
  it("spends nothing on a large file that starts collapsed", () => {
    expect(startOpen([f(20000), f(5), f(400), f(401)])).toEqual([false, true, true, false]);
  });
});
