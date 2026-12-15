import { describe, expect, it } from "vitest";
import { base, theme } from "virtual:file-icons";
import { expandTheme, iconFor, iconUrl } from "./iconTheme";

const t = expandTheme(theme, base);
const file = (path: string, light = false) => iconFor(t, path, "file", false, light);

describe("file icons", () => {
  it("match like VS Code: whole name, then the longest extension", () => {
    expect(file("crates/hub/src/main.rs")).toBe("rust");
    expect(file("apps/web/package.json")).toBe("nodejs");
    expect(file("tsconfig.json")).toBe("tsconfig");
    expect(file("src/App.tsx")).toBe("react_ts");
    expect(file("src/bindings.d.ts")).toBe("typescript-def");
    expect(file("src/a.test.ts")).toBe("test-ts");
    expect(file("Dockerfile")).toBe("docker");
    expect(file(".env")).toBe("tune");
    expect(file(".env.local")).toBe("tune");
    expect(file("docs/logo.PNG")).toBe("image");
    expect(file("LICENSE")).toBe("license");
    expect(file("no-idea.zzz")).toBe("file");
  });

  it("fill in what the theme only names by language", () => {
    expect(file("x.cjs")).toBe("javascript");
    expect(file("tools/run.bash")).toBe("console");
  });

  it("open folders, light variants and clones", () => {
    expect(iconFor(t, "src", "folder")).toBe("folder-src");
    expect(iconFor(t, "apps/web/src", "folder", true)).toBe("folder-src-open");
    expect(iconFor(t, "whatever", "folder", true)).toBe("folder-open");
    expect(file("templates/a.jinja", true)).toBe("jinja_light");
    expect(file("templates/a.jinja", false)).toBe("jinja");
    expect(iconUrl(t, "rust")).toBe("/file-icons/rust.svg");
    const clone = [...t.clones][0];
    expect(iconUrl(t, clone)).toBe(`/file-icons/${clone}.clone.svg`);
  });
});
