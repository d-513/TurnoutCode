import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { goBack, goForward, historyKeys, onAddressChange, replaceHash, resetHistoryForTests, startHistory, useHistorySteps } from "./history";
import { act, renderHook } from "@testing-library/react";

// jsdom's history has no traversal events we can wait on reliably; steps are driven by hand as a browser would.
const visit = (hash: string) => {
  history.pushState(null, "", hash);
  onAddressChange();
};
const traverse = (n: number) => {
  // What a browser does on Back: the entry it lands on keeps the stamp it was given.
  history.replaceState({ turnout: n }, "", location.href);
  onAddressChange();
};

describe("history steps", () => {
  beforeEach(() => {
    resetHistoryForTests();
    history.replaceState(null, "", "#/projects");
    sessionStorage.clear();
    startHistory();
  });
  afterEach(() => resetHistoryForTests());

  it("knows when there is a step back and a step forward", () => {
    const { result } = renderHook(() => useHistorySteps());
    expect(result.current).toEqual({ back: false, forward: false });
    act(() => visit("#/blocks/b1"));
    act(() => visit("#/blocks/b1/screen"));
    expect(result.current).toEqual({ back: true, forward: false });
    act(() => traverse(1));
    expect(result.current).toEqual({ back: true, forward: true });
    act(() => traverse(0));
    expect(result.current).toEqual({ back: false, forward: true });
    // A new step drops what was ahead.
    act(() => visit("#/nodes"));
    expect(result.current).toEqual({ back: true, forward: false });
  });

  it("replaces an address without a step", () => {
    const { result } = renderHook(() => useHistorySteps());
    act(() => visit("#/blocks/b1"));
    act(() => replaceHash("#/blocks/b1?side=screen"));
    expect(location.hash).toBe("#/blocks/b1?side=screen");
    expect(history.state.turnout).toBe(1);
    expect(result.current).toEqual({ back: true, forward: false });
  });

  it("goes back and forward with the buttons, Alt+arrows and the mouse's own buttons", () => {
    const back = vi.spyOn(history, "back").mockImplementation(() => {});
    const forward = vi.spyOn(history, "forward").mockImplementation(() => {});
    const stop = historyKeys();
    goBack();
    expect(back).not.toHaveBeenCalled(); // nothing to go back to
    visit("#/blocks/b1");
    traverse(0);
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", altKey: true }));
    expect(forward).toHaveBeenCalledTimes(1);
    traverse(1);
    window.dispatchEvent(new MouseEvent("mouseup", { button: 3 }));
    expect(back).toHaveBeenCalledTimes(1);
    goForward();
    expect(forward).toHaveBeenCalledTimes(1); // nothing ahead
    stop();
    back.mockRestore();
    forward.mockRestore();
  });

  it("leaves Alt+arrows to a text field", () => {
    const back = vi.spyOn(history, "back").mockImplementation(() => {});
    const stop = historyKeys();
    visit("#/blocks/b1");
    const input = document.createElement("textarea");
    document.body.append(input);
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowLeft", altKey: true, bubbles: true }));
    expect(back).not.toHaveBeenCalled();
    input.remove();
    stop();
    back.mockRestore();
  });

  it("never shows a phantom Back button when relaunched with a single history entry", () => {
    resetHistoryForTests();
    history.replaceState({ turnout: 4 }, "", "#/projects");
    const len = Object.getOwnPropertyDescriptor(History.prototype, "length");
    Object.defineProperty(history, "length", { configurable: true, get: () => 1 });
    startHistory();
    const { result } = renderHook(() => useHistorySteps());
    expect(result.current).toEqual({ back: false, forward: false });
    if (len) Object.defineProperty(history, "length", len);
    else delete (history as unknown as Record<string, unknown>).length;
  });
});
