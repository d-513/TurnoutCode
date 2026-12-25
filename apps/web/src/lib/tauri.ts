// Desktop (Tauri v2) IPC bridge. Shared contract with UI Team 2 — the command names and types
// mirror the Rust structs/commands in `crates/desktop`. Zero npm deps: we call Tauri's injected
// `window.__TAURI_INTERNALS__.invoke` directly. In a plain browser `isTauri()` is false and the
// calls reject with a clear error.

/** Fields explicitly saved in `settings.json` in the config folder (absent = default / env). */
export type LocalSettingsSaved = Partial<{
  node_name: string;
  code_root: string;
  worktree_root: string;
  hub_url: string;
  cas_debounce_ms: number;
  browser_path: string;
  run_chats: boolean;
  host_sandboxes: boolean;
  isolate_network: boolean;
}>;

/** Isolated virtual screen availability on this computer (`crates/daemon/src/runner/desktop/`). */
export type DesktopStatusInfo = {
  available: boolean;
  backend: "sway" | "tart_vm" | "none" | string;
  summary: string;
  detail: string;
};

/** Effective local node (daemon) settings plus where they are stored. */
export type LocalSettings = {
  node_name: string;
  code_root: string;
  /** `null` = default: sibling `<code_root>/<repo>-turnout/` per repository. */
  worktree_root: string | null;
  /** Human-readable preview of where a branch worktree lands, e.g. `<code_root>/<repo>-turnout/<branch>`. */
  worktree_pattern: string;
  hub_url: string | null;
  cas_debounce_ms: number;
  /** The browser set for agents' `browser_*` tools; `null` = look on PATH. */
  browser_path: string | null;
  /** The browser agents get, as found now; `null` = none (no browser tools on this computer). */
  browser: string | null;
  /** Virtual screen backend availability on this computer (Linux Sway, macOS Tart VM, or why unavailable). */
  desktop?: DesktopStatusInfo;
  /** Roles of this computer. Both may be off: it is then only a route the Hub reaches Incus or Docker/Podman through. */
  run_chats: boolean;
  host_sandboxes: boolean;
  /** Linux: chats that start from now on get a network of their own (own loopback, ports forwarded). */
  isolate_network: boolean;
  /** Why that can't be turned on here (not Linux, bwrap / pasta / nsenter missing); `null` = it can. */
  isolate_network_unavailable: string | null;
  /** Node identity, local database, blobs. */
  state_dir: string;
  settings_path: string;
  saved: LocalSettingsSaved;
  /** True when saved values differ from what the running daemon was started with. */
  restart_required: boolean;
};

/**
 * Patch for `update_local_settings`. Omitted fields are unchanged; an empty string (or `0` for
 * `cas_debounce_ms`) clears the override back to env / default. Paths accept `~` and must be absolute.
 */
export type LocalSettingsPatch = LocalSettingsSaved;

export type LocalDirInfo = {
  path: string;
  exists: boolean;
  is_dir: boolean;
  is_git_repo: boolean;
  is_repo_root: boolean;
  repo_root: string | null;
  name: string;
  current_branch: string | null;
  default_branch: string | null;
  origin_url: string | null;
};

type TauriInternals = { invoke: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T> };

function internals(): TauriInternals | undefined {
  if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) return undefined;
  return (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__;
}

/** True when running inside the Turnout desktop app (Tauri webview). */
export function isTauri(): boolean {
  return typeof internals()?.invoke === "function";
}

function invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  const t = internals();
  if (!t || typeof t.invoke !== "function") {
    return Promise.reject(new Error(`"${cmd}" is only available in the Turnout desktop app`));
  }
  // Tauri rejects with a plain string on command errors — normalise to Error.
  return t.invoke<T>(cmd, args).catch((e: unknown) => {
    throw e instanceof Error ? e : new Error(typeof e === "string" ? e : JSON.stringify(e));
  });
}

export function getLocalSettings(): Promise<LocalSettings> {
  return invoke<LocalSettings>("get_local_settings");
}

export function updateLocalSettings(patch: LocalSettingsPatch): Promise<LocalSettings> {
  return invoke<LocalSettings>("update_local_settings", { patch });
}

export function inspectLocalDir(path: string): Promise<LocalDirInfo> {
  return invoke<LocalDirInfo>("inspect_local_dir", { path });
}

/** Remembered main folder on this computer per project (`{ [projectId]: path }`). */
export function getProjectFolders(): Promise<Record<string, string>> {
  return invoke<Record<string, string>>("get_project_folders");
}

/** Remember a project's main folder on this computer (`null` or `""` resets to the default projects folder). */
export function setProjectFolder(
  projectId: string,
  path: string | null,
  seedHub = false,
): Promise<string | null> {
  return invoke<string | null>("set_project_folder", { projectId, path, seedHub });
}

/** Which node the desktop app uses (`crates/desktop/src/daemon.rs::DaemonStatusView`). */
export type DaemonStatus = {
  /** `in_app`: the node runs inside the app; `external`: a separate turnoutd; `waiting`: one is starting;
   *  `stuck`: one holds the data folder but doesn't answer; `absent`: none runs and the app may not start one;
   *  `off`: viewer only; `failed`: the node in the app stopped; `starting`, `stopped`. */
  mode: "starting" | "in_app" | "external" | "waiting" | "stuck" | "absent" | "off" | "failed" | "stopped";
  /** The app setting this run started with. */
  node_mode: NodeMode;
  pid: number | null;
  socket: string | null;
  state_dir: string | null;
  /** What the node was built from, and this app. */
  build: string | null;
  app_build: string;
  /** Why there is no working node. */
  problem: string | null;
  /** A node is used, but something about it is off. */
  warnings: string[];
  hub_online: boolean | null;
  /** Unset until it has joined the Hub. */
  node_id: string | null;
};

/** The local node; `node_id` is unset until it has joined the Hub. */
export function getDaemonStatus(): Promise<Partial<DaemonStatus>> {
  return invoke("daemon_status");
}

/** What the app does about the node: use turnoutd else run it in the app, only use turnoutd, or none. */
export type NodeMode = "auto" | "external" | "off";

/** The desktop app's own settings (`crates/desktop/src/prefs.rs`, `desktop.json`). */
export type AppSettings = {
  /** Applies the next time the app starts (`restart_required`). */
  node: NodeMode;
  /** Live. Off: closing the window quits the app. */
  close_to_tray: boolean;
  /** Started at login, stay in the tray. */
  start_hidden: boolean;
  /** Live: the login item exists. */
  autostart: boolean;
  /** Why `autostart` can't be changed here. */
  autostart_note: string | null;
  settings_path: string;
  restart_required: boolean;
};

export type AppSettingsPatch = Partial<Pick<AppSettings, "node" | "close_to_tray" | "start_hidden" | "autostart">>;

export function getAppSettings(): Promise<AppSettings> {
  return invoke<AppSettings>("get_app_settings");
}

export function updateAppSettings(patch: AppSettingsPatch): Promise<AppSettings> {
  return invoke<AppSettings>("update_app_settings", { patch });
}

/** The Hub this computer is set up for, e.g. `http://127.0.0.1:7878` (`crates/desktop/src/connect.rs`). */
export function hubAddress(): Promise<string> {
  return invoke<string>("hub_address");
}

/** What this computer has on disk and in the daemon's cache (`crates/daemon/src/local_view.rs`). */
export type LocalQuery =
  | { what: "overview" }
  | { what: "events"; block_id: string }
  | { what: "tree" | "diff"; project_id: string; branch: string; commit?: string | null }
  | { what: "file"; project_id: string; branch: string; path: string; commit?: string | null }
  | { what: "commits"; project_id: string; branches: string[]; limit?: number | null }
  | { what: "artifacts"; project_id: string }
  | { what: "artifact_file"; project_id: string; path: string };

export function localView<T>(query: LocalQuery): Promise<T> {
  return invoke<T>("local_view", { query });
}

/**
 * Where a dashboard's page is shown from the files on this computer (`crates/desktop/src/dashboards.rs`): the app's own
 * address scheme, a frame address that works without the Hub. `null` outside the app; rejects (in words) when this
 * computer has no artifacts of the project.
 */
export function dashboardFrameUrl(projectId: string, name: string): Promise<string | null> {
  if (!isTauri()) return Promise.resolve(null);
  return invoke<string>("dashboard_frame_url", { projectId, name });
}

/** Native folder picker; resolves `null` when cancelled. */
export function pickFolder(title?: string): Promise<string | null> {
  return invoke<string | null>("pick_folder", { title: title ?? null });
}

// --- window chrome ------------------------------------------------------------------------
// The window has no native title bar (Linux, Windows) or a transparent one with the traffic
// lights floating over the sidebar (macOS); the app draws its own.

export const isMac = () => typeof navigator !== "undefined" && /Mac OS X|Macintosh/.test(navigator.userAgent);

const win = (cmd: string) => void invoke(`plugin:window|${cmd}`, { label: "main" }).catch(() => {});

export const isMaximized = () => invoke<boolean>("plugin:window|is_maximized", { label: "main" });

/** A window button as the user's desktop theme draws it: PNG data URIs of `width` × `height` at the window's scale. */
export type ButtonLook = { normal: string; hover: string; pressed: string; unfocused: string };
export type WindowButton = {
  action: "close" | "minimize" | "maximize";
  width: number;
  height: number;
  /** `null`: the theme draws nothing, use our own glyph. */
  look: ButtonLook | null;
  restore: ButtonLook | null;
};
export type WindowButtons = { left: WindowButton[]; right: WindowButton[] };

/** Linux: the desktop's window buttons for the scale the window has now, in its order and on its side (`crates/desktop/src/titlebar.rs`). */
export const getWindowButtons = () => invoke<WindowButtons>("window_buttons");

export const windowControls = {
  minimize: () => win("minimize"),
  toggleMaximize: () => win("toggle_maximize"),
  /** Hides to the tray; agents keep running. */
  close: () => win("close"),
  startDragging: () => win("start_dragging"),
};

/** What the window shows before the page has painted: the page colour (`--color-bg`). */
export const setPageBackdrop = () => {
  const page = window.matchMedia("(prefers-color-scheme: dark)").matches ? "#121513" : "#fafbfa";
  if (isTauri()) void invoke("plugin:webview|set_webview_background_color", { label: "main", value: page }).catch(() => {});
};
