import { describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";
import { Modal } from "./ui";
import { QuickOpen } from "../features/code/QuickOpen";

describe("Modal backdrop dismissal", () => {
  it("does not close when a drag starts inside the dialog and releases on the backdrop", () => {
    const onClose = vi.fn();
    render(
      <Modal title="Details" onClose={onClose}>
        <p>Selectable text</p>
      </Modal>,
    );
    const dialog = screen.getByRole("dialog", { name: "Details" });
    const scrim = dialog.parentElement!;

    // Drag selection starting inside the dialog and releasing on the scrim fires click on the scrim.
    fireEvent.pointerDown(screen.getByText("Selectable text"));
    fireEvent.mouseDown(screen.getByText("Selectable text"));
    fireEvent.click(scrim);
    expect(onClose).not.toHaveBeenCalled();

    // A direct backdrop tap (iOS Safari touch without mousedown) closes once.
    fireEvent.pointerDown(scrim);
    fireEvent.click(scrim);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("closes once on a normal desktop backdrop click", () => {
    const onClose = vi.fn();
    render(
      <Modal title="Details" onClose={onClose}>
        <p>Body</p>
      </Modal>,
    );
    const scrim = screen.getByRole("dialog", { name: "Details" }).parentElement!;
    fireEvent.pointerDown(scrim);
    fireEvent.mouseDown(scrim);
    fireEvent.click(scrim);
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});

describe("QuickOpen backdrop dismissal", () => {
  it("ignores drag-out from inside and closes once on backdrop tap", () => {
    const onClose = vi.fn();
    render(
      <QuickOpen
        entries={[{ path: "src/main.ts", size: 10, change: null }]}
        recent={[]}
        onOpen={() => {}}
        onLine={() => {}}
        onClose={onClose}
      />,
    );
    const dialog = screen.getByRole("dialog", { name: "Go to file" });
    const scrim = dialog.parentElement!;

    fireEvent.pointerDown(screen.getByRole("combobox", { name: "Go to file" }));
    fireEvent.mouseDown(screen.getByRole("combobox", { name: "Go to file" }));
    fireEvent.click(scrim);
    expect(onClose).not.toHaveBeenCalled();

    fireEvent.pointerDown(scrim);
    fireEvent.click(scrim);
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});
