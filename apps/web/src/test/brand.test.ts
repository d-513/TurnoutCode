import { readFileSync } from "node:fs";
import { expect, it } from "vitest";

it("draws the same mark as brand/mark.svg", () => {
  const shapes = (file: string) => {
    const s = readFileSync(file, "utf8");
    const mark = file.endsWith(".tsx") ? /function TurnoutMark[\s\S]*?\n}/.exec(s)![0] : s;
    return [...mark.matchAll(/ (d|cx|cy|r)="([^"]+)"/g)].map((m) => m[0]);
  };
  const source = shapes("../../brand/mark.svg");
  expect(source).toHaveLength(5);
  expect(shapes("src/components/icons.tsx")).toEqual(source);
});
