import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { HarnessProfileMeta, HubSettings } from "../../bindings";
import { SettingsView } from "../settings/SettingsView";
import { setToken } from "../../api/client";
import { appStore, resetAppStore } from "../../store/app";
import type { LocalSettings, LocalSettingsPatch } from "../../lib/tauri";
import { callBody, mockFetch } from "../../test/fixtures";

type Win = { __TAURI_INTERNALS__?: unknown };

beforeEach(() => {
  setToken("t");
  resetAppStore();
});
afterEach(() => {
  delete (window as Win).__TAURI_INTERNALS__;
});

const local = (o: Partial<LocalSettings> = {}): LocalSettings => ({
  node_name: "laptop",
  code_root: "/Users/me/code",
  worktree_root: null,
  worktree_pattern: "/Users/me/code/<repo>-turnout/<branch>",
  hub_url: "http://localhost:7878",
  cas_debounce_ms: 2000,
  home_dir: "/Users/me/.turnout",
  settings_path: "/Users/me/.turnout/settings.json",
  saved: {},
  restart_required: false,
  ...o,
});

describe("SettingsView — Local node", () => {
  it("explains where local settings live when running in a plain browser", () => {
    render(<SettingsView />);
    expect(screen.getByRole("tab", { name: /Local node/ }).getAttribute("aria-selected")).toBe("true");
    expect(screen.getByText("Local node settings live on each device")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Save local settings" })).toBeNull();
  });

  it("loads, edits and saves local settings over Tauri IPC and shows the restart banner", async () => {
    let current = local();
    const invoke = vi.fn(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "get_local_settings") return current;
      if (cmd === "update_local_settings") {
        const patch = args?.patch as LocalSettingsPatch;
        current = local({ ...patch, saved: patch, restart_required: "node_name" in patch, worktree_root: patch.worktree_root || null });
        return current;
      }
      throw new Error(`unexpected ${cmd}`);
    });
    (window as Win).__TAURI_INTERNALS__ = { invoke };
    render(<SettingsView />);

    const name = (await screen.findByLabelText("Node name")) as HTMLInputElement;
    expect(name.value).toBe("laptop");
    expect(screen.getByText("/Users/me/code/<repo>-turnout/<branch>", { selector: "[data-testid=worktree-preview]" })).toBeTruthy();
    const save = screen.getByRole("button", { name: "Save local settings" }) as HTMLButtonElement;
    expect(save.disabled).toBe(true);
    expect(screen.queryByText(/take effect after restarting the daemon/)).toBeNull();

    await userEvent.clear(name);
    await userEvent.type(name, "studio");
    await userEvent.type(screen.getByLabelText("Worktrees folder"), "/Users/me/wt");
    expect(screen.getByTestId("worktree-preview").textContent).toBe("/Users/me/wt/<repo>/<branch>");
    await userEvent.click(save);

    await waitFor(() => expect(invoke).toHaveBeenCalledWith("update_local_settings", { patch: { node_name: "studio", worktree_root: "/Users/me/wt" } }));
    expect(await screen.findByText(/take effect after restarting the daemon/)).toBeTruthy();
    expect(appStore.get().notices.at(-1)?.message).toBe("Local settings saved");
    expect((screen.getByLabelText("Node name") as HTMLInputElement).value).toBe("studio");
  });
});

describe("SettingsView — Hub & auth sync", () => {
  const hub: HubSettings = {
    hub_data_dir: "/var/lib/turnout",
    preview_domain: "preview.localhost",
    github_poll_secs: 60,
    github_configured: false,
    default_branch: "main",
    endpoint_id: "hubep123",
  };

  it("lists, adds and deletes encrypted auth profiles", async () => {
    let profiles: HarnessProfileMeta[] = [{ id: "hp1", name: "claude-work", updated_at: Date.now() }];
    const fetch = mockFetch({
      "GET /harness-profiles": () => profiles,
      "POST /harness-profiles": (b) => {
        const meta = { id: "hp2", name: (b as { name: string }).name, updated_at: Date.now() };
        profiles = [...profiles, meta];
        return meta;
      },
      "DELETE /harness-profiles/hp1": () => {
        const gone = profiles[0];
        profiles = profiles.filter((p) => p.id !== "hp1");
        return gone;
      },
      "GET /settings": () => hub,
    });
    render(<SettingsView />);
    await userEvent.click(screen.getByRole("tab", { name: /Hub & auth sync/ }));
    const list = await screen.findByRole("list", { name: "Auth profiles" });
    expect(within(list).getByText("claude-work")).toBeTruthy();

    await userEvent.click(screen.getByRole("button", { name: "Add profile" }));
    const dialog = screen.getByRole("dialog");
    await userEvent.type(within(dialog).getByLabelText("Profile name"), "claude-personal");
    await userEvent.click(within(dialog).getByRole("checkbox", { name: /claude_code/ }));
    await userEvent.type(within(dialog).getByLabelText("Variable name"), "ANTHROPIC_API_KEY");
    await userEvent.type(within(dialog).getByLabelText("Variable value"), "sk-secret");
    await userEvent.click(within(dialog).getByRole("button", { name: "Save profile" }));
    expect(await within(list).findByText("claude-personal")).toBeTruthy();
    expect(callBody(fetch, "POST /harness-profiles")).toEqual({
      name: "claude-personal",
      secret: { env: { ANTHROPIC_API_KEY: "sk-secret" }, files: {}, mcp_servers: null, global_instructions: null },
      bind_harnesses: ["claude_code"],
    });

    await userEvent.click(screen.getByRole("button", { name: "Delete profile claude-work" }));
    await userEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Delete profile" }));
    await waitFor(() => expect(screen.queryByText("claude-work")).toBeNull());
    expect(fetch.mock.calls.some(([u, init]) => String(u).endsWith("/harness-profiles/hp1") && init?.method === "DELETE")).toBe(true);
    expect(appStore.get().notices.at(-1)?.message).toBe("Deleted profile claude-work");
  });

  it("updates global Hub settings with only the changed fields", async () => {
    const fetch = mockFetch({
      "GET /harness-profiles": () => [],
      "GET /settings": () => hub,
      "PATCH /settings": (b) => ({ ...hub, github_poll_secs: (b as { github_poll_secs: number }).github_poll_secs }),
    });
    render(<SettingsView />);
    await userEvent.click(screen.getByRole("tab", { name: /Hub & auth sync/ }));
    expect(await screen.findByText("No auth profiles yet")).toBeTruthy();
    const poll = (await screen.findByLabelText("GitHub poll interval")) as HTMLInputElement;
    expect(screen.getByText("Not configured")).toBeTruthy();
    const save = screen.getByRole("button", { name: "Save Hub settings" }) as HTMLButtonElement;
    expect(save.disabled).toBe(true);

    await userEvent.clear(poll);
    await userEvent.type(poll, "5");
    expect(save.disabled).toBe(true); // below the 10s minimum
    await userEvent.type(poll, "0");
    await userEvent.click(save);
    await waitFor(() => expect(appStore.get().notices.at(-1)?.message).toBe("Hub settings saved"));
    expect(callBody(fetch, "PATCH /settings")).toEqual({ preview_domain: null, default_branch: null, github_poll_secs: 50 });
    expect(save.disabled).toBe(true);
  });
});
