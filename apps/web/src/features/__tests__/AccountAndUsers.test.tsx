import { beforeEach, describe, expect, it } from "vitest";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { User, UserToken } from "../../bindings";
import { SettingsView } from "../settings/SettingsView";
import { setToken } from "../../api/client";
import { appStore, resetAppStore } from "../../store/app";
import { callBody, mockFetch } from "../../test/fixtures";

const makeUser = (o: Partial<User> = {}): User => ({
  id: "u-admin",
  username: "admin",
  display_name: "Admin User",
  email: "admin@example.com",
  role: "admin",
  has_password: true,
  oidc_providers: [],
  disabled: false,
  created_at: Date.now() - 86_400_000,
  updated_at: Date.now() - 86_400_000,
  ...o,
});

beforeEach(() => {
  setToken("t");
  resetAppStore();
});

describe("SettingsView — Account", () => {
  it("shows profile, updates password, and creates/revokes personal API tokens", async () => {
    const me = makeUser();
    let tokens: UserToken[] = [];
    const fetch = mockFetch({
      "GET /auth/me": () => me,
      "GET /auth/methods": () => ({ password: true, oidc: null }),
      "GET /auth/tokens": () => tokens,
      "PUT /auth/password": () => new Response(null, { status: 204 }),
      "POST /auth/tokens": (body) => {
        const b = body as { label: string };
        const info: UserToken = {
          id: "tok-1",
          label: b.label,
          created_at: Date.now(),
          last_used_at: null,
          expires_at: null,
        };
        tokens = [info];
        return { token: "tu_secret_once_only", info };
      },
      "DELETE /auth/tokens/tok-1": () => {
        tokens = [];
        return new Response(null, { status: 204 });
      },
    });

    render(<SettingsView tab="account" />);
    expect(await screen.findByText("admin@example.com")).toBeTruthy();

    // Change password
    await userEvent.type(screen.getByLabelText("Current password"), "old-password-1");
    await userEvent.type(screen.getByLabelText("New password"), "new-password-2");
    await userEvent.type(screen.getByLabelText("Confirm new password"), "new-password-2");
    await userEvent.click(screen.getByRole("button", { name: "Update password" }));
    await waitFor(() =>
      expect(callBody(fetch, "PUT /auth/password")).toEqual({
        current_password: "old-password-1",
        new_password: "new-password-2",
      }),
    );

    // Create personal API token and verify one-time reveal
    await userEvent.click(screen.getByRole("button", { name: "New token" }));
    await userEvent.type(screen.getByLabelText("Label"), "Laptop CLI");
    await userEvent.click(screen.getByRole("button", { name: "Create token" }));
    expect((await screen.findByTestId("minted-token")).textContent).toBe("tu_secret_once_only");
    expect(await screen.findByText("Laptop CLI")).toBeTruthy();

    // Revoke token
    await userEvent.click(screen.getByRole("button", { name: "Revoke" }));
    expect(await screen.findByText("No personal API tokens")).toBeTruthy();
  });
});

describe("SettingsView — Users (admin)", () => {
  it("hides Users tab for non-admin users", () => {
    appStore.set((s) => ({ ...s, currentUser: makeUser({ id: "u-2", username: "alice", role: "user" }) }));
    render(<SettingsView tab="account" />);
    expect(screen.queryByRole("tab", { name: "Users" })).toBeNull();
  });

  it("lists users, protects self/last-admin, creates a user, and toggles disable", async () => {
    const admin = makeUser();
    let list: User[] = [admin];
    appStore.set((s) => ({ ...s, currentUser: admin }));

    mockFetch({
      "GET /users": () => list,
      "POST /users": (body) => {
        const b = body as { username: string; role: "admin" | "user" };
        const created = makeUser({ id: "u-alice", username: b.username, display_name: null, email: null, role: b.role });
        list = [...list, created];
        return created;
      },
      "PATCH /users/u-alice": (body) => {
        const b = body as { disabled?: boolean };
        list = list.map((u) => (u.id === "u-alice" ? { ...u, disabled: !!b.disabled } : u));
        return list.find((u) => u.id === "u-alice")!;
      },
    });

    render(<SettingsView tab="users" />);
    expect(screen.getByRole("tab", { name: "Users" })).toBeTruthy();
    expect(await screen.findByText("@admin")).toBeTruthy();
    // Self/last-admin delete button is disabled
    expect((screen.getByRole("button", { name: "Delete" }) as HTMLButtonElement).disabled).toBe(true);

    // Create a regular user
    await userEvent.click(screen.getByRole("button", { name: "Add user" }));
    await userEvent.type(screen.getByLabelText("Username"), "alice");
    await userEvent.type(screen.getByLabelText("Initial password (optional)"), "alice-pw-123");
    await userEvent.click(screen.getByRole("button", { name: "Create user" }));
    expect(await screen.findByText("@alice")).toBeTruthy();

    // Disable alice
    const disableButtons = screen.getAllByRole("button", { name: "Disable" });
    await userEvent.click(disableButtons[1]);
    expect(await screen.findByText("disabled")).toBeTruthy();
  });
});
