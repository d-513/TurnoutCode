import { describe, expect, it } from "vitest";
import { base, theme } from "virtual:file-icons";
import { expandTheme, iconFor, iconUrl } from "./iconTheme";

const t = expandTheme(theme, base);
const file = (path: string) => iconFor(t, path);

describe("file icons", () => {
  it("match like VS Code: whole name, then the longest extension", () => {
    expect(file("crates/hub/src/main.rs")).toBe("rust");
    expect(file("apps/web/package.json")).toBe("package-json");
    expect(file("tsconfig.json")).toBe("typescript-config");
    expect(file("src/App.tsx")).toBe("typescript-react");
    expect(file("src/bindings.d.ts")).toBe("typescript-def");
    expect(file("src/a.test.ts")).toBe("typescript-test");
    expect(file("Dockerfile")).toBe("docker");
    expect(file(".env")).toBe("env");
    expect(file(".env.local")).toBe("env");
    expect(file("docs/logo.PNG")).toBe("image");
    expect(file("LICENSE")).toBe("license");
    expect(file("no-idea.zzz")).toBe("_file");
  });

  it("fill in what the theme only names by language", () => {
    expect(file("x.cjs")).toBe("javascript");
    expect(file("tools/run.bash")).toBe("bash");
  });

  it("serve Latte in light mode and Mocha in dark mode", () => {
    expect(iconUrl(t, "rust", true)).toBe("/file-icons/light/rust.svg");
    expect(iconUrl(t, "rust", false)).toBe("/file-icons/dark/rust.svg");
  });
});
