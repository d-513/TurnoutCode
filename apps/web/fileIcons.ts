// File icons from Catppuccin Icons (MIT; https://github.com/catppuccin/vscode-icons).
// `virtual:file-icons` is its file-matching manifest made small: icon → names, the way VS Code
// reads it, plus the extensions of VS Code's built-in languages. One unflavored SVG per file type
// is tinted into Latte (`light/`) and Mocha (`dark/`) on demand in dev and emitted at build time,
// so a page only loads the icons it shows. Folders are rendered inline in monochrome (`FileIcon.tsx`).
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import type { Plugin } from "vite";

const ID = "virtual:file-icons";
const BUNDLE_PATH = fileURLToPath(new URL("./assets/catppuccin-icons.json", import.meta.url));
const LICENSE_PATH = fileURLToPath(new URL("./assets/catppuccin-icons-LICENSE", import.meta.url));

type Names = Record<string, string>;
type Bundle = {
  version: string;
  file: string;
  fileNames: Names;
  fileExtensions: Names;
  languageIds: Names;
  icons: Record<string, string>;
};

const PALETTES: Record<"light" | "dark", Record<string, string>> = {
  // Catppuccin Latte (light)
  light: {
    text: "#4c4f69",
    overlay1: "#8c8fa1",
    rosewater: "#dc8a78",
    flamingo: "#dd7878",
    pink: "#ea76cb",
    mauve: "#8839ef",
    red: "#d20f39",
    maroon: "#e64553",
    peach: "#fe640b",
    yellow: "#df8e1d",
    green: "#40a02b",
    teal: "#179299",
    sky: "#04a5e5",
    sapphire: "#209fb5",
    blue: "#1e66f5",
    lavender: "#7287fd",
  },
  // Catppuccin Mocha (dark)
  dark: {
    text: "#cdd6f4",
    overlay1: "#7f849c",
    rosewater: "#f5e0dc",
    flamingo: "#f2cdcd",
    pink: "#f5c2e7",
    mauve: "#cba6f7",
    red: "#f38ba8",
    maroon: "#eba0ac",
    peach: "#fab387",
    yellow: "#f9e2af",
    green: "#a6e3a1",
    teal: "#94e2d5",
    sky: "#89dceb",
    sapphire: "#74c7ec",
    blue: "#89b4fa",
    lavender: "#b4befe",
  },
};

function tint(svg: string, flavor: "light" | "dark"): string {
  const palette = PALETTES[flavor];
  return svg.replace(/var\(--vscode-ctp-([a-z0-9-]+)\)/g, (m, token: string) => palette[token] ?? m);
}

/** VS Code's built-in languages: extensions, and whole file names after `/`. */
const LANGUAGES: Record<string, string> = {
  javascript: "js es6 mjs cjs pac",
  javascriptreact: "jsx",
  typescript: "ts cts mts",
  typescriptreact: "tsx",
  json: "json webmanifest har jsonld geojson /composer.lock",
  jsonc: "jsonc eslintrc jshintrc swcrc babelrc /tsconfig.json /jsconfig.json /babel.config.json",
  jsonl: "jsonl ndjson",
  markdown: "md mkd mdwn mdown markdown markdn mdtxt mdtext",
  python: "py pyw pyi gyp gypi",
  rust: "rs",
  go: "go",
  shellscript: "sh bash zsh fish ksh csh bashrc zshrc zshenv zprofile profile bash_profile bash_aliases /pkgbuild /apkbuild /.envrc",
  yaml: "yaml yml eyaml cff",
  toml: "toml",
  html: "html htm shtml xhtml ejs",
  css: "css",
  scss: "scss",
  less: "less",
  xml: "xml xsd xsl plist csproj",
  c: "c i",
  cpp: "cpp cc cxx c++ hpp hh hxx h++ ino",
  java: "java",
  csharp: "cs csx",
  php: "php phtml",
  ruby: "rb rake gemspec ru /gemfile /rakefile",
  lua: "lua",
  perl: "pl pm",
  r: "r",
  swift: "swift",
  sql: "sql",
  dockerfile: "dockerfile containerfile /dockerfile /containerfile",
  makefile: "mk mak /makefile /gnumakefile",
  ini: "ini",
  properties: "conf properties cfg gitattributes gitconfig gitmodules editorconfig /gitconfig",
  ignore: "gitignore /.gitignore /.dockerignore /.npmignore",
  diff: "diff patch rej",
  plaintext: "txt",
  log: "log",
  bat: "bat cmd",
  powershell: "ps1 psm1 psd1",
  dart: "dart",
  clojure: "clj cljs cljc edn",
  groovy: "groovy gradle /jenkinsfile",
  julia: "jl",
  "objective-c": "m",
  "objective-cpp": "mm",
  haskell: "hs",
  elixir: "ex exs",
  erlang: "erl hrl",
  nix: "nix",
  svg: "svg",
  csv: "csv",
  tex: "sty cls",
  latex: "tex ltx",
  bibtex: "bib",
};

/** `{ icon: "name|name" }`: a third of the size of `{ name: icon }`. */
function byIcon(names: Names): Record<string, string> {
  const out: Record<string, string[]> = {};
  for (const [name, icon] of Object.entries(names)) (out[icon] ??= []).push(name.toLowerCase());
  return Object.fromEntries(Object.entries(out).map(([icon, n]) => [icon, n.join("|")]));
}

function compact() {
  const b = JSON.parse(readFileSync(BUNDLE_PATH, "utf8")) as Bundle;
  const fileNames: Names = { ...b.fileNames };
  const fileExtensions: Names = { ...b.fileExtensions };
  const add = (into: Names, language: string, key: string) => {
    const icon = b.languageIds[language];
    if (!icon || !(icon in b.icons) || key in into) return;
    into[key] = icon;
  };
  for (const [language, list] of Object.entries(LANGUAGES)) {
    for (const item of list.split(" ")) {
      if (item.startsWith("/")) add(fileNames, language, item.slice(1));
      else add(fileExtensions, language, item);
    }
  }
  const used = new Set([b.file]);
  for (const map of [fileNames, fileExtensions]) {
    for (const icon of Object.values(map)) if (icon in b.icons) used.add(icon);
  }
  const theme = {
    file: b.file,
    fileNames: byIcon(fileNames),
    fileExtensions: byIcon(fileExtensions),
  };
  return { theme, icons: b.icons, used: [...used].sort() };
}

export function fileIcons(): Plugin {
  let base = "/";
  let made: ReturnType<typeof compact> | null = null;
  const get = () => (made ??= compact());
  return {
    name: "file-icons",
    configResolved(c) {
      base = c.base;
    },
    resolveId: (id) => (id === ID ? `\0${ID}` : null),
    load(id) {
      if (id !== `\0${ID}`) return null;
      return `export const base = ${JSON.stringify(`${base}file-icons/`)};\nexport const theme = ${JSON.stringify(get().theme)};\n`;
    },
    configureServer(server) {
      server.middlewares.use(`${base}file-icons/`, (req, res, next) => {
        const clean = decodeURIComponent((req.url ?? "").replace(/^\//, "").replace(/\?.*$/, ""));
        const m = /^(light|dark)\/([\w.+-]+)\.svg$/.exec(clean);
        if (!m) return next();
        const svg = get().icons[m[2]];
        if (!svg) {
          res.statusCode = 404;
          res.end();
          return;
        }
        res.setHeader("Content-Type", "image/svg+xml");
        res.setHeader("Cache-Control", "max-age=86400");
        res.end(tint(svg, m[1] as "light" | "dark"));
      });
    },
    generateBundle() {
      const { icons, used } = get();
      for (const name of used) {
        const svg = icons[name];
        this.emitFile({ type: "asset", fileName: `file-icons/light/${name}.svg`, source: tint(svg, "light") });
        this.emitFile({ type: "asset", fileName: `file-icons/dark/${name}.svg`, source: tint(svg, "dark") });
      }
      this.emitFile({ type: "asset", fileName: "file-icons/LICENSE", source: readFileSync(LICENSE_PATH) });
    },
  };
}
