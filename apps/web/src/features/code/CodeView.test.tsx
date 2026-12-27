import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { api } from "../../api/client";
import { appStore, resetAppStore } from "../../store/app";
import { graph, lane, project } from "../../test/fixtures";
import { CodeView } from "./CodeView";
import { setLayout } from "./layout";

describe("CodeView explorer sidebar", () => {
  const realMatchMedia = window.matchMedia;

  beforeEach(() => {
    resetAppStore();
    setLayout({ side: true });
    window.matchMedia = ((q: string) => ({
      ...realMatchMedia(q),
      matches: false,
      addEventListener() {},
      removeEventListener() {},
    })) as typeof window.matchMedia;
    appStore.set((s) => ({
      ...s,
      projects: [project({ id: "p1", name: "api", default_branch: "main" })],
      graphs: { p1: graph([lane({ branch: "main", blocks: [], on_hub: true })]) },
    }));
    vi.spyOn(api, "codeTree").mockResolvedValue({
      commit: null,
      entries: [],
      locked: null,
      truncated: false,
      uncommitted: null,
      has_origin: false,
      ahead: 0,
      behind: 0,
    });
  });

  afterEach(() => {
    window.matchMedia = realMatchMedia;
    vi.restoreAllMocks();
    setLayout({ side: true });
  });

  it("hides and shows the explorer sidebar via toggle buttons and persists layout", async () => {
    render(<CodeView projectId="p1" loc={{ branch: "main" }} />);

    const aside = screen.getByRole("complementary", { name: "Explorer" });
    expect(aside.className).not.toContain("md:hidden");

    await userEvent.click(screen.getByRole("button", { name: "Hide explorer" }));
    expect(aside.className).toContain("md:hidden");
    expect(JSON.parse(localStorage.getItem("turnout.code.layout.v1") ?? "{}").side).toBe(false);

    await userEvent.click(screen.getByRole("button", { name: "Show explorer" }));
    expect(aside.className).not.toContain("md:hidden");
    expect(JSON.parse(localStorage.getItem("turnout.code.layout.v1") ?? "{}").side).toBe(true);
  });
});
