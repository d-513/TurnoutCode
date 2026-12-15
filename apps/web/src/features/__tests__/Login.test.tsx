import { beforeEach, describe, expect, it } from "vitest";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { App } from "../../App";
import { getToken, setToken } from "../../api/client";
import { appStore, resetAppStore } from "../../store/app";
import { callBody, mockFetch } from "../../test/fixtures";

beforeEach(() => {
  setToken(null);
  resetAppStore();
  // Keep the realtime stream inert.
  globalThis.WebSocket = class {
    close() {}
  } as unknown as typeof WebSocket;
});

describe("Login", () => {
  it("logs in with username/password and persists the session", async () => {
    const fetch = mockFetch({
      "POST /auth/login": () => ({ token: "sess-1", expires_at: 0 }),
      "GET /projects": () => [],
    });
    render(<App />);
    await userEvent.type(screen.getByLabelText("Password"), "hunter2");
    await userEvent.click(screen.getByRole("button", { name: "Sign in" }));
    await waitFor(() => expect(getToken()).toBe("sess-1"));
    expect(callBody(fetch, "POST /auth/login")).toEqual({ username: "admin", password: "hunter2" });
    expect(await screen.findByText("No projects yet")).toBeTruthy();
    expect(appStore.get().token).toBe("sess-1");
  });

  it("shows the Hub error on bad credentials", async () => {
    mockFetch({
      "POST /auth/login": () => new Response(JSON.stringify({ code: "unauthorized", message: "invalid credentials" }), { status: 401 }),
    });
    render(<App />);
    await userEvent.type(screen.getByLabelText("Password"), "x");
    await userEvent.click(screen.getByRole("button", { name: "Sign in" }));
    expect((await screen.findByRole("alert")).textContent).toContain("invalid credentials");
    expect(getToken()).toBeNull();
  });

  it("validates a dev bearer token before accepting it", async () => {
    let auth = "";
    mockFetch({
      "GET /projects": () => {
        return auth === "Bearer good" ? [] : new Response(JSON.stringify({ code: "unauthorized", message: "bad token" }), { status: 401 });
      },
    });
    const realFetch = globalThis.fetch;
    globalThis.fetch = ((input: RequestInfo, init?: RequestInit) => {
      auth = (init?.headers as Record<string, string>)?.Authorization ?? "";
      return realFetch(input, init);
    }) as typeof fetch;

    render(<App />);
    await userEvent.click(screen.getByRole("tab", { name: "API token" }));
    await userEvent.type(screen.getByLabelText("Bearer token"), "bad");
    await userEvent.click(screen.getByRole("button", { name: "Sign in" }));
    expect((await screen.findByRole("alert")).textContent).toContain("bad token");
    expect(getToken()).toBeNull();

    await userEvent.clear(screen.getByLabelText("Bearer token"));
    await userEvent.type(screen.getByLabelText("Bearer token"), "good");
    await userEvent.click(screen.getByRole("button", { name: "Sign in" }));
    await waitFor(() => expect(getToken()).toBe("good"));
  });

  it("logs out from Settings", async () => {
    setToken("t");
    mockFetch({ "GET /projects": () => [] });
    render(<App />);
    await screen.findByText("No projects yet");
    location.hash = "#/settings/hub";
    await userEvent.click(await screen.findByRole("button", { name: /Sign out/ }));
    expect(getToken()).toBeNull();
    expect(await screen.findByRole("button", { name: "Sign in" })).toBeTruthy();
  });
});
