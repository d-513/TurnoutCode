// macOS ignores case in file names: with `diff.ts` next to `Diff.tsx`, importing "./Diff" loads
// `diff.ts` there and the app stays black, while Linux works. This catches it everywhere.
import { expect, it } from "vitest";

it("no two modules differ only by case or extension", () => {
  const files = Object.keys(import.meta.glob("../**/*.{ts,tsx}"));
  expect(files.length).toBeGreaterThan(30);
  const seen = new Map<string, string>();
  const clashes: string[] = [];
  for (const f of files) {
    const key = f.replace(/\.tsx?$/, "").toLowerCase();
    const other = seen.get(key);
    if (other) clashes.push(`${other} ↔ ${f}`);
    seen.set(key, f);
  }
  expect(clashes).toEqual([]);
});
