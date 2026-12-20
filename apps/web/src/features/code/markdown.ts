// The Markdown preview of the Code page: which files get one, where its links lead, and which view a file opens in.
// Pure (storage is passed in), so it is tested without a page.

export type View = "source" | "preview" | "both";

/** `.md`, `.markdown` and `.mdx` (read as plain Markdown, JSX and all). */
export const isMarkdown = (path: string) => /\.(md|markdown|mdx)$/i.test(path);

/** What a file opens in: the last choice, else the preview for what can't be edited and the source for the rest. */
export function defaultView(readOnly: boolean, chosen?: View | null): View {
  return chosen ?? (readOnly ? "preview" : "source");
}

export type Target =
  /** A file of the repo, and the heading in it. */
  | { kind: "file"; path: string; hash: string }
  /** A heading of this file. */
  | { kind: "anchor"; id: string }
  | { kind: "external"; href: string }
  /** Leads nowhere here (other schemes, folders, outside the repo). */
  | { kind: "none" };

const decode = (s: string) => {
  try {
    return decodeURIComponent(s);
  } catch {
    return s;
  }
};

/** `href` as written in the file `from` (a path of the repo): where it points. */
export function resolveLink(href: string | undefined, from: string): Target {
  const h = (href ?? "").trim();
  if (!h) return { kind: "none" };
  if (h.startsWith("#")) return { kind: "anchor", id: decode(h.slice(1)) };
  if (/^(https?:|mailto:)/i.test(h)) return { kind: "external", href: h };
  if (/^([a-z][a-z0-9+.-]*:|\/\/)/i.test(h)) return { kind: "none" };
  const [withoutHash, ...frag] = h.split("#");
  const rel = withoutHash.split("?")[0];
  if (!rel || rel.endsWith("/")) return { kind: "none" };
  const parts = rel.startsWith("/") ? [] : from.split("/").slice(0, -1);
  for (const seg of rel.split("/")) {
    if (seg === "" || seg === ".") continue;
    if (seg === "..") {
      if (!parts.length) return { kind: "none" };
      parts.pop();
    } else parts.push(decode(seg));
  }
  return parts.length ? { kind: "file", path: parts.join("/"), hash: decode(frag.join("#")) } : { kind: "none" };
}

/** Front matter (`---` … `---` on top, as in DESIGN.md) would read as a heading: it is shown as the YAML it is. */
export function showFrontMatter(text: string): string {
  const m = /^---[ \t]*\r?\n([\s\S]*?)\r?\n---[ \t]*(?:\r?\n|$)/.exec(text);
  return m ? `~~~yaml\n${m[1]}\n~~~\n\n${text.slice(m[0].length)}` : text;
}

/** GitHub's id for a heading, which is what `#links` in a README mean. */
export function slug(text: string): string {
  return text
    .trim()
    .toLowerCase()
    .replace(/[^\p{L}\p{N}\p{M}_\- ]/gu, "")
    .replace(/ /g, "-");
}

/** Slugs for headings in order: the second "Usage" is `usage-1`, as on GitHub. */
export function slugs(headings: string[]): string[] {
  const seen = new Map<string, number>();
  return headings.map((h) => {
    const base = slug(h);
    const n = seen.get(base) ?? 0;
    seen.set(base, n + 1);
    return n ? `${base}-${n}` : base;
  });
}

/** An SVG that is text can be shown from the file's own text: as an image it runs no script. */
export const isSvg = (path: string) => /\.svg$/i.test(path);
export const svgUrl = (text: string) => `data:image/svg+xml;charset=utf-8,${encodeURIComponent(text)}`;

// --- the last choice per file -------------------------------------------------------------------------

const key = (project: string) => `turnout.code.view.${project}`;
const MAX_FILES = 200;
const VIEWS: readonly string[] = ["source", "preview", "both"];

type Store = Pick<Storage, "getItem" | "setItem">;

function read(storage: Store, project: string): Record<string, View> {
  try {
    const o = JSON.parse(storage.getItem(key(project)) ?? "{}") as Record<string, unknown>;
    return Object.fromEntries(Object.entries(o).filter(([, v]) => typeof v === "string" && VIEWS.includes(v))) as Record<string, View>;
  } catch {
    return {};
  }
}

export const chosenView = (storage: Store, project: string, path: string): View | null => read(storage, project)[path] ?? null;

export function chooseView(storage: Store, project: string, path: string, view: View) {
  const all = read(storage, project);
  delete all[path];
  const kept = Object.entries({ ...all, [path]: view }).slice(-MAX_FILES);
  try {
    storage.setItem(key(project), JSON.stringify(Object.fromEntries(kept)));
  } catch {
    // Full or refused: the choice lasts until the page is closed.
  }
}
