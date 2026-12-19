import { describe, expect, it, vi } from "vitest";
import { act, render } from "@testing-library/react";
import { rowTop, VirtualRows } from "./parts";

describe("VirtualRows", () => {
  it("knows a scroll offset only by its row", () => {
    expect(rowTop(0, 22)).toBe(0);
    expect(rowTop(21.5, 22)).toBe(1);
    expect(rowTop(22, 22)).toBe(22);
    expect(rowTop(30, 22)).toBe(23);
  });

  // Every scroll event used to draw every row again: the Explorer's cost per frame of scrolling.
  it("draws a row once while it stays near the viewport", () => {
    const draw = vi.fn((i: number, style: React.CSSProperties) => (
      <div key={i} style={style}>
        {i}
      </div>
    ));
    const { container } = render(<VirtualRows count={2000} rowHeight={22} render={draw} style={{ height: 400 }} />);
    const list = container.firstElementChild as HTMLDivElement;
    Object.defineProperty(list, "clientHeight", { value: 400, configurable: true });
    const scroll = (top: number) =>
      act(() => {
        list.scrollTop = top;
        list.dispatchEvent(new Event("scroll"));
      });
    scroll(0);
    const once = draw.mock.calls.length;
    expect(once).toBeGreaterThan(0);
    scroll(5);
    scroll(60);
    scroll(100);
    expect(draw.mock.calls.length).toBe(once);
    // Far away: new rows only, each drawn once.
    scroll(5000);
    const drawn = draw.mock.calls.map(([i]) => i);
    expect(new Set(drawn).size).toBe(drawn.length);
    expect(container.textContent).toContain(String(Math.floor(5000 / 22)));
  });
});
