import { afterEach, describe, expect, it, vi } from "vitest";
import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { ReactNode } from "react";
import { TextField } from "../../components/form";
import { Modal } from "../../components/ui";
import { BareTitleBar } from "../../components/WindowChrome";

type Win = { __TAURI_INTERNALS__?: unknown };
afterEach(() => {
  delete (window as Win).__TAURI_INTERNALS__;
  vi.restoreAllMocks();
});

function desktop(windowButtons: () => Promise<unknown>, also?: ReactNode) {
  const invoke = vi.fn((cmd: string) => (cmd === "window_buttons" ? windowButtons() : Promise.resolve(false)));
  (window as Win).__TAURI_INTERNALS__ = { invoke };
  // jsdom has no layout, and only a bar that is visible gets the buttons.
  vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(44);
  render(
    <>
      <BareTitleBar />
      {also}
    </>,
  );
  return invoke;
}
const names = async () => (await screen.findAllByRole("button")).map((b) => b.getAttribute("aria-label"));

describe("window buttons", () => {
  it("are the desktop's own, in its order", async () => {
    const look = { normal: "data:n", hover: "data:h", pressed: "data:p", unfocused: "data:u" };
    const button = (action: string) => ({ action, width: 18, height: 16, look, restore: null });
    const invoke = desktop(() => Promise.resolve({ left: [button("close"), button("minimize")], right: [] }));
    expect(await names()).toEqual(["Close window", "Minimize"]);
    await userEvent.click(screen.getByRole("button", { name: "Minimize" }));
    expect(invoke).toHaveBeenCalledWith("plugin:window|minimize", { label: "main" });
  });

  it("are drawn again when the desktop's theme or scale changes", async () => {
    let src = "data:dark";
    const button = () => ({ action: "close", width: 18, height: 16, look: { normal: src, hover: src, pressed: src, unfocused: src }, restore: null });
    desktop(() => Promise.resolve({ left: [button()], right: [] }));
    const image = async () => (await screen.findByRole("button")).querySelector("img")?.getAttribute("src");
    expect(await image()).toBe("data:dark");
    src = "data:light";
    await act(async () => void window.dispatchEvent(new Event("window-buttons")));
    expect(await image()).toBe("data:light");
  });

  it("work on the window while a dialog is open", async () => {
    const onClose = vi.fn();
    const invoke = desktop(
      () => Promise.reject("no GTK"),
      <Modal title="Dialog" onClose={onClose}>
        <TextField aria-label="Name" />
      </Modal>,
    );
    const close = await screen.findByRole("button", { name: "Close window" });
    expect(screen.getByRole("dialog").parentElement?.contains(close)).toBe(false);
    await userEvent.click(close);
    expect(invoke).toHaveBeenCalledWith("plugin:window|close", { label: "main" });
    expect(onClose).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(screen.getByRole("textbox"));
  });

  it("are there once where two bars keep room for them", async () => {
    desktop(() => Promise.reject("no GTK"), <BareTitleBar />);
    expect(await names()).toEqual(["Minimize", "Maximize", "Close window"]);
  });

  it("are drawn by us if the desktop can't be asked", async () => {
    desktop(() => Promise.reject("no GTK"));
    expect(await names()).toEqual(["Minimize", "Maximize", "Close window"]);
  });

  it("are not there in a browser", () => {
    const { container } = render(<BareTitleBar />);
    expect(container.innerHTML).toBe("");
  });
});
