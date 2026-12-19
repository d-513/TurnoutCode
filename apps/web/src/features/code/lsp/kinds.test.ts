import { describe, expect, it } from "vitest";
import { CODICONS } from "./codicons";
import { ICONS, iconOfKind, iconOfType, problemsText } from "./kinds";

describe("completion icons", () => {
  it("maps every LSP kind as VS Code does, and every icon has its drawing", () => {
    for (let k = 1; k <= 25; k++) expect(ICONS).toContain(iconOfKind(k));
    expect(iconOfKind(3)).toBe("method"); // Function
    expect(iconOfKind(4)).toBe("method"); // Constructor
    expect(iconOfKind(22)).toBe("struct");
    expect(iconOfKind(20)).toBe("enum-member");
    expect(iconOfKind(9)).toBe("namespace"); // Module
    expect(iconOfKind(undefined)).toBeUndefined();
    expect(iconOfKind(99)).toBeUndefined();
    for (const i of ICONS) expect(CODICONS[i], i).toMatch(/^<path /);
  });

  it("gives the grammar's and the file's words an icon too", () => {
    expect(iconOfType("function")).toBe("method");
    expect(iconOfType("text")).toBe("text");
    expect(iconOfType("type")).toBe("type-parameter");
    expect(iconOfType("odd class")).toBe("class");
    expect(iconOfType(undefined)).toBeUndefined();
  });
});

it("counts problems in words", () => {
  expect(problemsText(0, 0)).toBeNull();
  expect(problemsText(1, 0)).toBe("1 error");
  expect(problemsText(2, 1)).toBe("2 errors, 1 warning");
  expect(problemsText(0, 3)).toBe("3 warnings");
});
