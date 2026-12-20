import { describe, expect, it } from "vitest";
import { fitSize, zoomWords } from "./fit";
import { clampPane } from "./SidePane";

describe("fit", () => {
  it("shows the whole picture in proportion, never larger than it is", () => {
    expect(fitSize({ width: 640, height: 800 }, { width: 1280, height: 800 }, "fit")).toEqual({ width: 640, height: 400, scale: 0.5 });
    expect(fitSize({ width: 2000, height: 400 }, { width: 1280, height: 800 }, "fit")).toEqual({ width: 640, height: 400, scale: 0.5 });
    expect(fitSize({ width: 3000, height: 3000 }, { width: 1280, height: 800 }, "fit")).toEqual({ width: 1280, height: 800, scale: 1 });
  });
  it("keeps its own size when asked or before the room is known", () => {
    expect(fitSize({ width: 100, height: 100 }, { width: 1280, height: 800 }, "actual").scale).toBe(1);
    expect(fitSize({ width: 0, height: 0 }, { width: 1280, height: 800 }, "fit").width).toBe(1280);
  });
  it("says how it is shown", () => {
    expect(zoomWords("fit", 0.634)).toBe("Fit, 63%");
    expect(zoomWords("actual", 0.5)).toBe("Actual size");
  });
});

describe("side pane width", () => {
  it("leaves the chat its room and the pane its own", () => {
    expect(clampPane(900, 1200)).toBe(840);
    expect(clampPane(100, 1200)).toBe(320);
    expect(clampPane(500, 1200)).toBe(500);
    expect(clampPane(500, 500)).toBe(320);
  });
});
