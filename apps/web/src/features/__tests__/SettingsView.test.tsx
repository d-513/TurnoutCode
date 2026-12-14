import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { HubSettings } from "../../bindings";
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
  run_chats: true,
  launch_sandboxes: true,
  state_dir: "/Users/me/.local/state/turnout",
  settings_path: "/Users/me/.config/turnout/settings.json",
  saved: {},
  restart_required: false,
  ...o,
});

describe("SettingsView — This computer", () => {
  it("explains where local settings live when running in a plain browser", () => {
    render(<SettingsView tab="local" />);
    expect(screen.getByRole("tab", { name: /This computer/ }).getAttribute("aria-selected")).toBe("true");
    expect(screen.getByText("These settings live on each computer")).toBeTruthy();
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
    render(<SettingsView tab="local" />);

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

  it("switches the two roles separately and keeps at least one on", async () => {
    const invoke = vi.fn(async (_cmd: string, args?: Record<string, unknown>) =>
      args ? local({ ...(args.patch as LocalSettingsPatch), restart_required: true }) : local(),
    );
    (window as Win).__TAURI_INTERNALS__ = { invoke };
    render(<SettingsView tab="local" />);
    const chats = (await screen.findByRole("switch", { name: "Run chats" })) as HTMLButtonElement;
    const sandboxes = screen.getByRole("switch", { name: "Launch sandboxes" }) as HTMLButtonElement;
    await userEvent.click(chats);
    expect(chats.getAttribute("aria-checked")).toBe("false");
    expect(sandboxes.disabled).toBe(true);
    await userEvent.click(screen.getByRole("button", { name: "Save local settings" }));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("update_local_settings", { patch: { run_chats: false } }));
    expect(await screen.findByText(/take effect after restarting the daemon/)).toBeTruthy();
  });

  it("hides the roles when the local daemon doesn't know them", async () => {
    (window as Win).__TAURI_INTERNALS__ = { invoke: async () => local({ run_chats: undefined, launch_sandboxes: undefined }) };
    render(<SettingsView tab="local" />);
    await screen.findByLabelText("Node name");
    expect(screen.queryByRole("switch")).toBeNull();
  });
});

describe("SettingsView — Hub", () => {
  const hub: HubSettings = {
    hub_data_dir: "/var/lib/turnout",
    preview_domain: "preview.localhost",
    github_poll_secs: 60,
    github_configured: false,
    default_branch: "main",
    endpoint_id: "hubep123",
  };

  it("updates global Hub settings with only the changed fields", async () => {
    const fetch = mockFetch({
      "GET /settings": () => hub,
      "PATCH /settings": (b) => ({ ...hub, github_poll_secs: (b as { github_poll_secs: number }).github_poll_secs }),
    });
    render(<SettingsView tab="hub" />);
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
