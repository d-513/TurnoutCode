import { describe, expect, it } from "vitest";
import { render } from "@testing-library/react";
import { fitHeight } from "./text";
import { PromptArea } from "./prompt";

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
  it("never shows a scrollbar for text that fits", () => {
    const { getByLabelText } = render(<PromptArea value="one line" onValue={() => {}} onSubmit={() => {}} />);
    const area = getByLabelText("Prompt") as HTMLTextAreaElement;
    expect(area.style.overflowY).toBe("hidden");
    expect(area.style.overflowX).toBe("hidden");
  });
});
