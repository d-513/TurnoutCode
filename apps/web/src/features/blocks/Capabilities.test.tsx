import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { ACCESS, RunSettings } from "./RunSettings";
import { node } from "../../test/fixtures";

afterEach(cleanup);

describe("Capabilities inside RunSettings", () => {
  it("stows capabilities inside the agent selector, switches mutually exclusive desktop modes, shows Host safety note, and resets to project defaults", async () => {
    const onChange = vi.fn();
    const onReset = vi.fn();
    const macNode = node({
      name: "macbook",
      capabilities: {
        runner: {
          os: "macos",
          arch: "aarch64",
          harnesses: ["claude_code"],
          git_version: "2.47",
          gui: false,
          host_gui: true,
          host_gui_backend: "macos",
        },
        built_in: [],
        build: null,
      },
    });
    const { rerender } = render(
      <RunSettings
        harness="claude_code"
        onHarness={vi.fn()}
        effort={null}
        onEffort={vi.fn()}
        access="auto"
        usualAccess="auto"
        accessOptions={ACCESS}
        onAccess={vi.fn()}
        models={[]}
        capabilities={{
          values: { browser: true, desktop: "isolated" },
          defaults: { browser: true, desktop: "off" },
          onChange,
          onReset,
          context: { node: macNode },
          scopeNote: "Defaults from api",
        }}
      />,
    );

    // No separate lingering Capabilities button in the bar; differences surface on the agent button.
    expect(screen.queryByRole("button", { name: /^Capabilities:/ })).toBeNull();
    const trigger = screen.getByRole("button", { name: "Agent and how it works: Claude Code, Browser, Screen" });
    await userEvent.click(trigger);

    const dialog = screen.getByRole("dialog", { name: "Agent and how it works" });
    expect(within(dialog).getByText("Capabilities")).toBeTruthy();
    expect(within(dialog).getByText("Defaults from api")).toBeTruthy();
    expect(within(dialog).getByText("Unavailable here")).toBeTruthy();
    expect(within(dialog).getByText(/Tart VM/)).toBeTruthy();

    await userEvent.click(within(dialog).getByRole("switch", { name: "Headless browser" }));
    expect(onChange).toHaveBeenCalledWith("browser", false);

    // Switch mutually exclusive desktop mode to Host session.
    const deskGroup = within(dialog).getByRole("radiogroup", { name: "Desktop screen" });
    await userEvent.click(within(deskGroup).getByRole("radio", { name: "Host session" }));
    expect(onChange).toHaveBeenCalledWith("desktop", "host");

    rerender(
      <RunSettings
        harness="claude_code"
        onHarness={vi.fn()}
        effort={null}
        onEffort={vi.fn()}
        access="auto"
        usualAccess="auto"
        accessOptions={ACCESS}
        onAccess={vi.fn()}
        models={[]}
        capabilities={{
          values: { browser: true, desktop: "host" },
          defaults: { browser: true, desktop: "off" },
          onChange,
          onReset,
          context: { node: macNode },
          scopeNote: "Defaults from api",
        }}
      />,
    );
    expect(within(dialog).getByRole("note").textContent).toContain("Pause agent");

    await userEvent.click(within(dialog).getByRole("button", { name: "Use project defaults" }));
    expect(onReset).toHaveBeenCalledOnce();
  });
});
