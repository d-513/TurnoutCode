import { render } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import type { BlockStatus } from "../bindings";
import { inInk } from "../lib/format";
import { StatusMark } from "./status";

/** What a chat's mark is made of: a line drawing (check, cross), a filled or open square, or the moving bar. */
function shape(status: BlockStatus) {
  const { container } = render(<StatusMark status={status} />);
  const mark = container.firstElementChild!.firstElementChild!;
  if (mark.tagName === "svg") {
    if (mark.querySelector("rect")) return "bar";
    return mark.querySelector("path")!.getAttribute("d")!.split("M").length > 2 ? "cross" : "check";
  }
  return mark.className.includes("bg-warn") ? "filled" : "open";
}

describe("StatusMark", () => {
  it("tells every state apart by shape, never by a dash", () => {
    expect(shape("completed")).toBe("check");
    expect(shape("failed")).toBe("cross");
    expect(shape("needs_approval")).toBe("filled");
    expect(shape("running")).toBe("bar");
    for (const s of ["planned", "blocked", "queued_for_lease", "stopped"] as const) expect(shape(s)).toBe("open");
  });

  it("draws nothing as a bare line", () => {
    for (const s of ["completed", "stopped", "planned", "failed", "needs_approval", "running"] as const) {
      const { container } = render(<StatusMark status={s} />);
      expect(container.querySelector(".border-t")).toBeNull();
    }
  });
});

describe("inInk", () => {
  it("is ink for what goes on or wants something, grey for what is over or not begun", () => {
    for (const s of ["running", "queued_for_lease", "needs_approval", "failed"] as const) expect(inInk(s)).toBe(true);
    for (const s of ["completed", "stopped", "planned", "blocked"] as const) expect(inInk(s)).toBe(false);
  });
});
