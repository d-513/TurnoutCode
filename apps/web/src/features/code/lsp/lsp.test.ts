import { describe, expect, it } from "vitest";
import { lspFile } from "./servers";
import { fileUri, relativeTo } from "./uri";
import { sanitizeHTML } from "./sanitize";

describe("which server a file is for", () => {
  it("goes by the extension, and by the names of files that allow comments", () => {
    expect(lspFile("src/main.rs")).toEqual({ server: "rust", languageId: "rust" });
    expect(lspFile("web/App.tsx")).toEqual({ server: "typescript", languageId: "typescriptreact" });
    expect(lspFile("a/b.MJS")).toEqual({ server: "typescript", languageId: "javascript" });
    expect(lspFile("include/x.hpp")).toEqual({ server: "clang", languageId: "cpp" });
    expect(lspFile("package.json")).toEqual({ server: "json", languageId: "json" });
    expect(lspFile("tsconfig.json")).toEqual({ server: "json", languageId: "jsonc" });
    expect(lspFile("tsconfig.app.json")?.languageId).toBe("jsonc");
    expect(lspFile(".vscode/settings.json")?.languageId).toBe("jsonc");
  });

  it("knows nothing of the rest", () => {
    expect(lspFile("Makefile")).toBeNull();
    expect(lspFile("LICENSE")).toBeNull();
    expect(lspFile(".gitignore")).toBeNull();
    expect(lspFile("notes.txt")).toBeNull();
  });
});

describe("URIs of a node's folder", () => {
  const root = "/home/me/code/app-turnout/feat x";
  it("are made and read back, with what needs escaping", () => {
    const uri = fileUri(root, "src/é#1.rs");
    expect(uri).toBe("file:///home/me/code/app-turnout/feat%20x/src/%C3%A9%231.rs");
    expect(relativeTo(root, uri)).toBe("src/é#1.rs");
    expect(fileUri("/r/", "a.rs")).toBe("file:///r/a.rs");
  });

  it("say when a file is not in the branch", () => {
    expect(relativeTo(root, "file:///home/me/.rustup/toolchains/x/lib.rs")).toBeNull();
    expect(relativeTo("/r", "file:///r/../etc/passwd")).toBeNull();
    expect(relativeTo("/r", "file:///rr/a.rs")).toBeNull();
    expect(relativeTo("/r", "https://example.com/r/a.rs")).toBeNull();
    expect(relativeTo("/r", "file:///r/%E0%A4%A")).toBeNull();
    expect(relativeTo("/r", "file:///r/")).toBeNull();
  });
});

describe("what a server writes", () => {
  it("keeps structure and words and drops what runs or loads", () => {
    const html = '<p>Hello <strong>you</strong></p><script>alert(1)</script><img src=x onerror="alert(1)"><a href="javascript:alert(1)" onclick="x()">bad</a><a href="https://example.com/a?b=1">ok</a><style>p{}</style>';
    const out = sanitizeHTML(html);
    expect(out).toContain("<p>Hello <strong>you</strong></p>");
    expect(out).toContain('<a href="https://example.com/a?b=1" target="_blank" rel="noopener noreferrer">ok</a>');
    expect(out).toContain("<a>bad</a>");
    for (const bad of ["script", "alert", "onerror", "onclick", "<img", "javascript:", "style"]) expect(out).not.toContain(bad);
  });

  it("keeps highlighted code and its classes, and text stays text", () => {
    const out = sanitizeHTML('<pre><code><span class="ͼ1 ͼ2">fn</span> x &lt;b&gt;</code></pre><span class="evil&quot; onmouseover=&quot;x">y</span>');
    expect(out).toContain('<span class="ͼ1 ͼ2">fn</span>');
    expect(out).toContain("x &lt;b&gt;");
    expect(out).not.toContain("onmouseover");
  });
});
