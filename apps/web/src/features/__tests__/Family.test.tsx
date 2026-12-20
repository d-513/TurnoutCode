import { beforeEach, describe, expect, it } from "vitest";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { BlockView } from "../blocks/BlockView";
import { Layout } from "../../components/Layout";
import { setToken } from "../../api/client";
import { appStore, resetAppStore } from "../../store/app";
import type { Route } from "../../lib/router";
import { block, callBody, event, graph, lane, mockFetch, project } from "../../test/fixtures";

beforeEach(() => {
  setToken("t");
  resetAppStore();
});

const under = (chat: string) => ({ started_by: { chat, detached: false, persistent: false } });
const parent = block({ id: "par", title: "Build the importer", status: "running", created_at: 1 });
const helper = block({ id: "h1", title: "Write the parser", status: "running", created_at: 2, harness: "codex", ...under("par") });
// Persistent: stays like a chat of the user's when its task is done.
const checker = block({ id: "h2", title: "Check the fixtures", status: "completed", created_at: 3, branch: "feat/fixtures", started_by: { chat: "par", detached: false, persistent: true } });
// One-shot and finished: its report in the parent's chat stands for it.
const finished = block({ id: "f1", title: "Read the spec", status: "completed", created_at: 5, ...under("par") });
const detached = block({ id: "det", title: "Update the docs", status: "completed", created_at: 4, started_by: { chat: "par", detached: true, persistent: true } });

function store(blocks = [parent, helper, checker, detached, finished]) {
  appStore.set((s) => ({
    ...s,
    projects: [project()],
    nodes: [],
    graphs: {
      p1: graph([
        lane({ branch: "main", blocks: blocks.filter((b) => b.branch === "main") }),
        lane({ branch: "feat/fixtures", parent_branch: "main", blocks: blocks.filter((b) => b.branch === "feat/fixtures") }),
      ]),
    },
  }));
}

function chat(b: typeof parent, events: ReturnType<typeof event>[] = []) {
  return mockFetch({
    [`GET /blocks/${b.id}`]: () => ({ block: b, dependencies: [], lease: null, workspace: null, pr: null, live: [], pins: [] }),
    [`GET /blocks/${b.id}/events`]: () => events,
    "GET /projects": () => [project()],
    "GET /nodes": () => [],
    [`POST /blocks/${b.id}/family/continue`]: () => ({ ...b, family_paused: false }),
  });
}

describe("chats that agents started", () => {
  it("shows the subagents below the conversation, the parent as the one they belong to", async () => {
    store();
    chat(parent);
    render(<BlockView blockId="par" tab="session" />);
    const section = await screen.findByRole("region", { name: "Subagents" });
    // Closed until asked: the line says what goes on.
    expect(within(section).queryAllByRole("link")).toHaveLength(0);
    expect(section.textContent).toContain("1 running");
    fireEvent.click(within(section).getByRole("button", { expanded: false }));
    const rows = within(section).getAllByRole("link");
    expect(rows.map((r) => r.textContent)).toEqual([expect.stringContaining("Write the parser"), expect.stringContaining("Check the fixtures"), expect.stringContaining("Read the spec")]);
    expect(rows[0].getAttribute("href")).toBe("#/blocks/h1");
    // What runs says so, the branch of one that is elsewhere is named, a detached chat is not among them.
    expect(section.textContent).toContain("1 running");
    expect(within(section).getByText("feat/fixtures")).toBeTruthy();
    expect(within(section).queryByText("Update the docs")).toBeNull();
    expect(section.querySelector(".shimmer")?.textContent).toBe("Write the parser");
    expect(screen.queryByTestId("started-by")).toBeNull();
    // A finished one-shot is counted on the line and follows the others in the open list.
    expect(section.textContent).toContain("1 finished");
    expect(rows[2].getAttribute("href")).toBe("#/blocks/f1");
  });

  it("is gone once every subagent finished its one task and reported back", async () => {
    store([parent, finished, { ...helper, status: "failed" }]);
    chat(parent);
    render(<BlockView blockId="par" tab="session" />);
    await screen.findAllByText("Build the importer");
    expect(screen.queryByRole("region", { name: "Subagents" })).toBeNull();
  });

  it("lifts what a subagent needs to the section, in words", async () => {
    store([parent, { ...helper, status: "needs_approval" }, checker]);
    chat(parent);
    render(<BlockView blockId="par" tab="session" />);
    expect((await screen.findByRole("region", { name: "Subagents" })).textContent).toContain("1 needs you");
  });

  it("a subagent and a detached chat both say who started them, with a link", async () => {
    store();
    chat(helper);
    const { unmount } = render(<BlockView blockId="h1" tab="session" />);
    const line = await screen.findByTestId("started-by");
    expect(line.textContent).toBe("Subagent of Build the importer, reports back when it is done");
    expect(within(line).getByRole("link").getAttribute("href")).toBe("#/blocks/par");
    expect(screen.queryByRole("region", { name: "Subagents" })).toBeNull();
    unmount();

    chat(detached);
    const again = render(<BlockView blockId="det" tab="session" />);
    expect((await screen.findByTestId("started-by")).textContent).toBe("Started by Build the importer");
    again.unmount();

    chat(checker);
    const third = render(<BlockView blockId="h2" tab="session" />);
    expect((await screen.findByTestId("started-by")).textContent).toBe("Subagent of Build the importer");
    third.unmount();

    chat(finished);
    render(<BlockView blockId="f1" tab="session" />);
    expect((await screen.findByTestId("started-by")).textContent).toBe("Subagent of Build the importer, reported back");
  });

  it("a paused family needs the user, who lets it go on", async () => {
    const paused = { ...parent, family_paused: true, status: "completed" as const };
    store([paused, helper]);
    const fetch = chat(paused);
    render(<BlockView blockId="par" tab="session" />);
    expect(await screen.findByText("Needs you")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Continue" }));
    await waitFor(() => expect(callBody(fetch, "POST /blocks/par/family/continue")).toBeUndefined());
  });
});

describe("messages between chats", () => {
  const from = { from: "h1", to: "par", from_title: "Write the parser", to_title: "Build the importer" } as const;

  it("names the chat that wrote, never looks like a prompt, and folds a report", async () => {
    store();
    chat(parent, [
      event("par", 1, { type: "user_prompt", text: "Build it", attachments: [] }),
      event("par", 2, { type: "agent_message", ...from, text: "Which date format?", kind: "message", steered: true }),
      event("par", 3, { type: "agent_message", ...from, text: "# Done\n\nThe parser reads all three formats.\n\nMore detail.", kind: "report", steered: false }),
      event("par", 4, { type: "agent_message", ...from, text: "Write the parser finished.", kind: "notice", steered: false }),
    ]);
    const { container } = render(<BlockView blockId="par" tab="session" />);
    const items = await screen.findAllByTestId("agent-message");
    expect(items).toHaveLength(2);
    const [message, report] = items;
    expect(message.textContent).toContain("From Write the parser");
    expect(message.textContent).toContain("into the turn that was running");
    expect(within(message).getByRole("link", { name: "Write the parser" }).getAttribute("href")).toBe("#/blocks/h1");
    expect(within(message).getByText("Which date format?")).toBeTruthy();
    // What the user wrote is a raised box with the "You" label; this is neither.
    expect(container.querySelectorAll(".msg-sent")).toHaveLength(1);

    expect(report.textContent).toContain("Write the parser reported back");
    // The report is where the subagent is opened from.
    expect(within(report).getByRole("link", { name: "Write the parser" }).getAttribute("href")).toBe("#/blocks/h1");
    expect(within(report).queryByText(/reads all three formats/)).toBeNull();
    await userEvent.click(within(report).getByRole("button", { name: "Show the text" }));
    expect(within(report).getByText(/reads all three formats/)).toBeTruthy();
    expect(screen.getByText("Write the parser finished.")).toBeTruthy();
  });

  it("a dashboard's message (from the chat to itself) comes from the dashboard, not from this chat", async () => {
    store();
    chat(parent, [event("par", 1, { type: "agent_message", from: "par", from_title: "Dashboard Fan-out", to: "par", to_title: "Build the importer", text: "Two tests failed.", kind: "message", steered: false })]);
    render(<BlockView blockId="par" tab="session" />);
    const m = await screen.findByTestId("agent-message");
    expect(m.getAttribute("data-direction")).toBe("received");
    expect(m.textContent).toContain("From Dashboard Fan-out");
    expect(within(m).queryByRole("link")).toBeNull();
    expect(within(m).getByText("Two tests failed.")).toBeTruthy();
  });

  it("in the chat that wrote it, it is a record of what went to whom", async () => {
    store();
    chat(helper, [event("h1", 1, { type: "agent_message", ...from, text: "Which date format?", kind: "message", steered: false })]);
    render(<BlockView blockId="h1" tab="session" />);
    const m = await screen.findByTestId("agent-message");
    expect(m.getAttribute("data-direction")).toBe("sent");
    expect(m.textContent).toContain("Wrote to Build the importer");
    // The agent's own doing: a closed line, like a tool call.
    expect(m.querySelector(".prose-chat")).toBeNull();
    expect(within(m).getByRole("button", { name: "Show the text" }).getAttribute("aria-expanded")).toBe("false");
  });
});

describe("sidebar", () => {
  function mount(start: Route = { name: "project", projectId: "p1" }) {
    store();
    const { rerender } = render(
      <Layout route={start}>
        <div>page</div>
      </Layout>,
    );
    const side = within(document.querySelector("aside")! as HTMLElement);
    return { side, go: (route: Route) => rerender(<Layout route={route}><div>page</div></Layout>) };
  }

  it("folds subagents under their parent; a detached chat stays a chat of its own", async () => {
    const { side } = mount();
    expect(side.getByText("Build the importer")).toBeTruthy();
    expect(side.getByText("Update the docs")).toBeTruthy();
    expect(side.queryByText("Write the parser")).toBeNull();

    await userEvent.click(side.getByRole("button", { name: "2 subagents, 1 running" }));
    const row = side.getByText("Write the parser").closest("li")!;
    expect(row.getAttribute("data-depth")).toBe("1");
    expect(side.getByText("Check the fixtures")).toBeTruthy();
    // A finished one-shot is not listed.
    expect(side.queryByText("Read the spec")).toBeNull();
    // Under the parent in the list.
    expect(side.getByText("Build the importer").closest("li")!.contains(row)).toBe(true);
  });

  it("opens folded subagents when one of them is the chat that is open", () => {
    const { side } = mount({ name: "block", blockId: "h2", tab: "session" });
    expect(side.getByText("Check the fixtures").closest("li")?.getAttribute("data-depth")).toBe("1");
  });

  it("lists a finished one-shot only while it is the chat that is open", () => {
    const { side, go } = mount({ name: "block", blockId: "f1", tab: "session" });
    expect(side.getByText("Read the spec").closest("li")?.getAttribute("data-depth")).toBe("1");
    go({ name: "block", blockId: "h1", tab: "session" });
    expect(side.queryByText("Read the spec")).toBeNull();
  });

  it("keeps chats whose branch was cleaned up: they have no lane but are still under their parent", () => {
    const gone = { ...finished, branch: "par-spec" };
    appStore.set((s) => ({ ...s, projects: [project()], nodes: [], graphs: { p1: { ...graph([lane({ branch: "main", blocks: [parent] })]), cleaned_up: [gone] } } }));
    render(
      <Layout route={{ name: "block", blockId: "f1", tab: "session" }}>
        <div />
      </Layout>,
    );
    const side = within(document.querySelector("aside")! as HTMLElement);
    expect(side.getByText("Read the spec").closest("li")?.getAttribute("data-depth")).toBe("1");
  });

  it("a subagent's Needs you is the parent's, which is the chat to open", () => {
    store([parent, { ...helper, status: "needs_approval" }, checker]);
    render(
      <Layout route={{ name: "project", projectId: "p1" }}>
        <div />
      </Layout>,
    );
    const row = within(document.querySelector("aside")! as HTMLElement).getByText("Build the importer").closest("li")!;
    expect(within(row).getAllByRole("img", { name: "Needs you" }).length).toBeGreaterThan(0);
  });
});
