import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { CapabilitiesButton } from "./Capabilities";
import { node } from "../../test/fixtures";

afterEach(cleanup);

describe("CapabilitiesButton", () => {
  it("opens the popover, toggles capabilities, shows availability notes, and resets to project defaults", async () => {
    const onChange = vi.fn();
    const onReset = vi.fn();
    const macNode = node({
      name: "macbook",
      capabilities: {
        runner: { os: "macos", arch: "aarch64", harnesses: ["claude_code"], git_version: "2.47", gui: false },
        built_in: [],
        build: null,
      },
    });
    render(
      <CapabilitiesButton
        values={{ browser: true, desktop: true }}
        defaults={{ browser: true, desktop: false }}
        onChange={onChange}
        onReset={onReset}
        context={{ node: macNode }}
        scopeNote="Defaults from api"
      />,
    );

    const trigger = screen.getByRole("button", { name: "Capabilities: Browser, Screen" });
    await userEvent.click(trigger);

    const dialog = screen.getByRole("dialog", { name: "Agent capabilities" });
    expect(within(dialog).getByText("Defaults from api")).toBeTruthy();
    expect(within(dialog).getByText("Unavailable here")).toBeTruthy();
    expect(within(dialog).getByText(/Tart VM/)).toBeTruthy();

    await userEvent.click(within(dialog).getByRole("switch", { name: "Headless browser" }));
    expect(onChange).toHaveBeenCalledWith("browser", false);

    await userEvent.click(within(dialog).getByRole("switch", { name: "Virtual screen" }));
    expect(onChange).toHaveBeenCalledWith("desktop", false);

    await userEvent.click(within(dialog).getByRole("button", { name: "Use project defaults" }));
    expect(onReset).toHaveBeenCalledOnce();
  });
});
