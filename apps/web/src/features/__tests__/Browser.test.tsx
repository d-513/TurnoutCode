import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { BrowserPanel } from "../blocks/BrowserPanel";
import { BlockView } from "../blocks/BlockView";
import { browserLine, framePoint, hostOf, keyMessage, modifierBits } from "../blocks/browserView";
import { setToken } from "../../api/client";
import { appStore, handleServerEvent, resetAppStore } from "../../store/app";
import { block, mockFetch, project } from "../../test/fixtures";
import type { BrowserState } from "../../bindings";

const state = (o: Partial<BrowserState> = {}): BrowserState => ({ url: "http://localhost:3000/login", title: "Login", taken_over: false, ...o });

class FakeSocket {
  static all: FakeSocket[] = [];
  static OPEN = 1;
  readyState = 1;
  binaryType = "";
  sent: string[] = [];
  onopen: (() => void) | null = null;
  onclose: (() => void) | null = null;
  onmessage: ((m: { data: unknown }) => void) | null = null;
  closed = false;
  constructor(public url: string) {
    FakeSocket.all.push(this);
  }
  send(s: string) {
    this.sent.push(s);
  }
  close() {
    this.closed = true;
  }
}

let revoked: string[] = [];
let n = 0;

beforeEach(() => {
  setToken("t");
  resetAppStore();
  FakeSocket.all = [];
  revoked = [];
  n = 0;
  vi.stubGlobal("WebSocket", FakeSocket);
  URL.createObjectURL = () => `blob:frame-${++n}`;
  URL.revokeObjectURL = (u: string) => void revoked.push(u);
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

const sock = () => FakeSocket.all[FakeSocket.all.length - 1];
const frame = () => act(() => sock().onmessage!({ data: new Uint8Array([1, 2, 3]).buffer }));
const text = (m: object) => act(() => sock().onmessage!({ data: JSON.stringify(m) }));

describe("browser view helpers", () => {
  it("maps a pointer to frame pixels and refuses one outside", () => {
    const rect = { left: 100, top: 50, width: 400, height: 200 };
    expect(framePoint(rect, { width: 800, height: 400 }, 300, 150)).toEqual({ x: 400, y: 200 });
    expect(framePoint(rect, { width: 800, height: 400 }, 99, 150)).toBeNull();
    expect(framePoint(rect, { width: 0, height: 0 }, 300, 150)).toBeNull();
  });
  it("names modifiers and keys the way the node wants them", () => {
    expect(modifierBits({ altKey: true, ctrlKey: false, metaKey: false, shiftKey: true })).toBe(9);
    expect(keyMessage("down", { key: "a", code: "KeyA", altKey: false, ctrlKey: true, metaKey: false, shiftKey: false })).toEqual({ type: "key", kind: "down", key: "a", code: "KeyA", modifiers: 2 });
  });
  it("says host and title", () => {
    expect(hostOf("http://localhost:3000/x")).toBe("localhost:3000");
    expect(browserLine(state())).toBe("localhost:3000, Login");
    expect(browserLine(state({ title: "" }))).toBe("localhost:3000");
  });
});

describe("store", () => {
  it("keeps the browser of an open chat and drops it when it closes", () => {
    const b = block({ id: "b1" });
    appStore.set((s) => ({ ...s, details: { b1: { block: b, dependencies: [], lease: null, workspace: null, pr: null, live: [], pins: [], browser: null } } }));
    handleServerEvent({ type: "browser_changed", block_id: "b1", state: state() });
    expect(appStore.get().details.b1.browser?.title).toBe("Login");
    handleServerEvent({ type: "browser_changed", block_id: "b1", state: null });
    expect(appStore.get().details.b1.browser).toBeNull();
    handleServerEvent({ type: "browser_changed", block_id: "other", state: state() }); // not open: ignored
  });
});

describe("BrowserPanel", () => {
  it("shows frames, revokes old ones and closes the socket", () => {
    const { unmount } = render(<BrowserPanel blockId="b1" browser={state()} />);
    expect(sock().url).toContain("/blocks/b1/browser");
    frame();
    expect((screen.getByRole("img") as HTMLImageElement).src).toBe("blob:frame-1");
    frame();
    expect((screen.getByRole("img") as HTMLImageElement).src).toBe("blob:frame-2");
    expect(revoked).toEqual(["blob:frame-1"]);
    unmount();
    expect(sock().closed).toBe(true);
    expect(revoked).toContain("blob:frame-2");
  });

  it("sends nothing from the picture until taken over, then maps input", async () => {
    const { rerender } = render(<BrowserPanel blockId="b1" browser={state()} />);
    act(() => sock().onopen!());
    text({ type: "size", width: 800, height: 400 });
    frame();
    const img = screen.getByRole("img");
    img.getBoundingClientRect = () => ({ left: 0, top: 0, width: 400, height: 200, right: 400, bottom: 200, x: 0, y: 0, toJSON() {} });
    fireEvent.pointerDown(img, { clientX: 100, clientY: 50 });
    expect(sock().sent).toEqual([]);

    await userEvent.click(screen.getByRole("button", { name: "Take over" }));
    expect(JSON.parse(sock().sent[0])).toEqual({ type: "take" });

    rerender(<BrowserPanel blockId="b1" browser={state({ taken_over: true })} />);
    const img2 = screen.getByRole("img");
    img2.getBoundingClientRect = img.getBoundingClientRect;
    fireEvent.pointerDown(img2, { clientX: 100, clientY: 50, button: 0, detail: 1 });
    expect(JSON.parse(sock().sent[1])).toMatchObject({ type: "pointer", kind: "down", x: 200, y: 100, button: "left", clicks: 1 });
    fireEvent.keyDown(img2, { key: "Enter", code: "Enter" });
    expect(JSON.parse(sock().sent[2])).toMatchObject({ type: "key", kind: "down", key: "Enter" });
    fireEvent.wheel(img2, { clientX: 200, clientY: 100, deltaY: 40 });
    expect(JSON.parse(sock().sent[3])).toEqual({ type: "wheel", x: 400, y: 200, dx: 0, dy: 40 });

    await userEvent.click(screen.getByRole("button", { name: "Give back" }));
    expect(JSON.parse(sock().sent.at(-1)!)).toEqual({ type: "give_back" });
  });
});

describe("BlockView browser", () => {
  const open = (browser: BrowserState | null) => {
    const b = block({ id: "b1", status: "running" });
    mockFetch({
      "GET /blocks/b1": () => ({ block: b, dependencies: [], lease: null, workspace: null, pr: null, live: [], pins: [], browser }),
      "GET /blocks/b1/events": () => [],
      "GET /projects": () => [project()],
      "GET /nodes": () => [],
    });
  };

  it("is a tab of its own, full size, and says so when the agent closed it", async () => {
    open(state());
    render(<BlockView blockId="b1" tab="browser" />);
    expect(await screen.findByRole("region", { name: "Browser" })).toBeTruthy();
    expect(FakeSocket.all.length).toBe(1);
    // As a tab it can go into split view with the chat.
    await userEvent.click(screen.getByRole("button", { name: "Split view" }));
    expect(window.location.hash).toBe("#/blocks/b1?side=browser");
    expect(screen.queryByText(/Beside the chat/i)).toBeNull();
    act(() => handleServerEvent({ type: "browser_changed", block_id: "b1", state: null }));
    expect(screen.queryByRole("region", { name: "Browser" })).toBeNull();
    expect(screen.getByText("No browser")).toBeTruthy();
  });

  it("stands beside the conversation, can go full size or away, and is not opened by the chat alone", async () => {
    open(state());
    const { unmount } = render(<BlockView blockId="b1" tab="session" />);
    await screen.findByTestId("chat-facts");
    expect(FakeSocket.all.length).toBe(0);
    unmount();
    render(<BlockView blockId="b1" tab="session" side="browser" />);
    expect(await screen.findByRole("region", { name: "Browser" })).toBeTruthy();
    expect(screen.getByRole("separator", { name: /Width of the browser pane/ })).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Full size" }));
    expect(window.location.hash).toBe("#/blocks/b1/browser");
    await userEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(window.location.hash).toBe("#/blocks/b1");
  });

  it("fits the page whole, or shows it at its own size", async () => {
    render(<BrowserPanel blockId="b1" browser={state()} />);
    act(() => {
      sock().onopen?.();
      sock().onmessage?.({ data: JSON.stringify({ type: "size", width: 1280, height: 800 }) });
    });
    const zoom = screen.getByRole("button", { name: "Fit, 100%" });
    expect(zoom.getAttribute("aria-pressed")).toBe("false");
    await userEvent.click(zoom);
    expect(screen.getByRole("button", { name: "Actual size" }).getAttribute("aria-pressed")).toBe("true");
    expect(localStorage.getItem("turnout.zoom.browser")).toBe("actual");
    await userEvent.click(screen.getByRole("button", { name: "Actual size" }));
    expect(localStorage.getItem("turnout.zoom.browser")).toBe("fit");
  });
});
