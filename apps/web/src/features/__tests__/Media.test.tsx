import { beforeEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { Artifact, ArtifactList, SessionPayload } from "../../bindings";
import { BlockView } from "../blocks/BlockView";
import { artifactPath, looks, type Shown } from "../blocks/shownFiles";
import { resetArtifacts } from "../artifacts/data";
import { setToken } from "../../api/client";
import { resetAppStore } from "../../store/app";
import { buildTimeline } from "../../lib/timeline";
import { block, event, mockFetch, project } from "../../test/fixtures";

const PNG = "blake3:" + "a".repeat(64);

beforeEach(() => {
  setToken("t");
  resetAppStore();
  resetArtifacts();
  vi.stubGlobal("URL", Object.assign(URL, { createObjectURL: vi.fn(() => "blob:shot") }));
});

const shown = (o: Partial<Shown> = {}): Shown => ({
  type: "media",
  hash: PNG,
  mime: "image/png",
  name: "shot.png",
  bytes: 2048,
  source: { kind: "sent" },
  caption: null,
  tool_call_id: null,
  ...o,
});

const artifact = (path: string, kind: Artifact["kind"]): Artifact => ({
  path,
  hash: `blake3:${path}`,
  size: 12,
  kind,
  title: null,
  created_at: 1,
  updated_at: 1,
  block_id: null,
  branch: null,
  node_id: null,
});
const LIST: ArtifactList = { version: 1, files: [artifact("charts/load.png", "image"), artifact("pages/report.html", "html")], bytes: 24 };

function setup(payloads: SessionPayload[]) {
  const b = block({ id: "b1", status: "completed", title: "Charts", branch: "feat/x" });
  const fetch = mockFetch({
    "GET /blocks/b1": () => ({ block: b, dependencies: [], lease: null, workspace: null, pr: null, live: [], pins: [] }),
    "GET /blocks/b1/events": () => [
      event("b1", 1, { type: "user_prompt", text: "Make a chart", attachments: [] }),
      ...payloads.map((p, i) => event("b1", 2 + i, p)),
    ],
    "GET /projects": () => [project()],
    "GET /nodes": () => [],
    "GET /projects/p1/artifacts": () => LIST,
    "POST /projects/p1/artifacts/view": () => ({ url: "https://view.test/v/tok", expires_at: Date.now() + 3_600_000 }),
    [`GET /blocks/b1/media/${encodeURIComponent(PNG)}`]: () => new Response(new Blob(["png"], { type: "image/png" })),
  });
  render(<BlockView blockId="b1" tab="session" />);
  return fetch;
}

describe("what agents show", () => {
  it("is shown inline only when the Hub has the bytes and a browser shows them", () => {
    expect(looks(shown())).toBe("image");
    expect(looks(shown({ mime: "video/mp4" }))).toBe("video");
    expect(looks(shown({ mime: "text/html" }))).toBe("line");
    expect(looks(shown({ hash: null }))).toBe("line");
  });

  it("finds the artifacts that Markdown points at, and nothing else", () => {
    expect(artifactPath("/home/u/code/app-turnout/.artifacts/charts/load.png", LIST)).toBe("charts/load.png");
    expect(artifactPath("file:///x/.artifacts/charts/load%2Epng", LIST)).toBe("charts/load.png");
    expect(artifactPath("$TURNOUT_ARTIFACTS/charts/load.png", LIST)).toBe("charts/load.png");
    expect(artifactPath("./charts/load.png", LIST)).toBe("charts/load.png");
    expect(artifactPath("https://example.com/charts/load.png", LIST)).toBeNull();
    expect(artifactPath("src/logo.png", LIST)).toBeNull();
    expect(artifactPath("/x/.artifacts/../etc/passwd", LIST)).toBeNull();
  });

  it("puts files shown one after the other into one item", () => {
    const items = buildTimeline([event("b", 1, shown()), event("b", 2, shown({ name: "two.png" })), event("b", 3, { type: "agent_msg", text: "x", harness: "codex" })]);
    expect(items.map((i) => i.kind)).toEqual(["media", "agent"]);
    expect(items[0]).toMatchObject({ files: [{ name: "shot.png" }, { name: "two.png" }] });
  });

  it("hides screenshots by default behind a toggle, then expands and enlarges them", async () => {
    const fetch = setup([shown({ caption: "The login page" })]);
    const toggle = await screen.findByRole("button", { name: /shot\.png.*The login page.*Show/ });
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(screen.queryByRole("img", { name: "The login page" })).toBeNull();
    await userEvent.click(toggle);
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    const img = await screen.findByRole("img", { name: "The login page" });
    expect(img.getAttribute("src")).toBe("blob:shot");
    expect(fetch.mock.calls.some(([u, init]) => String(u).includes("/media/") && (init?.headers as Record<string, string>).Authorization === "Bearer t")).toBe(true);
    await userEvent.click(screen.getByRole("button", { name: "Enlarge shot.png" }));
    expect(await screen.findByRole("dialog", { name: "shot.png" })).toBeTruthy();
  });

  it("says so when the bytes are not a picture a browser can draw", async () => {
    setup([shown({ caption: "Broken" })]);
    await userEvent.click(await screen.findByRole("button", { name: /shot\.png.*Broken.*Show/ }));
    const img = await screen.findByRole("img", { name: "Broken" });
    fireEvent.error(img);
    expect(await screen.findByText("This file can't be shown as a picture.")).toBeTruthy();
    expect(screen.queryByRole("img", { name: "Broken" })).toBeNull();
  });

  it("opens artifacts beside the chat and files on the Code page", async () => {
    setup([
      shown({ hash: null, mime: "text/html", name: "report.html", source: { kind: "artifact", path: "pages/report.html" } }),
      shown({ hash: null, mime: "text/plain", name: "main.rs", source: { kind: "file", path: "src/main.rs" } }),
    ]);
    const file = await screen.findByRole("link", { name: "src/main.rs" });
    expect(file.getAttribute("href")).toBe("#/projects/p1/code?branch=feat%2Fx&path=src%2Fmain.rs");
    await userEvent.click(screen.getByRole("button", { name: "pages/report.html" }));
    await waitFor(() => expect(window.location.hash).toContain("artifact=pages%2Freport.html"));
  });

  it("hides artifact images in Markdown by default until expanded, and loads nothing from elsewhere", async () => {
    setup([{ type: "agent_msg", text: "![Load](/w/.artifacts/charts/load.png) ![Cat](https://cats.example/c.png)", harness: "claude_code" }]);
    const toggle = await screen.findByRole("button", { name: /Load.*charts\/load\.png.*Show/ });
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(screen.queryByRole("img", { name: "Load" })).toBeNull();
    expect(screen.queryByRole("img", { name: "Cat" })).toBeNull();
    expect(screen.getByRole("link", { name: "Cat" }).getAttribute("href")).toBe("https://cats.example/c.png");
    await userEvent.click(toggle);
    const img = await screen.findByRole("img", { name: "Load" });
    expect(img.getAttribute("src")).toMatch(/^https:\/\/view\.test\/v\/tok\/charts\/load\.png/);
  });
});
