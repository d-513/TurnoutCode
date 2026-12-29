import { beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { OAuthGrant, User } from "../../bindings";
import { OAuthAuthorize } from "../auth/OAuthAuthorize";
import { SettingsView } from "../settings/SettingsView";
import { setToken } from "../../api/client";
import { appStore, resetAppStore } from "../../store/app";
import { callBody, mockFetch } from "../../test/fixtures";
import { parseRoute } from "../../lib/router";

const makeUser = (): User => ({
  id: "u-alice",
  username: "alice",
  display_name: "Alice",
  email: "alice@example.com",
  role: "user",
  has_password: true,
  oidc_providers: [],
  disabled: false,
  created_at: Date.now() - 86_400_000,
  updated_at: Date.now() - 86_400_000,
});

beforeEach(() => {
  setToken("t");
  resetAppStore();
  appStore.set((s) => ({ ...s, currentUser: makeUser() }));
});

describe("OAuthAuthorize", () => {
  it("parses #/oauth/authorize hash route with query parameters", () => {
    const r = parseRoute("#/oauth/authorize?client_id=tc_1&redirect_uri=http%3A%2F%2F127.0.0.1%3A9999%2Fcb&code_challenge=abc");
    expect(r).toEqual({
      name: "oauth-authorize",
      params: {
        client_id: "tc_1",
        redirect_uri: "http://127.0.0.1:9999/cb",
        code_challenge: "abc",
      },
    });
  });

  it("displays client details and scopes and posts approval decision", async () => {
    const onRedirect = vi.fn();

    const fetch = mockFetch({
      "GET /oauth/authorize/info": () => ({
        client_id: "tc_123",
        client_name: "Claude Desktop",
        client_uri: "https://claude.ai",
        redirect_uri: "http://127.0.0.1:43210/cb",
        scopes: [{ name: "mcp:full", description: "Full access to your Turnout Hub account." }],
        state: "st-9",
        resource: null,
      }),
      "POST /oauth/authorize/decision": () => ({
        redirect_to: "http://127.0.0.1:43210/cb?code=tac_xyz&state=st-9",
      }),
    });

    render(
      <OAuthAuthorize
        onRedirect={onRedirect}
        params={{
          response_type: "code",
          client_id: "tc_123",
          redirect_uri: "http://127.0.0.1:43210/cb",
          scope: "mcp:full",
          state: "st-9",
          code_challenge: "abc123",
          code_challenge_method: "S256",
        }}
      />,
    );

    expect(await screen.findByText("Claude Desktop")).toBeTruthy();
    expect(screen.getByText("mcp:full")).toBeTruthy();
    expect(screen.getByText("@alice")).toBeTruthy();

    await userEvent.click(screen.getByRole("button", { name: "Approve access" }));
    await waitFor(() =>
      expect(callBody(fetch, "POST /oauth/authorize/decision")).toMatchObject({
        approved: true,
        client_id: "tc_123",
        redirect_uri: "http://127.0.0.1:43210/cb",
        code_challenge: "abc123",
        code_challenge_method: "S256",
      }),
    );
    expect(onRedirect).toHaveBeenCalledWith("http://127.0.0.1:43210/cb?code=tac_xyz&state=st-9");
  });
});

describe("SettingsView — Account MCP section", () => {
  it("shows MCP endpoint URL and lists/revokes connected OAuth apps", async () => {
    let grants: OAuthGrant[] = [
      {
        id: "grant-1",
        client_id: "tc_1",
        client_name: "Cursor MCP",
        client_uri: null,
        scope: "mcp:full",
        created_at: Date.now() - 60_000,
        last_used_at: null,
        access_expires_at: Date.now() + 3_600_000,
        refresh_expires_at: Date.now() + 86_400_000,
      },
    ];
    mockFetch({
      "GET /auth/me": () => makeUser(),
      "GET /auth/methods": () => ({ password: true, oidc: null }),
      "GET /auth/tokens": () => [],
      "GET /oauth/grants": () => grants,
      "DELETE /oauth/grants/grant-1": () => {
        grants = [];
        return new Response(null, { status: 204 });
      },
    });

    render(<SettingsView tab="account" />);
    expect((await screen.findByTestId("mcp-endpoint-url")).textContent).toContain("/mcp");
    expect(await screen.findByText("Cursor MCP")).toBeTruthy();

    await userEvent.click(screen.getByRole("button", { name: "Revoke" }));
    expect(await screen.findByText("No connected MCP apps")).toBeTruthy();
  });
});
