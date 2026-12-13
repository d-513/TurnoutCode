// Inputs come from components/form, so they all look and behave the same. This fails when a
// stock control or a native dialog shows up anywhere else.
import { describe, expect, it } from "vitest";

const sources = import.meta.glob("../**/*.tsx", { query: "?raw", import: "default", eager: true }) as Record<string, string>;

const STOCK: [RegExp, string][] = [
  [/<(input|select|textarea|option|datalist)[\s>]/, "use a component from components/form"],
  [/<(details|summary|dialog|progress|meter)[\s>]/, "use a button with aria-expanded, Modal or Spinner"],
  [/type="(checkbox|radio|range|date|time|color|file)"/, "use Checkbox, RadioCards, FileInput, …"],
  [/(?:^|[^\w.])(?:window\.)?(confirm|alert|prompt)\(["'`]/m, "use Modal or notify()"],
];

/** File → why it may keep one. */
const ALLOWED: Record<string, string> = {};

describe("stock controls", () => {
  it("only live in components/form", () => {
    const found: string[] = [];
    for (const [path, text] of Object.entries(sources)) {
      const file = path.replace(/^\.\.\//, "");
      if (file.startsWith("components/form/") || file.includes(".test.") || ALLOWED[file]) continue;
      const code = text.replace(/\/\*[^]*?\*\//g, "").replace(/(^|\s)\/\/.*$/gm, "");
      for (const [re, instead] of STOCK) {
        const m = code.match(re);
        if (m) found.push(`${file}: ${m[0].trim()} (${instead})`);
      }
    }
    expect(found).toEqual([]);
  });

  it("looks at the real sources", () => {
    expect(Object.keys(sources).length).toBeGreaterThan(30);
    expect(STOCK[0][0].test(sources["../components/form/text.tsx"])).toBe(true);
  });
});
