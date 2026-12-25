// Extensible per-chat & per-project agent capability definitions (browser, virtual screen, and future CUA).
// Pure + tested: used by Capabilities UI, ChatComposer, Composer, and Project Settings.
import type { Node, Project, SandboxBackend } from "../bindings";

export type CapabilityKey = "browser" | "desktop";

export type CapabilityValues = Record<CapabilityKey, boolean>;

export type CapabilityContext = {
  /** Selected or active node, if known. */
  node?: Node | null;
  /** Selected sandbox provider for a new chat (sandboxes include both browser and Sway screen). */
  sandboxBackend?: SandboxBackend | null;
  /** All known nodes (used when no specific node is chosen yet). */
  nodes?: Node[];
};

export type CapabilityAvailability = {
  available: boolean;
  /** Quiet explanatory line shown when unavailable or noteworthy on the current target. */
  note?: string;
};

export type CapabilityDef = {
  key: CapabilityKey;
  label: string;
  shortLabel: string;
  /** Accessibility name for its switch control. */
  switchLabel: string;
  description: string;
  /** Default when creating a brand-new project. */
  projectDefault: boolean;
  availability: (ctx: CapabilityContext) => CapabilityAvailability;
};

function desktopAvailability(ctx: CapabilityContext): CapabilityAvailability {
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
        note: `Unavailable directly on ${ctx.node.name} (macOS). Run in a Podman/Docker sandbox or configure a Tart VM.`,
      };
    }
    return {
      available: false,
      note: `Unavailable on ${ctx.node.name} (screen tools not installed or disabled).`,
    };
  }
  const runners = (ctx.nodes ?? []).filter((n) => n.status === "online" && n.capabilities.runner);
  if (!runners.length) return { available: true };
  if (runners.some((n) => n.capabilities.runner?.gui)) return { available: true };
  return {
    available: false,
    note: "No online computer currently advertises a virtual screen (use a sandbox node or install screen tools).",
  };
}

/**
 * Ordered registry of agent capabilities. Add future CUA permissions (clipboard, host apps,
 * recording, etc.) here so every composer and project-settings surface picks them up automatically.
 */
export const CAPABILITIES: CapabilityDef[] = [
  {
    key: "browser",
    label: "Headless browser",
    shortLabel: "Browser",
    switchLabel: "Headless browser",
    description: "Open pages, inspect accessibility trees, and test local dev servers in an isolated browser.",
    projectDefault: true,
    availability: () => ({ available: true }),
  },
  {
    key: "desktop",
    label: "Virtual screen",
    shortLabel: "Screen",
    switchLabel: "Virtual screen",
    description: "Opt-in isolated desktop for GUI apps with live view and take-over. Off by default.",
    projectDefault: false,
    availability: desktopAvailability,
  },
];

export const DEFAULT_PROJECT_CAPABILITIES: CapabilityValues = {
  browser: true,
  desktop: false,
};

/** Effective defaults for new chats in `project`. */
export function projectCapabilityDefaults(project?: Pick<Project, "default_use_browser" | "default_use_desktop"> | null): CapabilityValues {
  return {
    browser: project?.default_use_browser ?? DEFAULT_PROJECT_CAPABILITIES.browser,
    desktop: project?.default_use_desktop ?? DEFAULT_PROJECT_CAPABILITIES.desktop,
  };
}

/** True when `a` and `b` differ on any capability. */
export function capabilitiesDiffer(a: CapabilityValues, b: CapabilityValues): boolean {
  return CAPABILITIES.some((c) => a[c.key] !== b[c.key]);
}

/** Compact label for the composer trigger button (e.g. "Browser", "Browser, Screen", "No tools"). */
export function capabilitiesButtonLabel(values: CapabilityValues): string {
  const active = CAPABILITIES.filter((c) => values[c.key]).map((c) => c.shortLabel);
  if (!active.length) return "No tools";
  return active.join(", ");
}

/** Count of enabled capabilities. */
export function enabledCapabilityCount(values: CapabilityValues): number {
  return CAPABILITIES.reduce((n, c) => n + (values[c.key] ? 1 : 0), 0);
}
