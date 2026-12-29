import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { AppScreen } from "../apps/AppScreen";
import { AppsView } from "../apps/AppsView";
import { setToken } from "../../api/client";
import { appStore, resetAppStore } from "../../store/app";
import { mockFetch, project } from "../../test/fixtures";
import type { AppRun, DesktopState, ProjectApps } from "../../bindings";

const made: FakeRfb[] = [];
class FakeRfb extends EventTarget {
  viewOnly = false;
  showDotCursor = false;
  scaleViewport = false;
  clipViewport = false;
  resizeSession = true;
  background = "";
  qualityLevel = 6;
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

const desktopState = (o: Partial<DesktopState> = {}): DesktopState => ({
  mode: "isolated",
  width: 1280,
  height: 800,
  scale: 1,
  windows: [{ id: 5, app: "demo", title: "Demo Window", focused: true }],
  taken_over: false,
  ...o,
});

const guiRun = (o: Partial<AppRun> = {}): AppRun => ({
  id: "r1",
  project_id: "p1",
  branch: "main",
  node_id: "n1",
  command: "desktop",
  kind: "service",
  line: "cargo run --bin demo",
  state: "running",
  started_at: Date.now() - 5000,
  output_len: 12,
  gui: true,
  desktop: desktopState(),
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

describe("AppScreen", () => {
  it("streams VNC over /apps/runs/{id}/screen, toggles Take control, focuses windows, and captures screenshots", async () => {
    const calls = mockFetch({
      "POST /apps/runs/r1/desktop/take": (body) =>
        desktopState({ taken_over: (body as { taken: boolean }).taken }),
    });
    const { unmount } = render(
      <AppScreen runId="r1" command="desktop" desktop={desktopState()} offline={false} />,
    );
    await vi.waitFor(() => expect(made).toHaveLength(1));
    const r = made[0];
    expect(r.url).toContain("/apps/runs/r1/screen");
    expect(r.viewOnly).toBe(true);
    expect(r.scaleViewport).toBe(true);

    const box = screen.getByTestId("app-screen");
    expect(box.getAttribute("data-cursor")).toBe("default");
    act(() => void r.dispatchEvent(new Event("connect")));
    expect(box.getAttribute("data-cursor")).toBe("crosshair");

    // Take control toggles interactive mouse/keyboard testing immediately from API response.
    await userEvent.click(screen.getByRole("button", { name: "Take control" }));
    const take = calls.mock.calls.find(([u]) => String(u).includes("/apps/runs/r1/desktop/take"))!;
    expect(JSON.parse(String(take[1]!.body))).toEqual({ taken: true, focus: null });
    expect(r.viewOnly).toBe(false);
    expect(r.showDotCursor).toBe(true);
    expect(box.getAttribute("data-cursor")).toBe("remote");
    expect(screen.getByRole("button", { name: "Stop control" })).toBeTruthy();

    // Clicking a window button focuses it while keeping control state.
    await userEvent.click(screen.getByRole("button", { name: "Demo Window" }));
    expect(JSON.parse(String(calls.mock.calls.at(-1)![1]!.body))).toEqual({ taken: true, focus: 5 });

    // Stop control returns to view-only and enables screenshot capture.
    await userEvent.click(screen.getByRole("button", { name: "Stop control" }));
    expect(r.viewOnly).toBe(true);
    await userEvent.click(screen.getByRole("button", { name: "Screenshot" }));
    expect(screen.getByTestId("capture-dimensions").textContent).toBe("1280×800");
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByTestId("capture-overlay")).toBeNull();

    // Full screen toggle + Esc closes expanded mode when view-only.
    await userEvent.click(screen.getByRole("button", { name: "Full screen" }));
    expect(screen.getByRole("button", { name: "Exit full screen" })).toBeTruthy();
    await userEvent.keyboard("{Escape}");
    expect(screen.getByRole("button", { name: "Full screen" })).toBeTruthy();

    unmount();
    expect(r.disconnected).toBe(true);
  });

  it("shows an honest offline message and disables Take control when offline", () => {
    render(<AppScreen runId="r1" command="desktop" desktop={desktopState()} offline={true} />);
    expect(screen.getByText(/The screen needs the Hub/)).toBeTruthy();
    expect(screen.getByRole("button", { name: "Take control" })).toHaveProperty("disabled", true);
    expect(made).toHaveLength(0);
  });
});

describe("AppsView with GUI command", () => {
  it("opens a GUI run straight into the interactive screen viewer and switches between Screen, Output, and Both", async () => {
    const p = project({ id: "p1", name: "demo", default_branch: "main" });
    appStore.set((s) => ({ ...s, projects: [p], nodes: [] }));
    const projectApps: ProjectApps = {
      branches: [
        {
          branch: "main",
          default: true,
          node_id: "n1",
          preferred_node_id: null,
          busy: null,
          commands: [
            {
              name: "desktop",
              run: "cargo run --bin demo",
              kind: "service",
              gui: true,
              width: 1280,
              height: 800,
              description: "Graphical desktop demo",
            },
          ],
          config_error: null,
          runs: [guiRun()],
          chats: [],
        },
      ],
    };
    mockFetch({
      "GET /projects/p1/apps": () => projectApps,
      "GET /projects/p1/graph": () => ({ lanes: [] }),
      "GET /apps/runs/r1/output": () => ({ start: 0, text: "gui started\n" }),
      "GET /settings": () => ({ preview_domain: "turnout.local" }),
    });

    render(<AppsView projectId="p1" branch="main" />);

    const openBtn = await screen.findByRole("button", { name: /Open screen/i });
    expect(openBtn.textContent).toContain("Demo Window");
    expect(screen.getByText("1280×800")).toBeTruthy();

    await userEvent.click(openBtn);
    expect(await screen.findByRole("region", { name: "desktop screen" })).toBeTruthy();
    await vi.waitFor(() => expect(made).toHaveLength(1));

    // Switch to Output tab: shows terminal output and hides VNC viewer.
    await userEvent.click(screen.getByRole("tab", { name: "Output" }));
    expect(screen.queryByRole("region", { name: "desktop screen" })).toBeNull();
    expect(await screen.findByText("gui started")).toBeTruthy();

    // Switch to Both tab: shows Screen and Output together.
    await userEvent.click(screen.getByRole("tab", { name: "Both" }));
    expect(await screen.findByRole("region", { name: "desktop screen" })).toBeTruthy();
    expect(screen.getByText("gui started")).toBeTruthy();
  });
});
