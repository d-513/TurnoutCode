import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { ChatPorts } from "../blocks/ChatPorts";
import { chatIsHere, forwardCommand, portLabel, portUrl, slugify } from "../../lib/ports";
import { setToken } from "../../api/client";
import { hubLink, resetHubLink } from "../../api/hub";
import { appStore, handleServerEvent, resetAppStore } from "../../store/app";
import { block, callBody, mockFetch, node, project } from "../../test/fixtures";
import type { ChatPorts as Ports, OpenPort } from "../../bindings";

const open = (o: Partial<OpenPort> = {}): OpenPort => ({ port: 20012, addr: "127.0.0.1", pid: 1, process: "vite", web: true, title: null, left_running: false, ...o });
const ports = (...p: OpenPort[]): Ports => ({ start: 20010, end: 20019, open: p });
const hub = { protocol: "http:", hostname: "127.0.0.1", port: "7878" };

describe("portUrl", () => {
  it("is localhost on the chat's own computer", () => {
    expect(portUrl({ branch: "feat/x" }, 20012, { onNode: true, projectName: "My Proj", previewDomain: "p.example", hub })).toBe("http://localhost:20012");
  });
  it("goes through the Hub's preview host elsewhere, slugged as the Hub does", () => {
    const ctx = { onNode: false, projectName: "My Proj", previewDomain: null, hub };
    expect(portUrl({ branch: "feat/Login Page" }, 20012, ctx)).toBe("http://20012-feat-login-page.my-proj.localhost:7878");
    expect(portUrl({ branch: "main" }, 3000, { ...ctx, previewDomain: "preview.example.com", hub: { protocol: "https:", hostname: "h", port: "" } })).toBe("https://3000-main.my-proj.preview.example.com");
  });
  it("slugs like the Hub and knows who is here", () => {
    expect(slugify("--Feat//X_y--")).toBe("feat-x-y");
    expect(chatIsHere("n1", "n1", true)).toBe(true);
    expect(chatIsHere("n1", "n1", false)).toBe(false);
    expect(chatIsHere("n1", null, true)).toBe(false);
    expect(chatIsHere(null, null, true)).toBe(false);
    expect(portLabel({ port: 5432, process: "" })).toBe(":5432");
    expect(portLabel({ port: 20018, process: "vite", inner: 3000 })).toBe(":20018 → 3000 vite");
    expect(forwardCommand("b1", 5432)).toBe("turnout forward b1 5432");
  });
});

describe("store", () => {
  it("keeps a chat's ports and drops them", () => {
    resetAppStore();
    appStore.set((s) => ({ ...s, details: { b1: { block: block({ id: "b1" }), dependencies: [], lease: null, workspace: null, pr: null, live: [], pins: [], browser: null, ports: null } } }));
    handleServerEvent({ type: "ports_changed", block_id: "b1", ports: ports(open()) });
    expect(appStore.get().details.b1.ports?.open[0].port).toBe(20012);
    handleServerEvent({ type: "ports_changed", block_id: "b1", ports: null });
    expect(appStore.get().details.b1.ports).toBeNull();
  });
});

describe("ChatPorts", () => {
  const win = window as { __TAURI_INTERNALS__?: unknown };
  beforeEach(() => {
    setToken("t");
    resetAppStore();
    resetHubLink("online");
  });
  afterEach(() => {
    cleanup();
    delete win.__TAURI_INTERNALS__;
    vi.unstubAllGlobals();
  });
  const b = block({ id: "b1", branch: "feat/x" });
  const mount = (p: Ports | null, node?: string) => render(<ChatPorts block={b} ports={p} project={project({ name: "My Proj" })} node={node ?? "n1"} />);

  it("says nothing before the chat has a port block", () => {
    mockFetch({});
    mount(null);
    expect(screen.queryByRole("button", { name: /^Ports/ })).toBeNull();
  });

  it("is only a plug with nothing open, and has the block and its variables in its panel", async () => {
    mockFetch({});
    mount(ports());
    // No words in the bar: the block is in the plug's name (and its tooltip).
    const plug = screen.getByRole("button", { name: "Ports :20010–20019, nothing listens yet" });
    expect(plug.textContent).toBe("");
    expect(screen.queryByText(":20010–20019")).toBeNull();
    await userEvent.click(plug);
    expect(screen.getByText(":20010–20019")).toBeTruthy();
    expect(screen.getByText("Nothing listens yet.")).toBeTruthy();
    expect(screen.getByText("API_PORT").nextSibling?.textContent).toBe("20011");
    expect(screen.getByText("TURNOUT_PORT_RANGE_END").nextSibling?.textContent).toBe("20019");
  });

  it("opens a web port through the Hub's preview and copies the forward command for the others", async () => {
    mockFetch({ "GET /settings": () => ({ preview_domain: "preview.localhost" }), "GET /nodes": () => [node({ id: "n1" })] });
    const copy = vi.fn(async () => {});
    vi.stubGlobal("navigator", { ...navigator, clipboard: { writeText: copy } });
    mount(ports(open(), open({ port: 20013, process: "postgres", web: false })));
    const web = screen.getByRole("link", { name: ":20012 vite" });
    expect(web.getAttribute("target")).toBe("_blank");
    await waitFor(() => expect(web.getAttribute("href")).toMatch(/^http:\/\/20012-feat-x\.my-proj\.preview\.localhost(:\d+)?$/));
    await userEvent.click(screen.getByRole("button", { name: ":20013 postgres" }));
    expect(copy).toHaveBeenCalledWith("turnout forward b1 20013");
  });

  it("opens localhost on the chat's own computer, also with the Hub gone", async () => {
    win.__TAURI_INTERNALS__ = { invoke: async (cmd: string) => (cmd === "daemon_status" ? { node_id: "n1" } : null) };
    mockFetch({});
    appStore.set((s) => ({ ...s, nodes: [node({ id: "n1" })] }));
    act(() => hubLink.set((l) => ({ ...l, state: "offline" })));
    mount(ports(open(), open({ port: 20013, process: "postgres", web: false })));
    await waitFor(() => expect(screen.getByRole("link", { name: ":20012 vite" }).getAttribute("href")).toBe("http://localhost:20012"));
    expect((screen.getByRole("button", { name: ":20013 postgres" }) as HTMLButtonElement).disabled).toBe(true);
  });

  it("shows two ports in the bar, pages first, and the rest in the panel", async () => {
    mockFetch({ "GET /settings": () => ({ preview_domain: "x.test" }) });
    mount(ports(open({ port: 20011, process: "postgres", web: false }), open({ port: 20012, process: "redis", web: false }), open({ port: 20013 })));
    const bar = screen.getAllByRole("link").concat(screen.getAllByRole("button")).map((e) => e.textContent);
    expect(bar).toEqual([":20013 vite", "", ":20011 postgres", "+1"]);
    await userEvent.click(screen.getByRole("button", { name: "1 more port" }));
    expect(screen.getByText("Listening")).toBeTruthy();
    expect(screen.getByRole("button", { name: ":20012 redis" })).toBeTruthy();
  });

  it("says what was left running and stops it", async () => {
    const fetch = mockFetch({ "POST /blocks/b1/ports/20012/stop": () => b, "GET /settings": () => ({ preview_domain: "x.test" }) });
    mount(ports(open({ left_running: true })));
    expect(screen.getByText("left running")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Stop" }));
    await waitFor(() => expect(callBody(fetch, "POST /blocks/b1/ports/20012/stop")).toEqual({}));
  });
});
