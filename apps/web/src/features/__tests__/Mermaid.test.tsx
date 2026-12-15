import { describe, expect, it, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Markdown } from "../blocks/Markdown";

// jsdom can't lay out SVG; Mermaid itself is tested by its authors.
vi.mock("mermaid", () => ({
  default: {
    initialize: vi.fn(),
    parse: vi.fn(async (code: string) => {
      if (code.includes("-->\n") || code.endsWith("-->")) throw new Error("Parse error on line 2:\nExpecting 'NODE_STRING'");
    }),
    render: vi.fn(async (id: string) => ({ svg: `<svg id="${id}" width="100%" style="max-width: 500px;" viewBox="0 0 500 100"><text>Hub</text></svg>` })),
  },
}));

const fence = (code: string) => `Before\n\n\`\`\`mermaid\n${code}\n\`\`\`\n`;

describe("Mermaid in Markdown", () => {
  it("draws the diagram and offers the whiteboard only when asked to", async () => {
    const open = vi.fn();
    const { unmount } = render(<Markdown text={fence("flowchart LR\n  A --> B")} onOpenWhiteboard={open} />);
    const svg = (await screen.findByRole("img", { name: "Diagram" })).querySelector("svg")!;
    // Shrinks to fit down to 60%, then scrolls.
    expect(svg.getAttribute("style")).toBe("width: max(100%, 300px); max-width: 500px; height: auto");
    await userEvent.click(screen.getByRole("button", { name: "Open as whiteboard" }));
    expect(open).toHaveBeenCalledWith("flowchart LR\n  A --> B");
    await userEvent.click(screen.getByRole("button", { name: "Source" }));
    expect(screen.getByText(/A --> B/)).toBeTruthy();
    unmount();

    render(<Markdown text={fence("flowchart LR\n  A --> B")} />);
    await screen.findByRole("img", { name: "Diagram" });
    expect(screen.queryByRole("button", { name: "Open as whiteboard" })).toBeNull();
  });

  it("shows code that doesn't parse as code, with the reason", async () => {
    render(<Markdown text={fence("flowchart LR\n  A -->")} />);
    expect(await screen.findByText(/This diagram doesn't parse/)).toBeTruthy();
    expect(screen.getByText(/Expecting 'NODE_STRING'/)).toBeTruthy();
    expect(screen.queryByRole("img", { name: "Diagram" })).toBeNull();
  });
});
