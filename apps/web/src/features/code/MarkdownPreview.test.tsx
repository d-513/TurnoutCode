import { describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { api } from "../../api/client";
import { MarkdownFrame } from "./MarkdownPreview";

const where = { projectId: "p1", branch: "main", ref: "local" as const };
const TEXT =
  "# Title\n\nSee [guide](docs/Guide.md#top), [up](../x.md), [site](https://example.com), [jump](#second).\n\n![logo](img/logo.svg) ![shot](img/shot.png)\n\n## Second\n\n```ts\nconst a = 1;\n```\n";

const frame = (o: Partial<Parameters<typeof MarkdownFrame>[0]> = {}) => (
  <MarkdownFrame where={where} path="README.md" text={TEXT} readOnly={false} source={<div>EDITOR</div>} open={() => {}} {...o} />
);

describe("MarkdownFrame", () => {
  it("opens an editable file in the source and a read-only one in the preview", () => {
    const a = render(frame());
    expect(screen.getByText("EDITOR")).toBeTruthy();
    expect(screen.queryByTestId("md-preview")).toBeNull();
    a.unmount();
    render(frame({ readOnly: true }));
    expect(screen.queryByText("EDITOR")).toBeNull();
    expect(screen.getByRole("heading", { name: "Title" })).toBeTruthy();
  });

  it("keeps the choice per file", () => {
    const a = render(frame());
    fireEvent.click(screen.getByRole("tab", { name: "Preview" }));
    expect(screen.queryByText("EDITOR")).toBeNull();
    a.unmount();
    render(frame());
    expect(screen.getByRole("tab", { name: "Preview" }).getAttribute("aria-selected")).toBe("true");
  });

  it("toggles with the keyboard", () => {
    render(frame());
    fireEvent.keyDown(window, {
      code: "KeyV",
      key: "v",
      ctrlKey: true,
      altKey: true,
    });
    expect(screen.getByTestId("md-preview")).toBeTruthy();
    fireEvent.keyDown(window, {
      code: "KeyV",
      key: "v",
      ctrlKey: true,
      altKey: true,
    });
    expect(screen.getByText("EDITOR")).toBeTruthy();
  });

  it("sends links to the right place", () => {
    const open = vi.fn();
    render(frame({ readOnly: true, open }));
    fireEvent.click(screen.getByRole("link", { name: "guide" }));
    expect(open).toHaveBeenCalledWith("docs/Guide.md");
    // Leaves the repo: not a link.
    expect(screen.queryByRole("link", { name: "up" })).toBeNull();
    const site = screen.getByRole("link", { name: "site" });
    expect(site.getAttribute("target")).toBe("_blank");
    expect(site.getAttribute("href")).toBe("https://example.com");
  });

  it("does not link files that are not in this version", () => {
    render(frame({ readOnly: true, known: (p) => p !== "docs/Guide.md" }));
    expect(screen.queryByRole("link", { name: "guide" })).toBeNull();
  });

  it("shows a repo SVG from the Hub's text and names other pictures", async () => {
    const read = vi.spyOn(api, "codeFile").mockResolvedValue({
      path: "img/logo.svg",
      size: 5,
      text: "<svg/>",
      binary: false,
      too_large: false,
    });
    render(frame({ readOnly: true }));
    const img = await waitFor(() => screen.getByAltText("logo"));
    expect(img.getAttribute("src")).toMatch(/^data:image\/svg\+xml/);
    expect(read).toHaveBeenCalledWith("p1", { branch: "main", version: "local" }, "img/logo.svg");
    expect(read).toHaveBeenCalledTimes(1);
    expect(screen.getByText("shot")).toBeTruthy();
    read.mockRestore();
  });
});
