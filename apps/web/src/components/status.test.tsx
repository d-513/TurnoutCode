import { render } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import type { BlockStatus } from "../bindings";
import { inInk } from "../lib/format";
import { StatusDot, StatusMark } from "./status";

/** What a chat's mark is made of: the moving bar, the filled square, the cross, or nothing at all. */
function shape(status: BlockStatus) {
  const { container } = render(<StatusMark status={status} />);
  const mark = container.firstElementChild!.firstElementChild;
  if (!mark) return "none";
  if (mark.tagName === "svg") return mark.querySelector("rect") ? "bar" : mark.querySelector("path")!.getAttribute("d")!.split("M").length > 2 ? "cross" : "check";
  return mark.className.includes("bg-warn") ? "filled" : mark.className.includes("rounded-full") ? "dot" : "other";
}

describe("StatusMark", () => {
  it("marks only what works, waits for you or failed, each by its own shape", () => {
    expect(shape("running")).toBe("bar");
    expect(shape("needs_approval")).toBe("filled");
    expect(shape("failed")).toBe("cross");
  });

  it("gives the quiet states a small grey dot: no check, dash, open square or empty slot", () => {
    for (const s of ["completed", "stopped", "planned", "blocked", "queued_for_lease"] as const) {
      expect(shape(s)).toBe("dot");
      // Still named for screen readers and the hint.
      const { container } = render(<StatusMark status={s} />);
      expect(container.firstElementChild!.getAttribute("aria-label")).toBeTruthy();
    }
  });

  it("leaves no empty slot before a word", () => {
    const { container } = render(<StatusDot status="stopped" showLabel />);
    expect(container.textContent).toBe("Stopped");
    expect(container.querySelector("[role=img]")).toBeNull();
  });

  it("never says Answered: an answered chat keeps only its grey dot", () => {
    const { container } = render(<StatusDot status="completed" showLabel />);
    expect(container.textContent).toBe("");
    expect(shape("completed")).toBe("dot");
    expect(container.querySelector("[title]")).toBeNull();
  });

  it("softens the needs-you mark with rounded corners and tints labelled loud states", () => {
    const { container: markWrap } = render(<StatusMark status="needs_approval" />);
    const mark = markWrap.firstElementChild!.firstElementChild!;
    expect(mark.className).toContain("rounded-[2.5px]");
    expect(mark.className).toContain("bg-warn");

    const { container: dotWrap } = render(<StatusDot status="needs_approval" showLabel />);
    expect(dotWrap.firstElementChild!.className).toContain("rounded-full");
    expect(dotWrap.firstElementChild!.className).toContain("bg-warn/10");
    expect(dotWrap.textContent).toBe("Needs you");
  });
});

describe("inInk", () => {
  it("is ink for what goes on or wants something, grey for what is answered, stopped or not begun", () => {
    for (const s of ["running", "queued_for_lease", "needs_approval", "failed"] as const) expect(inInk(s)).toBe(true);
    for (const s of ["completed", "stopped", "planned", "blocked"] as const) expect(inInk(s)).toBe(false);
  });
});
