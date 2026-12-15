import { beforeEach, describe, expect, it } from "vitest";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { Artifact, SessionEvent } from "../../bindings";
import { BlockView } from "../blocks/BlockView";
import { NewChatView } from "../graph/NewChatView";
import { setToken } from "../../api/client";
import { handleServerEvent, resetAppStore } from "../../store/app";
import { kindOf } from "../blocks/attach";
import { block, callBody, event, graph, lane, mockFetch, node, project, work } from "../../test/fixtures";

beforeEach(() => {
  setToken("t");
  resetAppStore();
});

const artifact = (path: string, o: Partial<Artifact> = {}): Artifact => ({
  path,
  hash: `blake3:${path}`,
  size: 12,
  kind: kindOf(path),
  title: null,
  created_at: 1,
  updated_at: Date.now() - 60_000,
  block_id: null,
  branch: null,
  node_id: null,
  ...o,
});

const FILES = [
  artifact("plans/login.md", { title: "Login with OAuth", updated_at: Date.now() - 1000 }),
  artifact("notes/ideas.md"),
  artifact("uploads/shot.png"),
];

const TEXT: Record<string, string> = { "plans/login.md": "# Login with OAuth\n\n- [ ] Hub side\n- [ ] UI\n" };

function setup(events: SessionEvent[] = [event("b1", 1, { type: "user_prompt", text: "Add login", attachments: [] })], o = {}) {
  const b = block({ id: "b1", status: "completed", title: "Implement auth", ...o });
  const fetch = mockFetch({
    "GET /blocks/b1": () => ({ block: b, dependencies: [], lease: null, workspace: null, pr: null, live: [], pins: [] }),
    "GET /blocks/b1/events": () => events,
    "GET /projects": () => [project()],
    "GET /nodes": () => [],
    "GET /projects/p1/artifacts": () => ({ version: 3, files: FILES, bytes: 36 }),
    "GET /projects/p1/artifacts/file": (_, url) => new Response(TEXT[url.searchParams.get("path")!] ?? "x"),
    "PUT /projects/p1/artifacts/file": (_, url) => artifact(url.searchParams.get("path")!),
    "POST /blocks/b1/prompt": (p) => event("b1", 9, { type: "user_prompt", ...(p as { text: string; attachments: string[] }) }),
    "POST /blocks/b1/rewind": () => b,
  });
  return { b, fetch };
}

const inBar = () => document.querySelector<HTMLElement>("[data-message-bar] [aria-label=Attachments]");
const chosen = () => within(inBar()!);
const puts = (fetch: ReturnType<typeof mockFetch>) =>
  fetch.mock.calls.filter(([, init]) => init?.method === "PUT").map(([url, init]) => [new URL(String(url), "http://hub.test").searchParams.get("path"), init?.body]);

describe("attaching from this computer", () => {
  it("uploads under a name nobody has, then sends the path with the message", async () => {
    const { fetch } = setup();
    render(<BlockView blockId="b1" tab="session" />);
    const shot = new File(["png"], "shot.png", { type: "image/png" });
    fireEvent.change(await screen.findByLabelText("Attach from this computer"), { target: { files: [shot] } });
    expect(await screen.findByRole("button", { name: "Open uploads/shot (2).png" })).toBeTruthy();
    expect(puts(fetch)).toEqual([["uploads/shot (2).png", shot]]);
    await userEvent.type(screen.getByLabelText("Prompt"), "What is wrong here?{Enter}");
    await waitFor(() => expect(callBody(fetch, "POST /blocks/b1/prompt")).toEqual({ text: "What is wrong here?", attachments: ["uploads/shot (2).png"] }));
    await waitFor(() => expect(inBar()).toBeNull());
  });

  it("refuses files over the limit without sending them, and a failed upload can be retried", async () => {
    const { fetch } = setup();
    let fail = true;
    const base = fetch.getMockImplementation()!;
    fetch.mockImplementation(async (url, init) => {
      if (init?.method === "PUT" && fail) {
        fail = false;
        return new Response(JSON.stringify({ code: "too_large", message: "the folder is full" }), { status: 413 });
      }
      return base(url, init);
    });
    render(<BlockView blockId="b1" tab="session" />);
    const big = new File(["x"], "movie.mov");
    Object.defineProperty(big, "size", { value: 26 * 1024 * 1024 });
    fireEvent.change(await screen.findByLabelText("Attach from this computer"), { target: { files: [big, new File(["a"], "a.txt")] } });
    expect(await screen.findByText("Over 25 MB")).toBeTruthy();
    expect(await screen.findByText("Failed")).toBeTruthy();
    expect(puts(fetch).map(([p]) => p)).toEqual(["uploads/a.txt"]);
    // Failed uploads don't hold the message up, but nothing is there to send.
    expect((screen.getByRole("button", { name: /Send/ }) as HTMLButtonElement).disabled).toBe(true);
    await userEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByRole("button", { name: "Open uploads/a.txt" })).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Remove movie.mov" }));
    expect(screen.queryByText("Over 25 MB")).toBeNull();
  });

  it("takes files dropped on the message bar and pictures pasted into it", async () => {
    const { fetch } = setup();
    render(<BlockView blockId="b1" tab="session" />);
    const bar = await screen.findByLabelText("Prompt");
    const box = bar.parentElement!;
    const dropped = new File(["d"], "log.txt");
    fireEvent.dragOver(box, { dataTransfer: { types: ["Files"], files: [] } });
    expect(screen.getByText("Drop to attach")).toBeTruthy();
    fireEvent.drop(box, { dataTransfer: { types: ["Files"], files: [dropped] } });
    expect(screen.queryByText("Drop to attach")).toBeNull();
    fireEvent.paste(bar, { clipboardData: { files: [new File(["p"], "image.png", { type: "image/png" })] } });
    await waitFor(() => expect(chosen().getAllByRole("listitem")).toHaveLength(2));
    expect(puts(fetch).map(([p]) => p)).toEqual(["uploads/log.txt", expect.stringMatching(/^uploads\/pasted \d{4}-\d\d-\d\d \d\d\.\d\d\.\d\d\.png$/)]);
  });
});

describe("attaching from the artifacts", () => {
  it("picks files from a list with search, recent first, plans marked, and may send them alone", async () => {
    const { fetch } = setup();
    render(<BlockView blockId="b1" tab="session" />);
    await userEvent.click(await screen.findByRole("button", { name: "Attach" }));
    await userEvent.click(screen.getByRole("menuitem", { name: "From artifacts…" }));
    const dialog = within(await screen.findByRole("dialog", { name: "Attach from artifacts" }));
    // Small folders start open.
    await dialog.findByRole("checkbox", { name: "plans/login.md" });
    expect(dialog.getByText("Login with OAuth")).toBeTruthy();
    expect(dialog.getByText("Plan")).toBeTruthy();
    await userEvent.click(dialog.getByRole("checkbox", { name: "notes/ideas.md" }));
    await userEvent.type(dialog.getByLabelText("Search artifacts"), "oauth");
    expect(dialog.getAllByRole("checkbox").map((c) => c.getAttribute("aria-label"))).toEqual(["plans/login.md"]);
    await userEvent.click(dialog.getByRole("checkbox", { name: "plans/login.md" }));
    expect(dialog.getByText("2 selected")).toBeTruthy();
    await userEvent.click(dialog.getByRole("button", { name: "Attach" }));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(chosen().getAllByRole("button", { name: /^Open/ }).map((b) => b.getAttribute("aria-label"))).toEqual(["Open notes/ideas.md", "Open plans/login.md"]);
    await userEvent.click(screen.getByRole("button", { name: /Send/ }));
    expect(callBody(fetch, "POST /blocks/b1/prompt")).toEqual({ text: "", attachments: ["notes/ideas.md", "plans/login.md"] });
  });

  it("takes ?attach= into the message bar and out of the address", async () => {
    setup();
    location.hash = "#/blocks/b1?attach=plans%2Flogin.md&attach=uploads%2Fshot.png";
    render(<BlockView blockId="b1" tab="session" attach={["plans/login.md", "uploads/shot.png"]} />);
    expect(await screen.findByRole("button", { name: "Open plans/login.md" })).toBeTruthy();
    expect(chosen().getByRole("button", { name: "Open uploads/shot.png" })).toBeTruthy();
    expect(location.hash).toBe("#/blocks/b1");
  });

  it("starts a new chat with ?attach= and nothing else", async () => {
    const fetch = mockFetch({
      "GET /projects": () => [project()],
      "GET /nodes": () => [node({ id: "n1", status: "online" })],
      "GET /projects/p1/graph": () => graph([lane({ branch: "main" })]),
      "GET /projects/p1/artifacts": () => ({ version: 3, files: FILES, bytes: 36 }),
      "POST /projects/p1/blocks": (b) => block({ ...(b as object), id: "new-1" }),
    });
    location.hash = "#/projects/p1/new?attach=plans%2Flogin.md";
    render(<NewChatView projectId="p1" attach={["plans/login.md"]} />);
    expect(await screen.findByRole("button", { name: "Open plans/login.md" })).toBeTruthy();
    expect(location.hash).toBe("#/projects/p1/new");
    await userEvent.click(screen.getByRole("button", { name: "Start chat" }));
    await waitFor(() => expect(location.hash).toBe("#/blocks/new-1"));
    expect(callBody(fetch, "POST /projects/p1/blocks")).toMatchObject({ title: "login.md", prompt: null, attachments: ["plans/login.md"] });
  });
});

describe("on the track", () => {
  const events = [
    event("b1", 1, { type: "user_prompt", text: "Plan the login", attachments: ["uploads/shot.png"] }),
    event("b1", 2, { type: "artifact", path: "plans/login.md", deleted: false }),
    event("b1", 3, { type: "agent_msg", text: "Wrote a plan.", harness: "claude_code" }),
    event("b1", 4, { type: "artifact", path: "notes/ideas.md", deleted: false }),
    event("b1", 5, { type: "artifact", path: "notes/old.md", deleted: true }),
  ];

  it("shows what went with a message, and what the agent wrote, with the file's first lines", async () => {
    setup(events);
    render(<BlockView blockId="b1" tab="session" />);
    const sent = (await screen.findByText("Plan the login")).closest("li")!;
    expect(within(sent).getByRole("button", { name: "Open uploads/shot.png" }).textContent).toBe("shot.pngImage");
    const stop = screen.getByRole("button", { name: "plans/login.md" }).closest<HTMLElement>("ol > li")!;
    expect(stop.textContent).toMatch(/^Wrote plans\/login.md/);
    expect(await within(stop).findByText("Login with OAuth")).toBeTruthy();
    expect(await within(stop).findByText("Hub side")).toBeTruthy();
    const both = screen.getByRole("button", { name: "notes/ideas.md" }).closest<HTMLElement>("ol > li")!;
    expect(both.textContent).toMatch(/^Changed 2 files of the artifacts/);
    expect(within(both).getByText("Deleted")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "plans/login.md" }));
    expect(location.hash).toBe("#/blocks/b1?artifact=plans%2Flogin.md");
  });

  it("opens a file beside the chat and quotes from it into the message", async () => {
    setup();
    render(<BlockView blockId="b1" tab="session" artifact="plans/login.md" />);
    const pane = await screen.findByRole("complementary");
    expect(await within(pane).findByRole("link", { name: "Open in Artifacts" })).toBeTruthy();
    expect(within(pane).getAllByText(/plans\/login\.md/).length).toBeGreaterThan(0);
    await userEvent.click(within(pane).getByRole("button", { name: "Close" }));
    expect(location.hash).toBe("#/blocks/b1");
  });

  it("keeps a message's attachments when it is edited, and lets them go", async () => {
    const { fetch } = setup([event("b1", 1, { type: "user_prompt", text: "Look", attachments: ["uploads/shot.png", "plans/login.md"] })]);
    render(<BlockView blockId="b1" tab="session" />);
    const li = (await screen.findByText("Look")).closest("li")!;
    await userEvent.click(within(li).getByRole("button", { name: "Message actions" }));
    await userEvent.click(screen.getByRole("menuitem", { name: "Edit" }));
    await userEvent.click(await screen.findByRole("button", { name: "Remove shot.png" }));
    await userEvent.type(screen.getByLabelText("Edit message"), " again{Enter}");
    expect(callBody(fetch, "POST /blocks/b1/rewind")).toEqual({ event_id: "e-b1-1", text: "Look again", attachments: ["plans/login.md"], restore_files: false });
  });

  it("reloads titles when the Hub says the artifacts changed", async () => {
    const { fetch } = setup(events, { status: "running", work: work("b1") });
    render(<BlockView blockId="b1" tab="session" />);
    await screen.findByText("Plan the login");
    const lists = () => fetch.mock.calls.filter(([u, i]) => (i?.method ?? "GET") === "GET" && String(u).endsWith("/projects/p1/artifacts")).length;
    await waitFor(() => expect(lists()).toBe(1));
    act(() => handleServerEvent({ type: "artifacts_changed", project_id: "p1", version: 4, paths: ["plans/login.md"] }));
    await waitFor(() => expect(lists()).toBe(2));
  });
});
