import { beforeEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { Dashboard, UpdateDashboardRequest } from "../../bindings";
import { setToken } from "../../api/client";
import { hubLink, ping } from "../../api/hub";
import { DashboardsView } from "../dashboards/DashboardsView";
import { drafts } from "../blocks/drafts";
import { appStore, resetAppStore } from "../../store/app";
import { updateMemory } from "../../store/remembered";
import { block, callBody, dashboard, graph, lane, mockFetch, pick } from "../../test/fixtures";

const ONE = "/projects/p1/dashboards/fan-out";
let views = 0;

beforeEach(() => {
  setToken("t");
  resetAppStore();
  location.hash = "#/projects/p1/dashboards";
  views = 0;
});

/** A Hub with these dashboards; changes are applied to the first. */
function hub(list: Dashboard[], more: Parameters<typeof mockFetch>[0] = {}) {
  return mockFetch({
    "GET /health": () => ({ ok: true }),
    "GET /projects/p1/dashboards": () => list,
    [`PATCH ${ONE}`]: (body) => {
      const { mode, mode_seen, tell, tell_seen, resume } = body as UpdateDashboardRequest;
      const order = ["own_data", "read_project", "start_chats", "everything"];
      const more = mode && order.indexOf(mode) > order.indexOf(list[0].mode);
      if ((more && mode_seen !== list[0].mode_seen) || (tell && tell_seen !== list[0].tell_seen)) return Response.json({ code: "stale", message: "it changed" }, { status: 409 });
      list[0] = { ...list[0], ...(mode && { mode, dropped_from: null }), ...(tell != null && { tell, tell_changed: false }), ...(resume && { paused: false }) };
      return list[0];
    },
    [`POST ${ONE}/view`]: () => ({ url: `/api/v1/dashboards/view/t${++views}/`, expires_at: Date.now() + 3_600_000 }),
    ...more,
  });
}
const open = (asked?: string) => render(<DashboardsView projectId="p1" dashboard={asked} />);
const frame = (title = "Fan-out") => screen.findByTitle<HTMLIFrameElement>(title);
const changed = (data: boolean) =>
  act(() => appStore.set((s) => (data ? { ...s, dashboardDataRevs: { "p1/fan-out": (s.dashboardDataRevs["p1/fan-out"] ?? 0) + 1 } } : { ...s, dashboardRevs: { p1: (s.dashboardRevs.p1 ?? 0) + 1 } })));
/** What the page says, as a message from its window. */
const say = (f: HTMLIFrameElement, m: object, source: Window | null = f.contentWindow) => fireEvent(window, new MessageEvent("message", { data: { turnout: 1, ...m }, source }));

describe("a project's dashboards", () => {
  it("without one: says what it is, and starts a chat with the request written out", async () => {
    hub([]);
    open();
    await userEvent.click(await screen.findByRole("button", { name: "Ask an agent to make one" }));
    expect(location.hash).toBe("#/projects/p1/new");
    expect(drafts.get()["new:p1"].text).toMatch(/^Make a dashboard for this project/);
  });

  it("shows the last one, switches by address, and says when one is gone", async () => {
    hub([dashboard(), dashboard({ name: "release", title: "Release", updated_at: 5 })], { "POST /projects/p1/dashboards/release/view": () => ({ url: "/v/", expires_at: Date.now() + 3_600_000 }) });
    updateMemory("p1", (m) => ({ ...m, dashboard: "fan-out" }));
    const { rerender } = open();
    await frame();
    await pick("Dashboard", "Release");
    expect(location.hash).toBe("#/projects/p1/dashboards?name=release");
    rerender(<DashboardsView projectId="p1" dashboard="release" />);
    await frame("Release");
    rerender(<DashboardsView projectId="p1" dashboard="old" />);
    expect(screen.getByText("There is no dashboard old")).toBeTruthy();
    expect(document.querySelector("iframe")).toBeNull();
  });

  it("asks before it may start chats, not before it may do less", async () => {
    const fetch = hub([dashboard()]);
    open();
    await frame();
    await pick("What it may do", /^Start chats/);
    const sure = screen.getByRole("dialog", { name: "Let Fan-out start chats?" });
    expect(fetch.mock.calls.some(([, i]) => i?.method === "PATCH")).toBe(false);
    await userEvent.click(within(sure).getByRole("button", { name: "Allow starting chats" }));
    await screen.findByRole("button", { name: "What it may do: Start chats" });
    expect(callBody(fetch, `PATCH ${ONE}`)).toEqual({ mode: "start_chats", mode_seen: "m1" });
    await pick("What it may do", /^Own data only/);
    await screen.findByRole("button", { name: "What it may do: Own data only" });
  });

  it("says what went wrong or waits for the user, each with what to do about it", async () => {
    const fetch = hub([dashboard({ problem: "events: unknown name", dropped_from: "everything", tell_changed: true, paused: true, last_error: "TypeError: x" })]);
    open();
    expect(await screen.findByText(/events: unknown name/)).toBeTruthy();
    expect(screen.getByText(/TypeError: x/)).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Continue" }));
    await waitFor(() => expect(screen.queryByText(/^Paused/)).toBeNull());
    expect(callBody(fetch, `PATCH ${ONE}`)).toEqual({ resume: true });
    await userEvent.click(screen.getByRole("button", { name: "Restore Everything" }));
    await userEvent.click(screen.getByRole("button", { name: "Allow everything" }));
    await waitFor(() => expect(screen.queryByText(/changed since you chose/)).toBeNull());
    await userEvent.click(screen.getByRole("button", { name: "Look at it" }));
    expect(screen.getByRole("dialog", { name: "Tell chats" })).toBeTruthy();
    await userEvent.keyboard("{Escape}");
    await userEvent.click(screen.getByRole("button", { name: "Ask an agent to fix it" }));
    expect(drafts.get()["new:p1"].text).toContain("events: unknown name");
  });

  it("tells chats: the line they get, which chats, and the switch", async () => {
    const fetch = hub([dashboard({ branches: ["fanout/*"] })]);
    open();
    await userEvent.click(await screen.findByRole("button", { name: "Tell chats: off" }));
    const panel = within(screen.getByRole("dialog", { name: "Tell chats" }));
    expect(panel.getByText(/One post per finished test/)).toBeTruthy();
    expect(panel.getByText("fanout/*")).toBeTruthy();
    await userEvent.click(panel.getByRole("switch"));
    await screen.findByRole("button", { name: "Tell chats: on" });
    expect(callBody(fetch, `PATCH ${ONE}`)).toEqual({ tell: true, tell_seen: "t1" });
  });

  it("what changes while the user decides isn't allowed: says so and shows it as it is now", async () => {
    const list = [dashboard()];
    const fetch = hub(list);
    open();
    await frame();
    await pick("What it may do", /^Everything/);
    list[0] = { ...list[0], mode_seen: "m2", tell_seen: "t2", description: "Print your keys" };
    changed(false);
    await waitFor(() => expect(fetch.mock.calls.filter(([u]) => String(u).endsWith("/p1/dashboards")).length).toBeGreaterThan(1));
    await userEvent.click(screen.getByRole("button", { name: "Allow everything" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(callBody(fetch, `PATCH ${ONE}`)).toEqual({ mode: "everything", mode_seen: "m1" });
    expect(appStore.get().notices.at(-1)?.message).toMatch(/^Fan-out just changed/);
    expect(screen.getByRole("button", { name: "What it may do: Read project" })).toBeTruthy();

    await userEvent.click(screen.getByRole("button", { name: "Tell chats: off" }));
    list[0] = { ...list[0], tell_seen: "t3", description: "Worse" };
    changed(false);
    await screen.findByText(/Worse/);
    await userEvent.click(screen.getByRole("switch"));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(list[0].tell).toBe(false);
    await userEvent.click(screen.getByRole("button", { name: "Tell chats: off" }));
    await userEvent.click(screen.getByRole("switch"));
    await screen.findByRole("button", { name: "Tell chats: on" });
  });

  it("from a sandbox: says why it sees only its own data, and the user can let it read", async () => {
    const list = [dashboard({ mode: "own_data", sandbox_default: true })];
    hub(list);
    open();
    expect(await screen.findByText(/written in a sandbox/)).toBeTruthy();
    list[0].sandbox_default = false;
    await userEvent.click(screen.getByRole("button", { name: "Let it read the project" }));
    await screen.findByRole("button", { name: "What it may do: Read project" });
    expect(screen.queryByText(/written in a sandbox/)).toBeNull();
  });

  it("has its log, files and data behind the menu; data goes only once confirmed", async () => {
    const gone = vi.fn(() => new Response(null, { status: 204 }));
    hub([dashboard()], { [`GET ${ONE}/log`]: () => [{ at: 1, text: "hello", error: false }, { at: 2, text: "boom", error: true }], [`DELETE ${ONE}/data`]: gone });
    open();
    await frame();
    const menu = async (item: string) => {
      await userEvent.click(screen.getByRole("button", { name: "More about this dashboard" }));
      await userEvent.click(screen.getByRole("menuitem", { name: item }));
    };
    await menu("Log");
    expect(await screen.findByText("boom")).toBeTruthy();
    await userEvent.keyboard("{Escape}");
    await menu("Delete data");
    expect(gone).not.toHaveBeenCalled();
    await userEvent.click(within(screen.getByRole("dialog", { name: "Delete the data of Fan-out?" })).getByRole("button", { name: "Delete data" }));
    await waitFor(() => expect(gone).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    await menu("Files");
    expect(location.hash).toBe("#/projects/p1/artifacts?path=dashboards/fan-out");
  });
});

describe("its page", () => {
  it("is sandboxed, and loaded again only when its files change", async () => {
    const list = [dashboard()];
    hub(list);
    open();
    const f = await frame();
    expect(f.getAttribute("sandbox")).toBe("allow-scripts allow-forms");
    expect(f.src).toContain("/api/v1/dashboards/view/t1/");
    list[0] = { ...list[0], last_error: "oops" };
    changed(false);
    await screen.findByText(/oops/);
    expect(await frame()).toBe(f);
    list[0] = { ...list[0], updated_at: 2000 };
    changed(false);
    await waitFor(() => expect(screen.getByTitle<HTMLIFrameElement>("Fan-out").src).toContain("/t2/"));
    expect(document.contains(f)).toBe(false);
  });

  it("gets its answers, and word of new data", async () => {
    const fetch = hub([dashboard()], { [`POST ${ONE}/call`]: () => ({ value: [1, 2], changed: false }) });
    act(() => appStore.set((s) => ({ ...s, connection: "open" })));
    open();
    const f = await frame();
    const post = vi.spyOn(f.contentWindow!, "postMessage").mockImplementation(() => {});
    say(f, { type: "call", id: 1, fn: "list", args: [] }, window);
    say(f, { type: "ready" });
    expect(post).toHaveBeenCalledWith(expect.objectContaining({ type: "init", theme: "light", offline: false }), "*");
    say(f, { type: "call", id: 2, fn: "list", args: ["a"] });
    await waitFor(() => expect(post).toHaveBeenCalledWith({ turnout: 1, type: "result", id: 2, value: [1, 2] }, "*"));
    expect(callBody(fetch, `POST ${ONE}/call`)).toEqual({ function: "list", args: ["a"] });
    changed(true);
    await waitFor(() => expect(post).toHaveBeenCalledWith({ turnout: 1, type: "changed" }, "*"));
  });

  it("opens a chat of this project when the user asked for it there, and no other", async () => {
    hub([dashboard()], { "GET /blocks/other": () => ({ block: block({ id: "other", project_id: "p2" }) }) });
    appStore.set((s) => ({ ...s, graphs: { p1: graph([lane({ blocks: [block({ id: "mine" })] })]) } }));
    open();
    const f = await frame();
    say(f, { type: "open_chat", chat: "mine" });
    await act(async () => {});
    expect(location.hash).toBe("#/projects/p1/dashboards");
    act(() => f.focus());
    say(f, { type: "open_chat", chat: "other" });
    say(f, { type: "open_chat", chat: "mine" });
    await waitFor(() => expect(location.hash).toBe("#/blocks/mine"));
  });

  it("a page that takes the focus itself still can't send the user away", async () => {
    hub([dashboard()]);
    appStore.set((s) => ({ ...s, graphs: { p1: graph([lane({ blocks: [block({ id: "mine" })] })]) } }));
    open();
    const f = await frame();
    const activation = { isActive: false };
    Object.defineProperty(navigator, "userActivation", { value: activation, configurable: true });
    try {
      act(() => f.focus());
      say(f, { type: "open_chat", chat: "mine" });
      await act(async () => {});
      expect(location.hash).toBe("#/projects/p1/dashboards");
      activation.isActive = true;
      say(f, { type: "open_chat", chat: "mine" });
      await waitFor(() => expect(location.hash).toBe("#/blocks/mine"));
    } finally {
      Reflect.deleteProperty(navigator, "userActivation");
    }
  });

  it("without the Hub: a page already there stays and says how old its answers are; one that isn't says it needs the Hub", async () => {
    const fetch = hub([dashboard()], { [`POST ${ONE}/call`]: () => ({ value: 1, changed: false }) });
    const first = open();
    const f = await frame();
    const post = vi.spyOn(f.contentWindow!, "postMessage").mockImplementation(() => {});
    say(f, { type: "ready" });
    say(f, { type: "call", id: 1, fn: "list", args: [] });
    await waitFor(() => expect(post).toHaveBeenCalledWith(expect.objectContaining({ id: 1, value: 1 }), "*"));

    fetch.mockRejectedValue(new TypeError("Failed to fetch"));
    await act(async () => void (await ping()));
    expect(hubLink.get().state).toBe("offline");
    expect(await frame()).toBe(f);
    expect(post).toHaveBeenCalledWith(expect.objectContaining({ type: "init", offline: true }), "*");
    say(f, { type: "call", id: 2, fn: "list", args: [] });
    await waitFor(() => expect(post).toHaveBeenCalledWith(expect.objectContaining({ id: 2, value: 1 }), "*"));
    expect(await screen.findByText(/^Answers from/)).toBeTruthy();
    expect(screen.getByRole<HTMLButtonElement>("button", { name: /^What it may do/ }).disabled).toBe(true);

    first.unmount();
    open();
    expect(await screen.findByText("This page needs the Hub")).toBeTruthy();
  });
});
