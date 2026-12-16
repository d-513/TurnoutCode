import { describe, expect, it } from "vitest";
import { render } from "@testing-library/react";
import { fitHeight } from "./text";
import { PromptArea } from "./prompt";
import { readFileSync } from "node:fs";

describe("fitHeight", () => {
  it("is as tall as the text and does not scroll while it fits", () => {
    expect(fitHeight(48, 200)).toEqual({ height: 48, scroll: false });
    expect(fitHeight(200, 200)).toEqual({ height: 200, scroll: false });
  });

  it("does not scroll for the pixel that rounding adds to a line", () => {
    // 9 lines of 22.75px = 204.75px, which `scrollHeight` reports as 205 against a room of 204.
    expect(fitHeight(205, 204)).toEqual({ height: 204, scroll: false });
  });

  it("stops growing at the maximum and scrolls only when the text is taller than that", () => {
    expect(fitHeight(202, 200)).toEqual({ height: 200, scroll: true });
    expect(fitHeight(900, 200)).toEqual({ height: 200, scroll: true });
  });
});

describe("PromptArea", () => {
  it("never shows a scrollbar for text that fits, and is not squeezed by a flex parent", () => {
    const { getByLabelText } = render(<PromptArea value="one line" onValue={() => {}} onSubmit={() => {}} />);
    const area = getByLabelText("Prompt") as HTMLTextAreaElement;
    expect(area.style.overflowY).toBe("hidden");
    // A `flex-1` or `min-h-0` item takes its height from the flex line and ignores the one we set.
    expect(area.className).not.toMatch(/flex-1|min-h-0/);
  });

  it("never scrolls sideways", () => {
    const { getByLabelText } = render(<PromptArea value="" placeholder="Ask" onValue={() => {}} onSubmit={() => {}} />);
    expect((getByLabelText("Prompt") as HTMLTextAreaElement).style.overflowX).toBe("hidden");
    // WebKitGTK makes a placeholder the box's width times the page zoom; without the cap a zoomed desktop app
    // gets a sideways scrollbar under every empty message bar.
    const css = readFileSync("src/index.css", "utf8");
    expect(css).toMatch(/textarea::placeholder\s*\{\s*max-width:\s*100%;/);
  });
});
