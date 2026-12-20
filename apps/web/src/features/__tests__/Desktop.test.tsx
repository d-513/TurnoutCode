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
  scaleViewport = false;
  resizeSession = true;
  background = "";
  qualityLevel = 6;
  disconnected = false;
  focused = 0;
  constructor(
    public el: HTMLElement,
    public url: string,
  ) {
    super();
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
  it("watches view-only until taken over, and focuses windows", async () => {
    const calls = mockFetch({ "POST /blocks/b1/desktop/take": (body) => state({ taken_over: (body as { taken: boolean }).taken }) });
    const { rerender, unmount } = render(<DesktopPanel blockId="b1" desktop={state()} />);
    await vi.waitFor(() => expect(made).toHaveLength(1));
    const r = made[0];
    expect(r.url).toContain("/blocks/b1/vnc");
    expect(r.viewOnly).toBe(true);
    expect(r.scaleViewport).toBe(true);
    act(() => void r.dispatchEvent(new Event("connect")));

    await userEvent.click(screen.getByRole("button", { name: "Take over" }));
    const take = calls.mock.calls.find(([u]) => String(u).includes("/desktop/take"))!;
    expect(JSON.parse(String(take[1]!.body))).toEqual({ taken: true, focus: null });
    rerender(<DesktopPanel blockId="b1" desktop={state({ taken_over: true })} />);
    expect(r.viewOnly).toBe(false);
    expect(screen.getByText(/you have it, the agent waits/)).toBeTruthy();

    await userEvent.click(screen.getByRole("button", { name: "Notes" }));
    expect(JSON.parse(String(calls.mock.calls.at(-1)![1]!.body))).toEqual({ taken: true, focus: 5 });

    unmount();
    expect(r.disconnected).toBe(true);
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
    await userEvent.click(screen.getByRole("button", { name: "Beside the chat" }));
    expect(window.location.hash).toBe("#/blocks/b1?side=screen");
  });
});
