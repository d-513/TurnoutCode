import { describe, expect, it } from "vitest";
import { api, getToken, HubError, onTokenChange, setToken, wsUrl } from "./client";
import { mockFetch, callBody } from "../test/fixtures";

describe("api client", () => {
  it("sends the bearer token and JSON body", async () => {
    setToken("tok-1");
    const fetch = mockFetch({ "POST /projects": (b) => ({ id: "p1", ...(b as object) }) });
    const p = await api.createProject({ name: "api", origin_url: null, default_branch: null });
    expect(p.name).toBe("api");
    const init = fetch.mock.calls[0][1]!;
    expect((init.headers as Record<string, string>).Authorization).toBe("Bearer tok-1");
    expect(callBody(fetch, "POST /projects")).toEqual({ name: "api", origin_url: null, default_branch: null });
  });

  it("encodes path params and query strings", async () => {
    const fetch = mockFetch({ "GET /blocks/a%2Fb/events": () => [] });
    await api.listEvents("a/b", 7);
    expect(String(fetch.mock.calls[0][0])).toBe("/api/v1/blocks/a%2Fb/events?after_seq=7");
  });

  it("throws HubError with the ApiError body", async () => {
    mockFetch({ "GET /projects": () => new Response(JSON.stringify({ code: "conflict", message: "nope" }), { status: 409 }) });
    const err = await api.listProjects().catch((e) => e);
    expect(err).toBeInstanceOf(HubError);
    expect(err.status).toBe(409);
    expect(err.body.code).toBe("conflict");
  });

  it("clears the session on 401 and notifies listeners", async () => {
    setToken("stale");
    const seen: (string | null)[] = [];
    const off = onTokenChange((t) => seen.push(t));
    mockFetch({ "GET /nodes": () => new Response(JSON.stringify({ code: "unauthorized", message: "" }), { status: 401 }) });
    await expect(api.listNodes()).rejects.toBeInstanceOf(HubError);
    expect(getToken()).toBeNull();
    expect(seen).toEqual([null]);
    off();
  });

  it("does not clear the session when login itself fails", async () => {
    mockFetch({ "POST /auth/login": () => new Response(JSON.stringify({ code: "unauthorized", message: "bad" }), { status: 401 }) });
    await expect(api.login({ username: "a", password: "b" })).rejects.toBeInstanceOf(HubError);
  });

  it("handles empty 204 responses", async () => {
    mockFetch({ "POST /nodes/n1/destroy": () => new Response(null, { status: 204 }) });
    await expect(api.destroyNode("n1")).resolves.toBeUndefined();
  });

  it("builds ws urls with the token", () => {
    setToken("a b");
    expect(wsUrl("/ws", { protocol: "https:", host: "hub.example" })).toBe("wss://hub.example/api/v1/ws?token=a%20b");
    expect(wsUrl("/terminals/x/pty", { protocol: "http:", host: "localhost:5173" })).toBe(
      "ws://localhost:5173/api/v1/terminals/x/pty?token=a%20b",
    );
  });
});
