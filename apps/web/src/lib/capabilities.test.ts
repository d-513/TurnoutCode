import { describe, expect, it } from "vitest";
import {
  capabilitiesButtonLabel,
  capabilitiesDiffer,
  desktopModeAvailability,
  enabledCapabilityCount,
  projectCapabilityDefaults,
} from "./capabilities";
import { node, project } from "../test/fixtures";

describe("capabilities model", () => {
  it("defaults desktop mode to opt-in (off) and browser to on", () => {
    expect(projectCapabilityDefaults(null)).toEqual({ browser: true, desktop: "off" });
    expect(projectCapabilityDefaults(project())).toEqual({ browser: true, desktop: "off" });
    expect(projectCapabilityDefaults(project({ default_use_browser: false, default_desktop_mode: "host" }))).toEqual({
      browser: false,
      desktop: "host",
    });
  });

  it("summarizes enabled capabilities and detects mutually exclusive overrides cleanly", () => {
    expect(capabilitiesButtonLabel({ browser: true, desktop: "off" })).toBe("Browser");
    expect(capabilitiesButtonLabel({ browser: true, desktop: "isolated" })).toBe("Browser, Screen");
    expect(capabilitiesButtonLabel({ browser: true, desktop: "host" })).toBe("Browser, Host desktop");
    expect(capabilitiesButtonLabel({ browser: false, desktop: "off" })).toBe("No tools");
    expect(enabledCapabilityCount({ browser: true, desktop: "host" })).toBe(2);
    expect(capabilitiesDiffer({ browser: true, desktop: "off" }, { browser: true, desktop: "isolated" })).toBe(true);
    expect(capabilitiesDiffer({ browser: true, desktop: "isolated" }, { browser: true, desktop: "host" })).toBe(true);
    expect(capabilitiesDiffer({ browser: true, desktop: "off" }, { browser: true, desktop: "off" })).toBe(false);
  });

  it("reports honest isolated and host session availability per node OS and sandbox provider", () => {
    const macHost = node({
      name: "macbook",
      capabilities: {
        runner: {
          os: "macos",
          arch: "aarch64",
          harnesses: ["claude_code"],
          git_version: "2.47",
          gui: false,
          host_gui: true,
          host_gui_backend: "macos",
        },
        built_in: [],
        build: null,
      },
    });
    const macIso = desktopModeAvailability("isolated", { node: macHost });
    expect(macIso.available).toBe(false);
    expect(macIso.note).toContain("Host session");
    expect(macIso.note).toContain("Tart");

    const macDirect = desktopModeAvailability("host", { node: macHost });
    expect(macDirect.available).toBe(true);
    expect(macDirect.note).toContain("macOS Aqua");

    const macNoPerm = node({
      name: "macbook-locked",
      capabilities: {
        runner: {
          os: "macos",
          arch: "aarch64",
          harnesses: ["claude_code"],
          git_version: "2.47",
          gui: false,
          host_gui: false,
          host_gui_backend: "macos",
        },
        built_in: [],
        build: null,
      },
    });
    const macPermNote = desktopModeAvailability("host", { node: macNoPerm });
    expect(macPermNote.available).toBe(false);
    expect(macPermNote.note).toContain("Accessibility and Screen Recording");

    const linuxGui = node({
      name: "desk",
      capabilities: {
        runner: {
          os: "linux",
          arch: "x86_64",
          harnesses: ["claude_code"],
          git_version: "2.47",
          gui: true,
          host_gui: true,
          host_gui_backend: "linux_wayland",
        },
        built_in: [],
        build: null,
      },
    });
    expect(desktopModeAvailability("isolated", { node: linuxGui })).toEqual({
      available: true,
      note: "Isolated Sway screen on desk.",
    });
    expect(desktopModeAvailability("host", { node: linuxGui }).available).toBe(true);
    expect(desktopModeAvailability("host", { node: linuxGui }).note).toContain("Linux Wayland");

    const sandbox = {
      id: "sb1",
      name: "Local Podman",
      kind: "oci" as const,
      family: "built_in" as const,
      description: "Podman containers",
      status: "ok" as const,
      capabilities: { containers: true, vms: false },
      settings: {},
      secrets_set: [],
      sandbox_count: 0,
      created_at: 0,
    };
    expect(desktopModeAvailability("isolated", { sandboxBackend: sandbox })).toEqual({
      available: true,
      note: "Local Podman sandboxes include an isolated Linux screen.",
    });
    expect(desktopModeAvailability("host", { sandboxBackend: sandbox }).available).toBe(false);
  });
});
