import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { DesktopPanel } from "../blocks/DesktopPanel";
import { BlockView } from "../blocks/BlockView";
import { setToken } from "../../api/client";
import { appStore, handleServerEvent, resetAppStore } from "../../store/app";
import { block, mockFetch, project } from "../../test/fixtures";
import type { DesktopState } from "../../bindings";

/** noVNC, as far as the panel uses it. */
const made: FakeRfb[] = [];
class FakeRfb extends EventTarget {
  viewOnly = false;
  showDotCursor = false;
  scaleViewport = false;
  resizeSession = true;
  background = "";
  qualityLevel = 6;
  compressionLevel = 2;
  disconnected = false;
  focused = 0;
  canvas: HTMLCanvasElement;
  constructor(
    public el: HTMLElement,
    public url: string,
  ) {
    super();
    this.canvas = document.createElement("canvas");
    this.canvas.width = 1280;
    this.canvas.height = 800;
    // Simulate noVNC setting `cursor: none` when wayvnc renders cursor server-side.
    this.canvas.style.cursor = "none";
    this.el.appendChild(this.canvas);
    made.push(this);
  }
  disconnect() {
    this.disconnected = true;
  }
  focus() {
    this.focused++;
  }
}
vi.mock("@novnc/novnc", () => ({ default: FakeRfb }));

const state = (o: Partial<DesktopState> = {}): DesktopState => ({
  mode: "isolated",
  width: 1280,
  height: 800,
  scale: 1,
  windows: [{ id: 5, app: "notes", title: "Notes", focused: true }],
  taken_over: false,
  ...o,
});

beforeEach(() => {
  setToken("t");
  resetAppStore();
  made.length = 0;
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe("store", () => {
  it("keeps the screen of an open chat and drops it when it closes", () => {
    const b = block({ id: "b1" });
    appStore.set((s) => ({ ...s, details: { b1: { block: b, dependencies: [], lease: null, workspace: null, pr: null, live: [], pins: [], browser: null, desktop: null } } }));
    handleServerEvent({ type: "desktop_changed", block_id: "b1", state: state() });
    expect(appStore.get().details.b1.desktop?.windows[0].title).toBe("Notes");
    handleServerEvent({ type: "desktop_changed", block_id: "b1", state: null });
    expect(appStore.get().details.b1.desktop).toBeNull();
  });
});

describe("DesktopPanel", () => {
  it("watches view-only with a visible cursor until taken over, enables dot cursor on take-over, and focuses windows", async () => {
    const calls = mockFetch({ "POST /blocks/b1/desktop/take": (body) => state({ taken_over: (body as { taken: boolean }).taken }) });
    const { rerender, unmount } = render(<DesktopPanel blockId="b1" projectId="p1" desktop={state()} />);
    await vi.waitFor(() => expect(made).toHaveLength(1));
    const r = made[0];
    expect(r.url).toContain("/blocks/b1/vnc");
    expect(r.viewOnly).toBe(true);
    expect(r.scaleViewport).toBe(true);
    const screenBox = screen.getByTestId("screen");
    expect(screenBox.getAttribute("data-cursor")).toBe("default");
    expect(screenBox.className).toContain("[&_canvas]:cursor-default!");

    act(() => void r.dispatchEvent(new Event("connect")));
    expect(screenBox.getAttribute("data-cursor")).toBe("crosshair");
    expect(screenBox.className).toContain("[&_canvas]:cursor-crosshair!");

    await userEvent.click(screen.getByRole("button", { name: "Take over" }));
    const take = calls.mock.calls.find(([u]) => String(u).includes("/desktop/take"))!;
    expect(JSON.parse(String(take[1]!.body))).toEqual({ taken: true, focus: null });
    rerender(<DesktopPanel blockId="b1" projectId="p1" desktop={state({ taken_over: true })} />);
    expect(r.viewOnly).toBe(false);
    expect(r.showDotCursor).toBe(true);
    expect(screenBox.getAttribute("data-cursor")).toBe("remote");
    expect(screen.getByText(/you have it, the agent waits/)).toBeTruthy();

    await userEvent.click(screen.getByRole("button", { name: "Notes" }));
    expect(JSON.parse(String(calls.mock.calls.at(-1)![1]!.body))).toEqual({ taken: true, focus: 5 });

    // Quality preset updates live on the RFB instance without reconnecting.
    expect(r.qualityLevel).toBe(6);
    expect(r.compressionLevel).toBe(2);
    await userEvent.click(screen.getByRole("button", { name: "Balanced" }));
    expect(r.qualityLevel).toBe(9);
    expect(r.compressionLevel).toBe(1);
    expect(made).toHaveLength(1);

    unmount();
    expect(r.disconnected).toBe(true);
  });

  it("shows Host session badge and Pause/Resume agent emergency stop controls in host mode", async () => {
    const calls = mockFetch({
      "POST /blocks/b1/desktop/take": (body) => state({ mode: "host", taken_over: (body as { taken: boolean }).taken }),
    });
    const { rerender } = render(<DesktopPanel blockId="b1" projectId="p1" desktop={state({ mode: "host" })} />);
    await vi.waitFor(() => expect(made).toHaveLength(1));
    expect(screen.getByText("Host session")).toBeTruthy();

    await userEvent.click(screen.getByRole("button", { name: "Pause agent" }));
    const take = calls.mock.calls.find(([u]) => String(u).includes("/desktop/take"))!;
    expect(JSON.parse(String(take[1]!.body))).toEqual({ taken: true, focus: null });

    rerender(<DesktopPanel blockId="b1" projectId="p1" desktop={state({ mode: "host", taken_over: true })} />);
    expect(screen.getByRole("button", { name: "Resume agent" })).toBeTruthy();
    expect(screen.getByRole("status").textContent).toContain("Agent paused");
  });

  it("supports dragging a region screenshot when view-only, full screenshot, Esc cancel, and attaching to chat", async () => {
    const calls = mockFetch({
      "GET /projects/p1/artifacts": () => ({ files: [] }),
      "PUT /projects/p1/artifacts/file": () => ({
        path: "uploads/screen-1280x800.png",
        kind: "image",
        size: 16,
        hash: "h1",
        updated_at: 1,
        title: null,
      }),
    });
    const origGetContext = HTMLCanvasElement.prototype.getContext;
    const origToBlob = HTMLCanvasElement.prototype.toBlob;
    HTMLCanvasElement.prototype.getContext = vi.fn(() => ({ drawImage: vi.fn() })) as unknown as typeof HTMLCanvasElement.prototype.getContext;
    HTMLCanvasElement.prototype.toBlob = vi.fn(function (cb: BlobCallback) {
      cb(new Blob(["png"], { type: "image/png" }));
    });
    try {
      render(<DesktopPanel blockId="b1" projectId="p1" desktop={state()} />);
      await vi.waitFor(() => expect(made).toHaveLength(1));
      const r = made[0];
      act(() => void r.dispatchEvent(new Event("connect")));

      // Mock canvas & stage rects (640×400 scaled 0.5 from 1280×800).
      const stage = screen.getByTestId("screen").parentElement!;
      vi.spyOn(stage, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 0, 640, 400));
      vi.spyOn(r.canvas, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 0, 640, 400));

      // Drag from (100, 50) to (300, 200) -> 400×300 native framebuffer pixels.
      act(() => {
        r.canvas.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, button: 0, clientX: 100, clientY: 50 }));
      });
      act(() => {
        r.canvas.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, button: 0, clientX: 300, clientY: 200 }));
      });
      act(() => {
        r.canvas.dispatchEvent(new PointerEvent("pointerup", { bubbles: true, button: 0, clientX: 300, clientY: 200 }));
      });

      expect(screen.getByTestId("capture-dimensions").textContent).toBe("400×300");
      expect(screen.getByRole("toolbar", { name: "Screenshot actions" })).toBeTruthy();

      // Escape cancels selection.
      await userEvent.keyboard("{Escape}");
      expect(screen.queryByTestId("capture-overlay")).toBeNull();

      // Header Screenshot selects full screen and attaches to chat.
      await userEvent.click(screen.getByRole("button", { name: "Screenshot" }));
      expect(screen.getByTestId("capture-dimensions").textContent).toBe("1280×800");
      await userEvent.click(screen.getByRole("button", { name: "Attach to chat" }));
      await vi.waitFor(() =>
        expect(calls.mock.calls.some(([u, init]) => String(u).includes("/artifacts/file") && init?.method === "PUT")).toBe(true),
      );
      expect(screen.queryByTestId("capture-overlay")).toBeNull();
    } finally {
      HTMLCanvasElement.prototype.getContext = origGetContext;
      HTMLCanvasElement.prototype.toBlob = origToBlob;
    }
  });
});

describe("BlockView screen", () => {
  it("is a tab of its own, full size, that can go beside the chat", async () => {
    const b = block({ id: "b1", status: "running" });
    mockFetch({
      "GET /blocks/b1": () => ({ block: b, dependencies: [], lease: null, workspace: null, pr: null, live: [], pins: [], browser: null, desktop: state() }),
      "GET /blocks/b1/events": () => [],
      "GET /projects": () => [project()],
      "GET /nodes": () => [],
    });
    render(<BlockView blockId="b1" tab="screen" />);
    expect(await screen.findByRole("region", { name: "Screen" })).toBeTruthy();
    await vi.waitFor(() => expect(made).toHaveLength(1));
    await userEvent.click(screen.getByRole("button", { name: "Split view" }));
    expect(window.location.hash).toBe("#/blocks/b1?side=screen");
    expect(screen.queryByText(/Beside the chat/i)).toBeNull();
  });
});
