import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { GitHost, HubSettings } from "../../bindings";
import { SettingsView } from "../settings/SettingsView";
import { setToken } from "../../api/client";
import { appStore, resetAppStore } from "../../store/app";
import type { AppSettings, DaemonStatus, LocalSettings, LocalSettingsPatch } from "../../lib/tauri";
import { callBody, mockFetch, pick } from "../../test/fixtures";
import { SETTINGS, searchSettings, TABS } from "../settings/searchIndex";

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
  browser_path: null,
  browser: "/usr/bin/chromium",
  desktop: {
    available: true,
    backend: "sway",
    summary: "Headless Sway (Wayland)",
    detail: "Isolated Wayland screen per chat via /usr/bin/sway and /usr/bin/wayvnc.",
  },
  run_chats: true,
  host_sandboxes: true,
  isolate_network: false,
  isolate_network_unavailable: null,
  state_dir: "/Users/me/.local/state/turnout",
  config_path: "/Users/me/.config/turnout/node.toml",
  toml: "",
  file_keys: [],
  env_overrides: [],
  allow_ui_config_edit: true,
  ui_edit_disabled_reason: null,
  restart_required: false,
  ...o,
});

const applyLocalPatch = (patch: LocalSettingsPatch, extra: Partial<LocalSettings> = {}): LocalSettings =>
  local({
    ...(patch.node_name ? { node_name: patch.node_name } : {}),
    ...(patch.code_root ? { code_root: patch.code_root } : {}),
    ...(patch.worktree_root !== undefined ? { worktree_root: patch.worktree_root || null } : {}),
    ...(patch.hub_url !== undefined ? { hub_url: patch.hub_url || null } : {}),
    ...(patch.cas_debounce_ms != null ? { cas_debounce_ms: patch.cas_debounce_ms } : {}),
    ...(patch.browser_path !== undefined ? { browser_path: patch.browser_path || null } : {}),
    ...(patch.run_chats != null ? { run_chats: patch.run_chats } : {}),
    ...(patch.host_sandboxes != null ? { host_sandboxes: patch.host_sandboxes } : {}),
    ...(patch.isolate_network != null ? { isolate_network: patch.isolate_network } : {}),
    ...(patch.toml != null ? { toml: patch.toml } : {}),
    ...extra,
  });

describe("SettingsView — This computer", () => {
  it("loads, edits and saves local settings over Tauri IPC and shows the restart banner", async () => {
    let current = local();
    const invoke = vi.fn(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "get_local_settings") return current;
      if (cmd === "update_local_settings") {
        const patch = args?.patch as LocalSettingsPatch;
        current = applyLocalPatch(patch, {
          file_keys: Object.keys(patch),
          restart_required: "node_name" in patch,
        });
        return current;
      }
      throw new Error(`unexpected ${cmd}`);
    });
    (window as Win).__TAURI_INTERNALS__ = { invoke };
    render(<SettingsView tab="local" />);

    const name = (await screen.findByLabelText("Node name")) as HTMLInputElement;
    expect(name.value).toBe("laptop");
    expect(screen.getByText("/Users/me/code/<repo>-turnout/<branch>", { selector: "[data-testid=worktree-preview]" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Save local settings" })).toBeNull();
    expect(screen.queryByText(/take effect after restarting the daemon/)).toBeNull();

    await userEvent.clear(name);
    await userEvent.type(name, "studio");
    await userEvent.type(screen.getByLabelText("Worktrees folder"), "/Users/me/wt");
    expect(screen.getByTestId("worktree-preview").textContent).toBe("/Users/me/wt/<repo>/<branch>");
    await userEvent.click(screen.getByRole("button", { name: "Save local settings" }));

    await waitFor(() => expect(invoke).toHaveBeenCalledWith("update_local_settings", { patch: { node_name: "studio", worktree_root: "/Users/me/wt" } }));
    expect(await screen.findByText(/take effect after restarting the daemon/)).toBeTruthy();
    expect(appStore.get().notices.at(-1)?.message).toBe("Local settings saved");
    expect((screen.getByLabelText("Node name") as HTMLInputElement).value).toBe("studio");
  });

  it("says which browser agents get and saves a path for it; empty clears it", async () => {
    let current = local();
    const invoke = vi.fn(async (_cmd: string, args?: Record<string, unknown>) => {
      if (args) {
        const p = args.patch as LocalSettingsPatch;
        const path = p.browser_path || null;
        current = local({ browser_path: path, browser: path, file_keys: path ? ["browser_path"] : [] });
      }
      return current;
    });
    (window as Win).__TAURI_INTERNALS__ = { invoke };
    render(<SettingsView tab="local" />);
    expect(await screen.findByText("Found: /usr/bin/chromium")).toBeTruthy();
    await userEvent.type(screen.getByLabelText("Browser"), "/opt/chrome/chrome");
    await userEvent.click(screen.getByRole("button", { name: "Save local settings" }));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("update_local_settings", { patch: { browser_path: "/opt/chrome/chrome" } }));
    expect(await screen.findByText("Found: /opt/chrome/chrome")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Reset Browser" }));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("update_local_settings", { patch: { browser_path: "" } }));
  });

  it("resetting one local field keeps other unsaved edits", async () => {
    let current = local({ node_name: "studio", file_keys: ["node_name"] });
    const invoke = vi.fn(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "get_local_settings") return current;
      if (cmd === "update_local_settings") {
        const patch = args?.patch as LocalSettingsPatch;
        if (patch.node_name === "") current = local({ node_name: "laptop", file_keys: [] });
        return current;
      }
      throw new Error(`unexpected ${cmd}`);
    });
    (window as Win).__TAURI_INTERNALS__ = { invoke };
    render(<SettingsView tab="local" />);
    const hubUrl = (await screen.findByLabelText("Hub URL")) as HTMLInputElement;
    await userEvent.clear(hubUrl);
    await userEvent.type(hubUrl, "http://hub.internal:7878");
    await userEvent.click(screen.getByRole("button", { name: "Reset Node name" }));
    await waitFor(() => expect((screen.getByLabelText("Node name") as HTMLInputElement).value).toBe("laptop"));
    expect((screen.getByLabelText("Hub URL") as HTMLInputElement).value).toBe("http://hub.internal:7878");
    expect(screen.getByRole("button", { name: "Save local settings" })).toBeTruthy();
  });

  it("says plainly when no browser is found", async () => {
    (window as Win).__TAURI_INTERNALS__ = { invoke: vi.fn(async () => local({ browser: null })) };
    render(<SettingsView tab="local" />);
    expect(await screen.findByText(/None found on this computer, so agents have no browser tools here/)).toBeTruthy();
  });

  it("switches the two roles separately; both may be off", async () => {
    const invoke = vi.fn(async (_cmd: string, args?: Record<string, unknown>) =>
      args ? applyLocalPatch(args.patch as LocalSettingsPatch, { restart_required: true }) : local(),
    );
    (window as Win).__TAURI_INTERNALS__ = { invoke };
    render(<SettingsView tab="local" />);
    const chats = (await screen.findByRole("switch", { name: "Run chats" })) as HTMLButtonElement;
    const sandboxes = screen.getByRole("switch", { name: "Run sandboxes" }) as HTMLButtonElement;
    await userEvent.click(chats);
    expect(chats.getAttribute("aria-checked")).toBe("false");
    expect(sandboxes.disabled).toBe(false);
    await userEvent.click(screen.getByRole("button", { name: "Save local settings" }));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("update_local_settings", { patch: { run_chats: false } }));
    expect(await screen.findByText(/take effect after restarting the daemon/)).toBeTruthy();
  });

  it("edits raw node.toml, locks env-overridden fields, and honors allow_ui_config_edit = false", async () => {
    let current = local({
      toml: 'oci_cpus = 2\n',
      file_keys: ["oci_cpus"],
      env_overrides: ["node_name"],
    });
    const invoke = vi.fn(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "get_local_settings") return current;
      if (cmd === "update_local_settings") {
        const patch = args?.patch as LocalSettingsPatch;
        current = local({ ...current, toml: patch.toml ?? current.toml });
        return current;
      }
      throw new Error(`unexpected ${cmd}`);
    });
    (window as Win).__TAURI_INTERNALS__ = { invoke };
    const { unmount } = render(<SettingsView tab="local" />);
    const name = (await screen.findByLabelText("Node name")) as HTMLInputElement;
    expect(name.disabled).toBe(true);
    expect(screen.getByText(/Pinned by TURNOUT_NODE_NAME/)).toBeTruthy();

    const editor = screen.getByLabelText("node.toml") as HTMLTextAreaElement;
    await userEvent.clear(editor);
    await userEvent.type(editor, "oci_cpus = 4");
    await userEvent.click(screen.getByRole("button", { name: "Save node.toml" }));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("update_local_settings", { patch: { toml: "oci_cpus = 4" } }));
    unmount();

    // When allow_ui_config_edit is false, fields and raw editor are disabled.
    (window as Win).__TAURI_INTERNALS__ = {
      invoke: vi.fn(async () =>
        local({ allow_ui_config_edit: false, ui_edit_disabled_reason: "Disabled by TURNOUT_ALLOW_UI_CONFIG_EDIT=off" }),
      ),
    };
    render(<SettingsView tab="local" />);
    expect(await screen.findByText("Disabled by TURNOUT_ALLOW_UI_CONFIG_EDIT=off")).toBeTruthy();
    expect((screen.getByLabelText("node.toml") as HTMLTextAreaElement).disabled).toBe(true);
  });
});

describe("SettingsView — the node and the app", () => {
  const status = (o: Partial<DaemonStatus> = {}): DaemonStatus => ({
    mode: "external",
    node_mode: "auto",
    pid: 4242,
    socket: "/run/user/1000/turnout/daemon.sock",
    state_dir: "/home/me/.local/state/turnout",
    build: "0.1.0+abc",
    app_build: "0.1.0+abc",
    problem: null,
    warnings: [],
    hub_online: true,
    node_id: "n1",
    ...o,
  });
  const appSettings = (o: Partial<AppSettings> = {}): AppSettings => ({
    node: "auto",
    close_to_tray: true,
    start_hidden: false,
    autostart: false,
    autostart_note: null,
    settings_path: "/home/me/.config/turnout/desktop.json",
    restart_required: false,
    ...o,
  });

  it("says which node it uses, with its process, folder and build", async () => {
    let app = appSettings();
    const invoke = vi.fn(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "daemon_status") return status({ build: "0.1.0+old", warnings: ["turnoutd was built from other sources"] });
      if (cmd === "get_app_settings") return app;
      if (cmd === "update_app_settings") {
        const patch = args?.patch as Partial<AppSettings>;
        app = appSettings({ ...app, ...patch, restart_required: patch.node !== undefined && patch.node !== "auto" });
        return app;
      }
      return local();
    });
    (window as Win).__TAURI_INTERNALS__ = { invoke };
    render(<SettingsView tab="local" />);

    expect(await screen.findByText("turnoutd, running in the background")).toBeTruthy();
    expect(screen.getByText("pid 4242")).toBeTruthy();
    expect(screen.getByText("0.1.0+old (this app: 0.1.0+abc)")).toBeTruthy();
    expect(screen.getByText("turnoutd was built from other sources")).toBeTruthy();
    expect(screen.getByText("Connected")).toBeTruthy();

    await userEvent.click(await screen.findByRole("switch", { name: /Start at login/ }));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("update_app_settings", { patch: { autostart: true } }));
    await userEvent.click(screen.getByRole("switch", { name: /Keep running in the tray/ }));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("update_app_settings", { patch: { close_to_tray: false } }));
    await pick("Run the node", "Only use the background service (set up with turnoutd join)");
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("update_app_settings", { patch: { node: "external" } }));
    expect(await screen.findByText(/The node setting applies after you quit Turnout/)).toBeTruthy();
  });

  it("says plainly why there is no node, and that a login item set up elsewhere isn't the app's to change", async () => {
    const problem = "No turnoutd is running for /s. Set it up with `turnoutd join <hub-url>` (it then runs in the background), or start it with `turnoutd run`, or let the app run the node.";
    (window as Win).__TAURI_INTERNALS__ = {
      invoke: vi.fn(async (cmd: string) =>
        cmd === "daemon_status"
          ? status({ mode: "absent", pid: null, socket: null, state_dir: null, build: null, hub_online: null, problem })
          : cmd === "get_app_settings"
            ? appSettings({ node: "external", autostart: true, autostart_note: "Set up outside the app (/x); change it there." })
            : local(),
      ),
    };
    render(<SettingsView tab="local" />);
    expect(await screen.findByText("No turnoutd is running")).toBeTruthy();
    expect(screen.getByText(problem)).toBeTruthy();
    const login = (await screen.findByRole("switch", { name: /Start at login/ })) as HTMLInputElement;
    expect(login.disabled).toBe(true);
    expect(screen.getByText("Set up outside the app (/x); change it there.")).toBeTruthy();
  });
});

describe("SettingsView — a network of its own for each chat", () => {
  it("turns it on for chats that start after the change", async () => {
    const invoke = vi.fn(async (_cmd: string, args?: Record<string, unknown>) =>
      args ? applyLocalPatch(args.patch as LocalSettingsPatch) : local(),
    );
    (window as Win).__TAURI_INTERNALS__ = { invoke };
    render(<SettingsView tab="local" />);
    const net = (await screen.findByRole("switch", { name: "A network of its own for each chat" })) as HTMLButtonElement;
    expect(screen.getByText(/servers on hard-coded ports \(3000, 5173\) don't collide/)).toBeTruthy();
    expect(net.getAttribute("aria-checked")).toBe("false");
    await userEvent.click(net);
    await userEvent.click(screen.getByRole("button", { name: "Save local settings" }));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("update_local_settings", { patch: { isolate_network: true } }));
    expect(screen.queryByText(/take effect after restarting the daemon/)).toBeNull();
  });

  it("says why it can't be turned on here", async () => {
    const why = "Needs pasta (passt) on the PATH of Turnout's node.";
    (window as Win).__TAURI_INTERNALS__ = { invoke: vi.fn(async () => local({ isolate_network_unavailable: why })) };
    render(<SettingsView tab="local" />);
    const net = (await screen.findByRole("switch", { name: "A network of its own for each chat" })) as HTMLButtonElement;
    expect(net.disabled).toBe(true);
    expect(screen.getByText(/Not available here: Needs pasta \(passt\) on the PATH/)).toBeTruthy();
  });
});

describe("SettingsView — Hub", () => {
  const hub: HubSettings = {
    hub_data_dir: "/var/lib/turnout",
    config_path: "/etc/turnout/hub.toml",
    allow_ui_config_edit: true,
    env_overrides: [],
    preview_domain: "preview.localhost",
    origin_poll_secs: 60,
    default_branch: "main",
    endpoint_id: "hubep123",
    sync_mode: "automatic",
    agent_limits: { max_depth: 3, max_running_per_chat: 10, max_per_family: 40, max_agent_turns: 200 },
    helper_agent: { harness: null, model: null, effort: null },
  };

  it("updates global Hub settings with only the changed fields", async () => {
    const fetch = mockFetch({
      "GET /settings": () => hub,
      "GET /git-hosts": () => [],
      "GET /git-ssh-key": () => null,
      "PATCH /settings": (b) => ({ ...hub, origin_poll_secs: (b as { origin_poll_secs: number }).origin_poll_secs }),
    });
    render(<SettingsView tab="hub" />);
    const poll = (await screen.findByLabelText("Origin poll interval")) as HTMLInputElement;
    expect(screen.queryByRole("button", { name: "Save Hub settings" })).toBeNull();

    await userEvent.clear(poll);
    await userEvent.type(poll, "5");
    const save = screen.getByRole("button", { name: "Save Hub settings" }) as HTMLButtonElement;
    expect(save.disabled).toBe(true); // below the 10s minimum
    await userEvent.type(poll, "0");
    await userEvent.click(save);
    await waitFor(() => expect(appStore.get().notices.at(-1)?.message).toBe("Hub settings saved"));
    expect(callBody(fetch, "PATCH /settings")).toEqual({ preview_domain: null, default_branch: null, origin_poll_secs: 50, sync_mode: null, agent_limits: null, helper_agent: null });
    expect(screen.queryByRole("button", { name: "Save Hub settings" })).toBeNull();
  });

  it("sets the limits of chats that agents start, all four together, and refuses nonsense", async () => {
    const fetch = mockFetch({
      "GET /settings": () => hub,
      "GET /git-hosts": () => [],
      "GET /git-ssh-key": () => null,
      "PATCH /settings": (b) => ({ ...hub, agent_limits: (b as { agent_limits: HubSettings["agent_limits"] }).agent_limits }),
    });
    render(<SettingsView tab="hub" />);
    const depth = (await screen.findByLabelText("Depth")) as HTMLInputElement;
    expect(depth.value).toBe("3");
    expect((screen.getByLabelText("Turns before it asks you") as HTMLInputElement).value).toBe("200");
    expect(screen.queryByRole("button", { name: "Save Hub settings" })).toBeNull();

    await userEvent.clear(depth);
    const save = screen.getByRole("button", { name: "Save Hub settings" }) as HTMLButtonElement;
    expect(save.disabled).toBe(true);
    expect(screen.getAllByText("A whole number from 1 to 10000").length).toBeGreaterThan(0);
    await userEvent.type(depth, "5");
    await userEvent.click(save);
    await waitFor(() => expect(appStore.get().notices.at(-1)?.message).toBe("Hub settings saved"));
    expect(callBody(fetch, "PATCH /settings")).toEqual({
      preview_domain: null,
      default_branch: null,
      origin_poll_secs: null,
      sync_mode: null,
      agent_limits: { max_depth: 5, max_running_per_chat: 10, max_per_family: 40, max_agent_turns: 200 },
      helper_agent: null,
    });
  });

  it("saves sandbox Hub URL, Git author, and idle auto-stop settings", async () => {
    let now: HubSettings = {
      ...hub,
      hub_guest_url: null,
      sandbox_git_name: null,
      sandbox_git_email: null,
      sandbox_idle_stop_mins: 0,
    };
    const fetch = mockFetch({
      "GET /settings": () => now,
      "GET /git-hosts": () => [],
      "GET /git-ssh-key": () => null,
      "PATCH /settings": (b) => {
        const p = b as Partial<HubSettings>;
        now = {
          ...now,
          hub_guest_url: p.hub_guest_url !== undefined ? p.hub_guest_url : now.hub_guest_url,
          sandbox_git_name: p.sandbox_git_name !== undefined ? p.sandbox_git_name : now.sandbox_git_name,
          sandbox_git_email: p.sandbox_git_email !== undefined ? p.sandbox_git_email : now.sandbox_git_email,
          sandbox_idle_stop_mins: p.sandbox_idle_stop_mins ?? now.sandbox_idle_stop_mins,
        };
        return now;
      },
    });
    render(<SettingsView tab="hub" />);
    const url = await screen.findByLabelText("Hub URL for sandboxes");
    await userEvent.type(url, "https://turnout.example.com");
    await userEvent.type(screen.getByLabelText("Sandbox Git name"), "Ada");
    await userEvent.type(screen.getByLabelText("Sandbox Git email"), "ada@example.com");
    const idle = screen.getByLabelText("Stop idle sandboxes");
    await userEvent.clear(idle);
    await userEvent.type(idle, "45");
    await userEvent.click(screen.getByRole("button", { name: "Save Hub settings" }));
    await waitFor(() => expect(appStore.get().notices.at(-1)?.message).toBe("Hub settings saved"));
    expect(callBody(fetch, "PATCH /settings")).toMatchObject({
      hub_guest_url: "https://turnout.example.com",
      sandbox_git_name: "Ada",
      sandbox_git_email: "ada@example.com",
      sandbox_idle_stop_mins: 45,
    });
  });

  it("displays and saves Hub sandbox default images and Incus cloud-init", async () => {
    let now: HubSettings = {
      ...hub,
      sandbox_default_oci_image: null,
      sandbox_default_incus_vm_image: "images:debian/13/cloud",
      sandbox_default_incus_container_image: null,
      sandbox_default_incus_cloud_init: null,
      sandbox_default_tart_image: null,
      env_overrides: ["sandbox_default_tart_image"],
    };
    const fetch = mockFetch({
      "GET /settings": () => now,
      "GET /git-hosts": () => [],
      "GET /git-ssh-key": () => null,
      "PATCH /settings": (b) => {
        const p = b as Partial<HubSettings>;
        now = {
          ...now,
          ...(p.sandbox_default_oci_image !== undefined ? { sandbox_default_oci_image: p.sandbox_default_oci_image } : {}),
          ...(p.sandbox_default_incus_vm_image !== undefined ? { sandbox_default_incus_vm_image: p.sandbox_default_incus_vm_image } : {}),
          ...(p.sandbox_default_incus_container_image !== undefined ? { sandbox_default_incus_container_image: p.sandbox_default_incus_container_image } : {}),
          ...(p.sandbox_default_incus_cloud_init !== undefined ? { sandbox_default_incus_cloud_init: p.sandbox_default_incus_cloud_init } : {}),
          ...(p.sandbox_default_tart_image !== undefined ? { sandbox_default_tart_image: p.sandbox_default_tart_image } : {}),
        };
        return now;
      },
    });
    render(<SettingsView tab="hub" />);
    const oci = (await screen.findByLabelText("Default OCI image")) as HTMLInputElement;
    const incusVm = screen.getByLabelText("Default Incus VM image") as HTMLInputElement;
    const incusCt = screen.getByLabelText("Default Incus container image") as HTMLInputElement;
    const cloudInit = screen.getByLabelText("Default Incus cloud-init") as HTMLTextAreaElement;
    const tart = screen.getByLabelText("Default Tart image") as HTMLInputElement;

    expect(incusVm.value).toBe("images:debian/13/cloud");
    expect(tart.disabled).toBe(true);
    expect(screen.getByText(/Pinned by TURNOUT_SANDBOX_DEFAULT_TART_IMAGE/)).toBeTruthy();

    await userEvent.type(oci, "ghcr.io/acme/dev:latest");
    await userEvent.clear(incusVm);
    await userEvent.type(incusCt, "oci:registry.fedoraproject.org/fedora:45");
    await userEvent.type(cloudInit, "#cloud-config\npackages:\n  - ripgrep");
    await userEvent.click(screen.getByRole("button", { name: "Save Hub settings" }));

    await waitFor(() => expect(appStore.get().notices.at(-1)?.message).toBe("Hub settings saved"));
    expect(callBody(fetch, "PATCH /settings")).toMatchObject({
      sandbox_default_oci_image: "ghcr.io/acme/dev:latest",
      sandbox_default_incus_vm_image: null,
      sandbox_default_incus_container_image: "oci:registry.fedoraproject.org/fedora:45",
      sandbox_default_incus_cloud_init: "#cloud-config\npackages:\n  - ripgrep",
    });
  });

  it("chooses the agent and model for small jobs; a model needs an agent and is suggested from what the agent offered", async () => {
    let now = hub;
    const fetch = mockFetch({
      "GET /settings": () => now,
      "GET /git-hosts": () => [],
      "GET /git-ssh-key": () => null,
      "GET /agent-models": (_b, url) => ({
        harness: url.searchParams.get("harness"),
        node_id: "n1",
        models: [
          { id: "gpt-5", name: "GPT-5", description: null },
          { id: "gpt-5-mini", name: "GPT-5 mini", description: null },
        ],
        updated_at: 1,
      }),
      "PATCH /settings": (b) => (now = { ...now, helper_agent: (b as { helper_agent: HubSettings["helper_agent"] }).helper_agent }),
    });
    render(<SettingsView tab="hub" />);
    const model = (await screen.findByLabelText("Model for small jobs")) as HTMLInputElement;
    expect(model.disabled).toBe(true);
    expect(screen.getByText("Automatic: the agent of the branch's latest chat, else the first one the computer has.")).toBeTruthy();

    await pick("Agent for small jobs", "Codex");
    await waitFor(() => expect(model.disabled).toBe(false));
    expect(await screen.findByText(/Pick from what it offered/)).toBeTruthy();
    expect(Array.from(document.querySelectorAll("datalist option")).map((o) => o.getAttribute("value"))).toEqual(["gpt-5", "gpt-5-mini"]);
    await userEvent.type(model, " gpt-5-mini ");
    await pick("Effort for small jobs", "Medium");
    await userEvent.click(screen.getByRole("button", { name: "Save Hub settings" }));
    await waitFor(() => expect(appStore.get().notices.at(-1)?.message).toBe("Hub settings saved"));
    expect(callBody(fetch, "PATCH /settings")).toMatchObject({ helper_agent: { harness: "codex", model: "gpt-5-mini", effort: "medium" } });

    // Back to automatic: the model goes with the agent, the effort stays.
    await pick("Agent for small jobs", "Automatic");
    expect(model.disabled).toBe(true);
    expect(model.value).toBe("");
    await userEvent.click(screen.getByRole("button", { name: "Save Hub settings" }));
    await waitFor(() => expect(now.helper_agent).toEqual({ harness: null, model: null, effort: "medium" }));

    // An agent without effort steps: the picker says so.
    await pick("Agent for small jobs", "Qwen Code");
    expect(screen.getByText("Qwen Code has no effort setting.")).toBeTruthy();
  });

  it("adds, checks and removes Git hosts; tokens are never shown", async () => {
    let hosts: GitHost[] = [
      { id: "env:github.com", kind: "github", base_url: "https://github.com", host: "github.com", token_set: true, from_env: true },
    ];
    const fetch = mockFetch({
      "GET /settings": () => hub,
      "GET /git-hosts": () => hosts,
      "GET /git-ssh-key": () => null,
      "POST /git-hosts": (b) => {
        const req = b as { kind: GitHost["kind"]; base_url: string };
        const h = { id: "h1", kind: req.kind, base_url: req.base_url, host: "git.example.com", token_set: true, from_env: false };
        hosts = [...hosts, h];
        return h;
      },
      "POST /git-hosts/h1/check": () => ({ ok: false, login: null, error: "GitLab API 401 Unauthorized" }),
      "POST /git-hosts/env%3Agithub.com/check": () => ({ ok: true, login: "octo", error: null }),
      "DELETE /git-hosts/h1": () => {
        const h = hosts[1];
        hosts = hosts.slice(0, 1);
        return h;
      },
    });
    render(<SettingsView tab="hub" />);
    const list = await screen.findByRole("region", { name: "Git hosts" });
    expect(await within(list).findByText("From TURNOUT_GITHUB_TOKEN")).toBeTruthy();
    expect(within(list).queryByRole("button", { name: "Remove" })).toBeNull();
    await userEvent.click(within(list).getByRole("button", { name: "Check" }));
    expect(await within(list).findByText("Works, signed in as octo.")).toBeTruthy();

    await userEvent.click(within(list).getByRole("button", { name: "Add Git host" }));
    const dialog = within(screen.getByRole("dialog"));
    const add = dialog.getByRole("button", { name: "Add Git host" }) as HTMLButtonElement;
    expect(add.disabled).toBe(true);
    await pick("Kind", "GitLab");
    const address = dialog.getByLabelText("Address") as HTMLInputElement;
    expect(address.value).toBe("https://gitlab.com");
    await userEvent.clear(address);
    await userEvent.type(address, "https://git.example.com:8443/");
    await userEvent.type(dialog.getByLabelText("Token"), "glpat-secret");
    await userEvent.click(add);
    await waitFor(() => expect(callBody(fetch, "POST /git-hosts")).toEqual({ kind: "gitlab", base_url: "https://git.example.com:8443/", token: "glpat-secret" }));
    // Saving checks the new account at once.
    expect(await within(list).findByText("Doesn't work: GitLab API 401 Unauthorized")).toBeTruthy();
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.queryByDisplayValue("glpat-secret")).toBeNull();

    await userEvent.click(within(list).getByRole("button", { name: "Remove" }));
    await userEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Remove" }));
    await waitFor(() => expect(within(list).queryByText("https://git.example.com:8443/")).toBeNull());
  });

  it("makes the Hub's SSH key for Git, takes a pasted one, says why one is refused, and removes it", async () => {
    const made = { public_key: "ssh-ed25519 AAAAmade turnout-hub", fingerprint: "SHA256:made" };
    const pasted = { public_key: "ssh-ed25519 AAAApasted me@laptop", fingerprint: "SHA256:pasted" };
    const fetch = mockFetch({
      "GET /settings": () => hub,
      "GET /git-hosts": () => [],
      "GET /git-ssh-key": () => null,
      "PUT /git-ssh-key": (b) => {
        const key = (b as { private_key: string | null }).private_key;
        if (key === null) return made;
        if (!key.includes("PRIVATE KEY")) return new Response(JSON.stringify({ code: "bad_request", message: "that is not a private key" }), { status: 400 });
        return pasted;
      },
      "DELETE /git-ssh-key": () => new Response(null, { status: 204 }),
    });
    render(<SettingsView tab="hub" />);
    const section = await screen.findByRole("region", { name: "SSH key for Git" });
    await userEvent.click(await within(section).findByRole("button", { name: "Make a key" }));
    expect(await within(section).findByText(made.public_key)).toBeTruthy();
    expect(callBody(fetch, "PUT /git-ssh-key")).toEqual({ private_key: null });

    await userEvent.click(within(section).getByRole("button", { name: "Paste another" }));
    const dialog = screen.getByRole("dialog");
    await userEvent.type(within(dialog).getByLabelText("Private key"), "ssh-ed25519 AAAA");
    await userEvent.click(within(dialog).getByRole("button", { name: "Replace the key" }));
    expect(await within(dialog).findByText("that is not a private key")).toBeTruthy();
    await userEvent.clear(within(dialog).getByLabelText("Private key"));
    await userEvent.type(within(dialog).getByLabelText("Private key"), "-----BEGIN OPENSSH PRIVATE KEY-----");
    await userEvent.click(within(dialog).getByRole("button", { name: "Replace the key" }));
    expect(await within(section).findByText(pasted.public_key)).toBeTruthy();

    await userEvent.click(within(section).getByRole("button", { name: "Remove" }));
    await userEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Remove" }));
    expect(await within(section).findByText("No key yet.")).toBeTruthy();
  });
});

describe("SettingsView — search", () => {
  const hub: HubSettings = {
    hub_data_dir: "/var/lib/turnout",
    config_path: "/etc/turnout/hub.toml",
    allow_ui_config_edit: true,
    env_overrides: [],
    preview_domain: "preview.localhost",
    origin_poll_secs: 60,
    default_branch: "main",
    endpoint_id: "hubep123",
    sync_mode: "automatic",
    agent_limits: { max_depth: 3, max_running_per_chat: 10, max_per_family: 40, max_agent_turns: 200 },
    helper_agent: { harness: null, model: null, effort: null },
  };
  const hubRoutes = () => ({
    "GET /settings": () => hub,
    "GET /git-hosts": () => [],
    "GET /git-ssh-key": () => null,
    "GET /voice": () => ({ provider: null, model: "", language: null, key_set: false, providers: [] }),
    "GET /credentials": () => [],
    "GET /credentials/presets": () => [],
  });

  it("matches every word, label first, across all sections", () => {
    const ids = (q: string) => searchSettings(q).map((e) => e.id);
    expect(ids("commit message")[0]).toBe("hub.helper_agent.harness");
    expect(ids("name chats")).toContain("hub.helper_agent.harness");
    expect(ids("commit model")).toContain("hub.helper_agent.model");
    expect(ids("commit effort")).toContain("hub.helper_agent.effort");
    expect(ids("whisper")).toEqual(expect.arrayContaining(["voice.local", "voice.model"]));
    expect(ids("poll")[0]).toBe("hub.poll");
    // Every word has to be there.
    expect(ids("poll zebra")).toEqual([]);
    expect(ids("   ")).toEqual([]);
    // A label beats a mention.
    expect(ids("sync")[0]).toBe("hub.sync");
    // Common synonyms find their setting; desktop-only entries sort last in a browser.
    expect(ids("logout")).toContain("hub.sign_out");
    expect(ids("runaway")).toContain("hub.limits.max_agent_turns");
    expect(ids("polling")).toContain("hub.poll");
    expect(ids("move folder")).toContain("local.folders");
    expect(ids("startup")).toContain("local.autostart");
    expect(ids("github login")).toContain("hub.git_hosts");
    const webCommit = searchSettings("commit", SETTINGS, { desktop: false }).map((e) => e.id);
    expect(webCommit[0]).toBe("hub.helper_agent.harness");
    expect(webCommit.at(-1)).toBe("local.sync_delay");
  });

  it("every entry is unique and points to a section of its own tab", () => {
    expect(new Set(SETTINGS.map((e) => e.id)).size).toBe(SETTINGS.length);
    for (const e of SETTINGS) expect(TABS).toContain(e.tab);
  });

  it("finds a setting of another section, opens it and marks it", async () => {
    mockFetch(hubRoutes());
    window.location.hash = "#/settings/voice";
    render(<SettingsView tab="voice" />);
    await userEvent.type(screen.getByRole("searchbox", { name: "Search settings" }), "preview domain");
    const results = screen.getByRole("region", { name: "Search results" });
    expect(within(results).getByRole("heading", { name: "Hub" })).toBeTruthy();
    const link = within(results).getByRole("link", { name: /Preview domain/ });
    expect(link.getAttribute("href")).toBe("#/settings/hub");
    // The tabs show no current section while results are up.
    expect(screen.getAllByRole("tab").every((t) => t.getAttribute("aria-selected") === "false")).toBe(true);
    await userEvent.click(link);
    expect((screen.getByRole("searchbox", { name: "Search settings" }) as HTMLInputElement).value).toBe("");
    expect(screen.queryByRole("region", { name: "Search results" })).toBeNull();
  });

  it("jumps to the setting once its section has loaded", async () => {
    mockFetch(hubRoutes());
    const view = render(<SettingsView tab="hub" />);
    await userEvent.type(screen.getByRole("searchbox", { name: "Search settings" }), "poll");
    await userEvent.click(screen.getByRole("link", { name: /Origin poll interval/ }));
    await waitFor(() => expect(document.querySelector('[data-setting="hub.poll"]')?.classList.contains("found")).toBe(true));
    view.unmount();
  });

  it("says when nothing matches, and Escape brings the section back", async () => {
    mockFetch(hubRoutes());
    render(<SettingsView tab="hub" />);
    const box = screen.getByRole("searchbox", { name: "Search settings" });
    await userEvent.type(box, "zzzz");
    expect(screen.getByText("No setting matches “zzzz”")).toBeTruthy();
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByText(/No setting matches/)).toBeNull();
    expect(await screen.findByLabelText("Origin poll interval")).toBeTruthy();
  });

  it("orders search groups by best rank, supports arrows, and jumps via the `at` route parameter", async () => {
    mockFetch(hubRoutes());
    const view = render(<SettingsView tab="hub" />);
    const box = screen.getByRole("searchbox", { name: "Search settings" });
    await userEvent.type(box, "commit");
    const results = screen.getByRole("region", { name: "Search results" });
    const headings = within(results).getAllByRole("heading").map((h) => h.textContent);
    expect(headings[0]).toBe("Hub");
    await userEvent.keyboard("{ArrowDown}{Enter}");
    expect(screen.queryByRole("region", { name: "Search results" })).toBeNull();
    view.unmount();

    const jumped = render(<SettingsView tab="hub" at="hub.sign_out" />);
    await waitFor(() => expect(document.querySelector('[data-setting="hub.sign_out"]')?.classList.contains("found")).toBe(true));
    jumped.unmount();
  });

  it("every anchor of the Hub, Voice and Credentials sections is on the page", async () => {
    mockFetch(hubRoutes());
    for (const tab of ["hub", "voice", "credentials"] as const) {
      const view = render(<SettingsView tab={tab} />);
      await screen.findByRole("tabpanel");
      await waitFor(() => expect(view.container.querySelector("[aria-busy=true]")).toBeNull());
      const missing = SETTINGS.filter((e) => e.tab === tab && !view.container.querySelector(`[data-setting="${e.at ?? e.id}"]`)).map((e) => e.id);
      expect(missing).toEqual([]);
      view.unmount();
    }
  });
});
