import { describe, expect, it } from "vitest";
import {
  CAPABILITIES,
  capabilitiesButtonLabel,
  capabilitiesDiffer,
  enabledCapabilityCount,
  projectCapabilityDefaults,
} from "./capabilities";
import { node, project } from "../test/fixtures";

describe("capabilities model", () => {
  it("defaults virtual screen to opt-in (off) and browser to on", () => {
    expect(projectCapabilityDefaults(null)).toEqual({ browser: true, desktop: false });
    expect(projectCapabilityDefaults(project())).toEqual({ browser: true, desktop: false });
    expect(projectCapabilityDefaults(project({ default_use_browser: false, default_use_desktop: true }))).toEqual({
      browser: false,
      desktop: true,
    });
  });

  it("summarizes enabled capabilities and detects overrides cleanly", () => {
    expect(capabilitiesButtonLabel({ browser: true, desktop: false })).toBe("Browser");
    expect(capabilitiesButtonLabel({ browser: true, desktop: true })).toBe("Browser, Screen");
    expect(capabilitiesButtonLabel({ browser: false, desktop: false })).toBe("No tools");
    expect(enabledCapabilityCount({ browser: true, desktop: true })).toBe(2);
    expect(capabilitiesDiffer({ browser: true, desktop: false }, { browser: true, desktop: true })).toBe(true);
    expect(capabilitiesDiffer({ browser: true, desktop: false }, { browser: true, desktop: false })).toBe(false);
  });

  it("reports honest virtual screen availability per node OS and sandbox provider", () => {
    const desktop = CAPABILITIES.find((c) => c.key === "desktop")!;
    const macHost = node({
      name: "macbook",
      capabilities: { runner: { os: "macos", arch: "aarch64", harnesses: ["claude_code"], git_version: "2.47", gui: false }, built_in: [], build: null },
    });
    const macAvail = desktop.availability({ node: macHost });
    expect(macAvail.available).toBe(false);
    expect(macAvail.note).toContain("Podman/Docker sandbox");
    expect(macAvail.note).toContain("Tart");

    const macTart = node({
      name: "macbook",
      capabilities: { runner: { os: "macos", arch: "aarch64", harnesses: ["claude_code"], git_version: "2.47", gui: true }, built_in: [], build: null },
    });
    expect(desktop.availability({ node: macTart })).toEqual({
      available: true,
      note: "Isolated macOS VM on macbook.",
    });

    const linuxGui = node({
      name: "desk",
      capabilities: { runner: { os: "linux", arch: "x86_64", harnesses: ["claude_code"], git_version: "2.47", gui: true }, built_in: [], build: null },
    });
    expect(desktop.availability({ node: linuxGui })).toEqual({
      available: true,
      note: "Isolated Sway screen on desk.",
    });

    const linuxNoGui = node({ name: "server" });
    expect(desktop.availability({ node: linuxNoGui }).available).toBe(false);

    expect(
      desktop.availability({
        sandboxBackend: {
          id: "sb1",
          name: "Local Podman",
          kind: "oci",
          family: "built_in",
          description: "Podman containers",
          status: "ok",
          capabilities: { containers: true, vms: false },
          settings: {},
          secrets_set: [],
          sandbox_count: 0,
          created_at: 0,
        },
      }),
    ).toEqual({
      available: true,
      note: "Local Podman sandboxes include an isolated Linux screen.",
    });
  });
});
