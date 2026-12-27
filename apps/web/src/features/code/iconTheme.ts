// Which Catppuccin file icon a path gets, matched the way VS Code does it: the whole name
// (with parent folder when named), then the extensions from the longest (`d.ts` before `ts`),
// then the default. Light mode loads Latte SVGs (`light/`), dark mode loads Mocha SVGs (`dark/`).

/** `{ icon: "name|name" }`, as `fileIcons.ts` writes it. */
type ByIcon = Record<string, string>;
export type CompactTheme = {
  file: string;
  fileNames: ByIcon;
  fileExtensions: ByIcon;
};

type Names = Map<string, string>;
export type IconTheme = {
  base: string;
  file: string;
  fileNames: Names;
  fileExtensions: Names;
};

function names(by: ByIcon): Names {
  const out: Names = new Map();
  for (const [icon, list] of Object.entries(by)) for (const name of list.split("|")) out.set(name, icon);
  return out;
}

export function expandTheme(c: CompactTheme, base: string): IconTheme {
  return {
    base,
    file: c.file,
    fileNames: names(c.fileNames),
    fileExtensions: names(c.fileExtensions),
  };
}

export type IconKind = "file" | "folder";

/** The icon's name for a file path. */
export function iconFor(t: IconTheme, path: string): string {
  const parts = path.toLowerCase().split("/");
  const name = parts[parts.length - 1];
  const parent = parts.length > 1 ? `${parts[parts.length - 2]}/${name}` : null;
  const named = (parent && t.fileNames.get(parent)) || t.fileNames.get(name);
  if (named) return named;
  // `a.test.ts`: `test.ts`, then `ts`. A leading dot is no extension boundary of its own (`.env` is `env`).
  const dots = name.split(".");
  for (let i = 1; i < dots.length; i++) {
    const ext = dots.slice(i).join(".");
    const icon = ext && t.fileExtensions.get(ext);
    if (icon) return icon;
  }
  return t.file;
}

export const iconUrl = (t: IconTheme, icon: string, light = false) => `${t.base}${light ? "light" : "dark"}/${icon}.svg`;
