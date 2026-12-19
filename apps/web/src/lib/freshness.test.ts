import { describe, expect, it } from "vitest";
import { entryScript, newBuild } from "./freshness";

const page = (hash: string) =>
  `<!doctype html><html><head><link rel="manifest" href="/manifest.webmanifest" /><script type="module" crossorigin src="/assets/index-${hash}.js"></script><link rel="stylesheet" crossorigin href="/assets/index-x.css"></head></html>`;

describe("a new build", () => {
  it("is known by the script the start page starts", () => {
    expect(entryScript(page("abc123"))).toBe("/assets/index-abc123.js");
    expect(entryScript("<html>dev server</html>")).toBeNull();
  });
  it("is there when the page served now starts another one", async () => {
    expect(await newBuild("/assets/index-abc123.js", async () => page("def456"))).toBe(true);
    expect(await newBuild("/assets/index-abc123.js", async () => page("abc123"))).toBe(false);
  });
  it("is never guessed: unknown running build, an odd page, or no answer", async () => {
    expect(await newBuild(null, async () => page("def456"))).toBe(false);
    expect(await newBuild("/assets/index-abc123.js", async () => "<html></html>")).toBe(false);
    expect(await newBuild("/assets/index-abc123.js", () => Promise.reject(new Error("offline")))).toBe(false);
  });
});
