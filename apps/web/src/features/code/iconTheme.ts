// Which icon of the Material Icon Theme a file or folder gets, matched the way VS Code does it: the
// whole name, then the extensions from the longest (`d.ts` before `ts`), then the default. Light
// mode takes the theme's light variants where it has them.

/** `{ icon: "name|name" }`, as `fileIcons.ts` writes it. */
type ByIcon = Record<string, string>;
export type CompactTheme = {
  file: string;
  folder: string;
  fileNames: ByIcon;
  fileExtensions: ByIcon;
  folderNames: ByIcon;
  light: { fileNames: ByIcon; fileExtensions: ByIcon; folderNames: ByIcon; folderNamesExpanded: ByIcon };
  /** Icons whose file is `<name>.clone.svg`. */
  clones: string[];
};

type Names = Map<string, string>;
export type IconTheme = {
  base: string;
  file: string;
  folder: string;
  fileNames: Names;
  fileExtensions: Names;
  folderNames: Names;
  light: { fileNames: Names; fileExtensions: Names; folderNames: Names; folderNamesExpanded: Names };
  clones: ReadonlySet<string>;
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
    folder: c.folder,
    fileNames: names(c.fileNames),
    fileExtensions: names(c.fileExtensions),
    folderNames: names(c.folderNames),
    light: { fileNames: names(c.light.fileNames), fileExtensions: names(c.light.fileExtensions), folderNames: names(c.light.folderNames), folderNamesExpanded: names(c.light.folderNamesExpanded) },
    clones: new Set(c.clones),
  };
}

export type IconKind = "file" | "folder";

/** The icon's name. A folder that holds only one folder is shown as `a/b`; it gets the icon of `b`. */
export function iconFor(t: IconTheme, path: string, kind: IconKind, open = false, light = false): string {
  const parts = path.toLowerCase().split("/");
  const name = parts[parts.length - 1];
  const pick = (main: Names, over: Names, key: string) => (light && over.get(key)) || main.get(key);
  if (kind === "folder") {
    if (open && light) {
      const icon = t.light.folderNamesExpanded.get(name);
      if (icon) return icon;
    }
    const icon = pick(t.folderNames, t.light.folderNames, name) ?? t.folder;
    return open ? `${icon}-open` : icon;
  }
  const parent = parts.length > 1 ? `${parts[parts.length - 2]}/${name}` : null;
  const named = (parent && pick(t.fileNames, t.light.fileNames, parent)) || pick(t.fileNames, t.light.fileNames, name);
  if (named) return named;
  // `a.test.ts`: `test.ts`, then `ts`. A leading dot is no extension boundary of its own (`.env` is `env`).
  const dots = name.split(".");
  for (let i = 1; i < dots.length; i++) {
    const ext = dots.slice(i).join(".");
    const icon = ext && pick(t.fileExtensions, t.light.fileExtensions, ext);
    if (icon) return icon;
  }
  return t.file;
}

export const iconUrl = (t: IconTheme, icon: string) => `${t.base}${icon}${t.clones.has(icon) ? ".clone" : ""}.svg`;
