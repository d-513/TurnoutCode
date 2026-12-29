// Extensible per-chat & per-project agent capability definitions (headless browser + mutually
// exclusive desktop CUA: off | isolated | host).
// Pure + tested: used by Capabilities UI, ChatComposer, Composer, and Project Settings.
import type { DesktopMode, Node, Project, SandboxBackend } from "../bindings";

export type CapabilityKey = "browser" | "desktop";

export type CapabilityValues = {
  browser: boolean;
  desktop: DesktopMode;
};

export type CapabilityContext = {
  /** Selected or active node, if known. */
  node?: Node | null;
  /** Selected sandbox provider for a new chat (sandboxes include browser + isolated Linux screen). */
  sandboxBackend?: SandboxBackend | null;
  /** All known nodes (used when no specific node is chosen yet). */
  nodes?: Node[];
};

export type CapabilityAvailability = {
  available: boolean;
  /** Quiet explanatory line shown when unavailable or noteworthy on the current target. */
  note?: string;
};

export type DesktopModeOption = {
  value: DesktopMode;
  label: string;
  shortLabel: string;
  description: string;
};

export const DESKTOP_MODE_OPTIONS: DesktopModeOption[] = [
  {
    value: "off",
    label: "Off",
    shortLabel: "Off",
    description: "No desktop tools. Host display variables stay stripped from chat processes.",
  },
  {
    value: "isolated",
    label: "Isolated",
    shortLabel: "Screen",
    description: "Private headless Sway desktop per chat with live view and take-over. Never touches your desktop.",
  },
  {
    value: "host",
    label: "Host session",
    shortLabel: "Host desktop",
    description: "Controls your real desktop session (mouse, keyboard, windows, clipboard) on Linux or macOS.",
  },
];

export function hostBackendLabel(backend?: string | null): string {
  switch (backend) {
    case "macos":
      return "macOS Aqua";
    case "linux_wayland":
      return "Linux Wayland";
    case "linux_x11":
      return "Linux X11";
    default:
      return "Host session";
  }
}

export function desktopModeAvailability(mode: DesktopMode, ctx?: CapabilityContext): CapabilityAvailability {
  if (mode === "off") return { available: true };
  if (!ctx) return { available: true };

  if (mode === "isolated") {
    if (ctx.sandboxBackend) {
      return {
        available: true,
        note: `${ctx.sandboxBackend.name} sandboxes include an isolated Linux screen.`,
      };
    }
    if (ctx.node) {
      const r = ctx.node.capabilities.runner;
      if (!r) return { available: false, note: `${ctx.node.name} does not run chats.` };
      if (r.gui) {
        return {
          available: true,
          note: r.os === "macos" ? `Isolated macOS VM on ${ctx.node.name}.` : `Isolated Sway screen on ${ctx.node.name}.`,
        };
      }
      if (r.os === "macos") {
        return {
          available: false,
          note: `Unavailable directly on ${ctx.node.name} (macOS). Use Host session for your Mac's desktop, or a Podman/Docker sandbox or Tart VM for isolation.`,
        };
      }
      return {
        available: false,
        note: `Unavailable on ${ctx.node.name} (Sway screen tools not installed or disabled).`,
      };
    }
    const runners = (ctx.nodes ?? []).filter((n) => n.status === "online" && n.capabilities.runner);
    if (!runners.length) return { available: true };
    if (runners.some((n) => n.capabilities.runner?.gui)) return { available: true };
    return {
      available: false,
      note: "No online computer currently advertises an isolated virtual screen (use a sandbox or install Sway tools).",
    };
  }

  // mode === "host"
  if (ctx.sandboxBackend) {
    return {
      available: false,
      note: `${ctx.sandboxBackend.name} sandboxes have no host user session; choose Isolated instead.`,
    };
  }
  if (ctx.node) {
    const r = ctx.node.capabilities.runner;
    if (!r) return { available: false, note: `${ctx.node.name} does not run chats.` };
    if (r.host_gui) {
      return {
        available: true,
        note: `Ready on ${ctx.node.name} (${hostBackendLabel(r.host_gui_backend)}). Only one chat can control it at a time.`,
      };
    }
    if (r.os === "macos") {
      return {
        available: false,
        note: `Grant Accessibility and Screen Recording permissions on ${ctx.node.name} (Settings → This computer) to enable Host session.`,
      };
    }
    return {
      available: false,
      note: `Unavailable on ${ctx.node.name} (requires an active graphical session with screen capture and input tools).`,
    };
  }
  const runners = (ctx.nodes ?? []).filter((n) => n.status === "online" && n.capabilities.runner);
  if (!runners.length) return { available: true };
  if (runners.some((n) => n.capabilities.runner?.host_gui)) return { available: true };
  return {
    available: false,
    note: "No online computer currently has Host session control ready (check permissions/tools in Settings → This computer).",
  };
}

export const DEFAULT_PROJECT_CAPABILITIES: CapabilityValues = {
  browser: true,
  desktop: "off",
};

/** Effective defaults for new chats in `project`. */
export function projectCapabilityDefaults(
  project?: Pick<Project, "default_use_browser" | "default_desktop_mode"> | null,
): CapabilityValues {
  return {
    browser: project?.default_use_browser ?? DEFAULT_PROJECT_CAPABILITIES.browser,
    desktop: project?.default_desktop_mode ?? DEFAULT_PROJECT_CAPABILITIES.desktop,
  };
}

/** True when `a` and `b` differ on any capability. */
export function capabilitiesDiffer(a: CapabilityValues, b: CapabilityValues): boolean {
  return a.browser !== b.browser || a.desktop !== b.desktop;
}

/** Compact label for the composer trigger button (e.g. "Browser", "Browser, Screen", "Browser, Host desktop", "No tools"). */
export function capabilitiesButtonLabel(values: CapabilityValues): string {
  const active: string[] = [];
  if (values.browser) active.push("Browser");
  if (values.desktop === "isolated") active.push("Screen");
  else if (values.desktop === "host") active.push("Host desktop");
  if (!active.length) return "No tools";
  return active.join(", ");
}

/** Count of enabled capabilities. */
export function enabledCapabilityCount(values: CapabilityValues): number {
  return (values.browser ? 1 : 0) + (values.desktop !== "off" ? 1 : 0);
}
