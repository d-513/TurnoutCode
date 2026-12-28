import { afterEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { BackgroundBar } from "./BackgroundBar";
import type { BgCommand } from "../../bindings";
import type { TimelineItem } from "../../lib/timeline";
import { api } from "../../api/client";

const bgCmd = (overrides: Partial<BgCommand> = {}): BgCommand => ({
  id: "bg-1",
  command: "npm run dev",
  cwd: "",
  status: "running",
  exit_code: null,
  signal: null,
  started_at: Date.now() - 5000,
  ended_at: null,
  ...overrides,
});

const nativeBg = (id = "tc-1", cmd = "cargo watch", output = "compiling..."): TimelineItem => ({
  id,
  ids: [id],
  seq: 1,
  rev: 1,
  at: Date.now(),
  kind: "tool",
  payload: {
    type: "tool_call",
    tool_call_id: id,
    title: cmd,
    status: "background",
    raw: { kind: "execute", rawInput: { command: cmd } },
  },
  live: { output },
});

describe("BackgroundBar", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("renders nothing when no background commands are running", () => {
    const { container } = render(
      <BackgroundBar blockId="b1" commands={[bgCmd({ status: "exited", exit_code: 0 })]} timeline={[]} />,
    );
    expect(container.firstChild).toBeNull();
  });

  it("shows a faint summary line for running bg_* and harness-native background commands, and lets the user inspect output and stop", async () => {
    const bgOutputSpy = vi.spyOn(api, "bgOutput").mockResolvedValue({ id: "bg-1", output: "listening on :3000" });
    const bgStopSpy = vi.spyOn(api, "bgStop").mockResolvedValue({} as never);

    render(<BackgroundBar blockId="b1" commands={[bgCmd()]} timeline={[nativeBg()]} />);

    // Collapsed faint line shows count and commands.
    const toggle = screen.getByRole("button", { name: /2 background commands/i });
    expect(toggle).toBeTruthy();
    expect(toggle.textContent).toContain("npm run dev");
    expect(toggle.textContent).toContain("cargo watch");

    // Expand to see rows, inspect output, and stop bg-1.
    fireEvent.click(toggle);
    const outputButtons = screen.getAllByRole("button", { name: "Output" });
    expect(outputButtons).toHaveLength(2);

    fireEvent.click(outputButtons[0]);
    await waitFor(() => expect(bgOutputSpy).toHaveBeenCalledWith("b1", "bg-1", 120));
    expect(await screen.findByText("listening on :3000")).toBeTruthy();

    fireEvent.click(outputButtons[1]);
    expect(screen.getByText("compiling...")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Stop" }));
    await waitFor(() => expect(bgStopSpy).toHaveBeenCalledWith("b1", "bg-1"));
  });
});
