import { describe, expect, it } from "vitest";
import { chooseView, showFrontMatter, chosenView, defaultView, isMarkdown, resolveLink, slug, slugs, svgUrl } from "./markdown";

const mem = () => {
  const m = new Map<string, string>();
  return {
    getItem: (k: string) => m.get(k) ?? null,
    setItem: (k: string, v: string) => void m.set(k, v),
  };
};

describe("isMarkdown", () => {
  it("knows the extensions, in any case", () => {
    for (const p of ["a.md", "docs/B.MD", "x.markdown", "page.mdx"]) expect(isMarkdown(p)).toBe(true);
    for (const p of ["a.mdc", "md", "notes.txt", "a.md.bak"]) expect(isMarkdown(p)).toBe(false);
  });
});

describe("defaultView", () => {
  it("reads what can't be edited and edits the rest, unless chosen", () => {
    expect(defaultView(true)).toBe("preview");
    expect(defaultView(false)).toBe("source");
    expect(defaultView(true, "source")).toBe("source");
    expect(defaultView(false, "both")).toBe("both");
  });
});

describe("resolveLink", () => {
  it("resolves against the file's folder", () => {
    expect(resolveLink("img/a.png", "docs/Guide.md")).toEqual({
      kind: "file",
      path: "docs/img/a.png",
      hash: "",
    });
    expect(resolveLink("./b.md#top", "docs/Guide.md")).toEqual({
      kind: "file",
      path: "docs/b.md",
      hash: "top",
    });
    expect(resolveLink("../README.md", "docs/Guide.md")).toEqual({
      kind: "file",
      path: "README.md",
      hash: "",
    });
    expect(resolveLink("x.md", "README.md")).toEqual({
      kind: "file",
      path: "x.md",
      hash: "",
    });
  });
  it("takes a leading slash from the repo's root", () => {
    expect(resolveLink("/docs/a.md", "deep/er/b.md")).toEqual({
      kind: "file",
      path: "docs/a.md",
      hash: "",
    });
  });
  it("decodes names and drops queries", () => {
    expect(resolveLink("my%20file.md?plain=1", "a.md")).toEqual({
      kind: "file",
      path: "my file.md",
      hash: "",
    });
  });
  it("refuses to leave the repo, and folders", () => {
    expect(resolveLink("../x.md", "a.md")).toEqual({ kind: "none" });
    expect(resolveLink("/../x.md", "a.md")).toEqual({ kind: "none" });
    expect(resolveLink("docs/", "a.md")).toEqual({ kind: "none" });
    expect(resolveLink("", "a.md")).toEqual({ kind: "none" });
    expect(resolveLink(undefined, "a.md")).toEqual({ kind: "none" });
  });
  it("tells anchors, external links and other schemes apart", () => {
    expect(resolveLink("#Getting%20started", "a.md")).toEqual({
      kind: "anchor",
      id: "Getting started",
    });
    expect(resolveLink("https://example.com/x", "a.md")).toEqual({
      kind: "external",
      href: "https://example.com/x",
    });
    expect(resolveLink("mailto:a@b.c", "a.md")).toEqual({
      kind: "external",
      href: "mailto:a@b.c",
    });
    expect(resolveLink("javascript:alert(1)", "a.md")).toEqual({
      kind: "none",
    });
    expect(resolveLink("//cdn.example.com/a.png", "a.md")).toEqual({
      kind: "none",
    });
  });
});

describe("slugs", () => {
  it("makes GitHub's ids", () => {
    expect(slug("Getting Started!")).toBe("getting-started");
    expect(slug("What's `new`?")).toBe("whats-new");
    expect(slug("Über uns")).toBe("über-uns");
  });
  it("numbers repeats", () => {
    expect(slugs(["Usage", "Notes", "Usage", "Usage"])).toEqual(["usage", "notes", "usage-1", "usage-2"]);
  });
});

describe("svgUrl", () => {
  it("is an image URL that holds the text", () => {
    expect(decodeURIComponent(svgUrl("<svg/>").split(",")[1])).toBe("<svg/>");
  });
});

describe("the last choice", () => {
  it("is kept per project and file", () => {
    const s = mem();
    expect(chosenView(s, "p", "a.md")).toBeNull();
    chooseView(s, "p", "a.md", "both");
    chooseView(s, "p", "b.md", "source");
    expect(chosenView(s, "p", "a.md")).toBe("both");
    expect(chosenView(s, "p", "b.md")).toBe("source");
    expect(chosenView(s, "q", "a.md")).toBeNull();
  });
  it("forgets the oldest past a limit and ignores junk", () => {
    const s = mem();
    for (let i = 0; i < 230; i++) chooseView(s, "p", `f${i}.md`, "preview");
    expect(chosenView(s, "p", "f0.md")).toBeNull();
    expect(chosenView(s, "p", "f229.md")).toBe("preview");
    s.setItem("turnout.code.view.z", '{"a.md":"nope","b.md":"both"}');
    expect(chosenView(s, "z", "a.md")).toBeNull();
    expect(chosenView(s, "z", "b.md")).toBe("both");
    s.setItem("turnout.code.view.y", "{broken");
    expect(chosenView(s, "y", "a.md")).toBeNull();
  });
});

describe("showFrontMatter", () => {
  it("fences the front matter, and only on top", () => {
    expect(showFrontMatter("---\nname: x\n---\n# Hi\n")).toBe("~~~yaml\nname: x\n~~~\n\n# Hi\n");
    expect(showFrontMatter("# Hi\n\n---\nnot: front\n---\n")).toBe("# Hi\n\n---\nnot: front\n---\n");
    expect(showFrontMatter("---\nno end\n")).toBe("---\nno end\n");
  });
});
