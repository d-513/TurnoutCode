// Hover and focus answer at once (DESIGN.md): colour, fill, outline and buttons that show on hover
// never fade. Only motion (a chevron turning, a sheet coming in) is given a duration.
import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";

const sources = import.meta.glob("../**/*.tsx", { query: "?raw", import: "default", eager: true }) as Record<string, string>;

/** Transitions that are motion: they may take time. */
const MOTION = /^transition-(transform|\[(transform|width|height|translate|rotate|scale)(,(transform|width|height|translate|rotate|scale))*\])$/;

/** Class strings that fade something on hover or focus: a transition that is not motion, with a duration. */
function fades(classes: string): string | null {
  const tokens = classes.split(/\s+/);
  const fade = tokens.find((t) => /^transition(-|$)/.test(t) && !MOTION.test(t));
  const time = tokens.find((t) => /^(duration|delay)-/.test(t));
  return fade && time ? `${fade} ${time}` : null;
}

describe("hover", () => {
  it("knows a fade from motion", () => {
    expect(fades("text-faint transition-colors duration-150 hover:text-fg")).toBe("transition-colors duration-150");
    expect(fades("opacity-0 transition-[opacity,color] duration-100 group-hover:opacity-100")).toBe("transition-[opacity,color] duration-100");
    expect(fades("shrink-0 transition-transform duration-150")).toBeNull();
    expect(fades("transition-[width] duration-200 ease-snappy")).toBeNull();
    expect(fades("hover:bg-fg/[0.05]")).toBeNull();
  });

  it("takes no time unless a duration is given", () => {
    const css = readFileSync("src/index.css", "utf8");
    expect(css).toMatch(/--default-transition-duration:\s*0s;/);
  });

  it("never fades in the components", () => {
    const found: string[] = [];
    for (const [path, text] of Object.entries(sources)) {
      if (path.includes(".test.")) continue;
      for (const [, s] of text.matchAll(/["'`]([^"'`\n]*transition[^"'`\n]*)["'`]/g)) {
        const f = fades(s);
        if (f) found.push(`${path.replace(/^\.\.\//, "")}: ${f}`);
      }
    }
    expect(found).toEqual([]);
  });
});
