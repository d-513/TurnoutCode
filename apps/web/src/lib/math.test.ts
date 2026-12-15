import { describe, expect, it } from "vitest";
import { mathMarkdown } from "./math";

describe("formulas", () => {
  it("leaves text without one alone", () => {
    for (const t of [
      "It costs $5 and $10.",
      "Between $5-$10, US$5 or 5$ a month",
      "Pay $5 (or €4) and then $7",
      "Set $HOME and $PATH, e.g. $HOME/bin:$PATH or \"$A\" \"$B\"",
      "`$x$` and ``\\(a`b\\)``",
      "```sh\necho $x$ \\(y\\)\n```",
      "~~~\n$$\nx\n$$\n~~~",
      "- item\n  ```\n  \\[ x \\]\n  ```",
      "```sh\necho $x$ while it is still being wri",
      "A \\[ formula that is still being writ",
      "nothing",
    ])
      expect(mathMarkdown(t)).toBeNull();
  });

  it("understands every way of writing one", () => {
    expect(mathMarkdown("so $x^2$, and \\(y_1\\)!")).toBe("so $x^2$, and $y_1$!");
    expect(mathMarkdown("$$x$$")).toBe("$$\nx\n$$");
    expect(mathMarkdown("$$\nx\n$$")).toBe("$$\nx\n$$");
    expect(mathMarkdown("Then \\[a \\\\ b\\] holds")).toBe("Then \n$$\na \\\\ b\n$$\n holds");
    expect(mathMarkdown("1. First:\n   \\[\n   a\n   \\]\n2. Next")).toBe("1. First:\n   $$\n   a\n   $$\n2. Next");
    expect(mathMarkdown("- \\[a\\]")).toBe("- $$\n  a\n  $$");
    expect(mathMarkdown("> \\[a\\]")).toBe("> $$\n> a\n> $$");
  });

  it("keeps prices and code next to one", () => {
    expect(mathMarkdown("$n$ items at $5 or $10 each")).toBe("$n$ items at \\$5 or \\$10 each");
    expect(mathMarkdown("$5 for $n$ items")).toBe("\\$5 for $n$ items");
    expect(mathMarkdown("`$a$` is \\(a\\)\n\n```\n\\(b\\) $c$\n```\n$d$")).toBe("`$a$` is $a$\n\n```\n\\(b\\) $c$\n```\n$d$");
    expect(mathMarkdown("\\$3 and $x$")).toBe("\\$3 and $x$");
  });
});
