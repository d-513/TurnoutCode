import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { api } from "../../api/client";
import { ArtifactsView } from "./ArtifactsView";

describe("ArtifactsView sidebar", () => {
  const realMatchMedia = window.matchMedia;

  beforeEach(() => {
    localStorage.removeItem("turnout.artifacts.sidebar.open");
    window.matchMedia = ((q: string) => ({
      ...realMatchMedia(q),
      matches: false,
      addEventListener() {},
      removeEventListener() {},
    })) as typeof window.matchMedia;
    vi.spyOn(api, "listArtifacts").mockResolvedValue({ version: 1, bytes: 0, files: [] });
  });

  afterEach(() => {
    window.matchMedia = realMatchMedia;
    vi.restoreAllMocks();
    localStorage.removeItem("turnout.artifacts.sidebar.open");
  });

  it("collapses and re-expands the folders sidebar and persists to localStorage", async () => {
    render(<ArtifactsView projectId="p-artifacts-test" />);

    expect(screen.getByRole("complementary", { name: "Folders" })).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Hide folders" }));

    expect(screen.queryByRole("complementary", { name: "Folders" })).toBeNull();
    expect(localStorage.getItem("turnout.artifacts.sidebar.open")).toBe("0");

    await userEvent.click(screen.getByRole("button", { name: "Show folders" }));
    expect(screen.getByRole("complementary", { name: "Folders" })).toBeTruthy();
    expect(localStorage.getItem("turnout.artifacts.sidebar.open")).toBe("1");
  });
});
