// File icons of the Material Icon Theme (PKief, MIT; https://github.com/material-extensions/vscode-material-icon-theme).
// `virtual:file-icons` is its manifest made small: icon → names, the way VS Code reads it, plus the
// file names and extensions of VS Code's own languages that the theme names by language only. The
// SVGs are served one by one from `file-icons/`, so a page only loads the icons it shows.
import { createReadStream, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import type { Plugin } from "vite";

const ID = "virtual:file-icons";
const DIR = fileURLToPath(new URL("./node_modules/material-icon-theme/", import.meta.url));

type Names = Record<string, string>;
type Manifest = {
  file: string;
  folder: string;
  folderExpanded: string;
  iconDefinitions: Record<string, { iconPath: string }>;
  fileNames: Names;
  fileExtensions: Names;
  folderNames: Names;
  folderNamesExpanded: Names;
  languageIds: Names;
  light: { fileNames?: Names; fileExtensions?: Names; folderNames?: Names; folderNamesExpanded?: Names; languageIds?: Names };
};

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
  const m = JSON.parse(readFileSync(`${DIR}dist/material-icons.json`, "utf8")) as Manifest;
  const named = (icon: string) => !!m.iconDefinitions[icon];
  // What a language stands for, where the theme has no entry of its own.
  const fileNames: Names = { ...m.fileNames };
  const fileExtensions: Names = { ...m.fileExtensions };
  const lightNames: Names = { ...m.light.fileNames };
  const lightExtensions: Names = { ...m.light.fileExtensions };
  const add = (into: Names, light: Names, language: string, key: string) => {
    const icon = m.languageIds[language];
    if (!icon || key in into) return;
    into[key] = icon;
    const lightIcon = m.light.languageIds?.[language];
    if (lightIcon) light[key] = lightIcon;
  };
  for (const [language, list] of Object.entries(LANGUAGES)) {
    for (const item of list.split(" ")) {
      if (item.startsWith("/")) add(fileNames, lightNames, language, item.slice(1));
      else add(fileExtensions, lightExtensions, language, item);
    }
  }
  // An open folder is its icon with `-open`: checked, so that a new version of the theme can't break it quietly.
  for (const [name, icon] of Object.entries(m.folderNamesExpanded)) {
    if (icon !== `${m.folderNames[name]}-open`) throw new Error(`file icons: open "${name}" is ${icon}, not ${m.folderNames[name]}-open`);
  }
  const files = new Set([m.file, m.folder, m.folderExpanded]);
  for (const names of [fileNames, fileExtensions, m.folderNames, m.folderNamesExpanded, lightNames, lightExtensions, m.light.folderNames ?? {}, m.light.folderNamesExpanded ?? {}]) {
    for (const icon of Object.values(names)) if (named(icon)) files.add(icon);
  }
  const clones = [...files].filter((icon) => m.iconDefinitions[icon].iconPath.endsWith(".clone.svg"));
  const theme = {
    file: m.file,
    folder: m.folder,
    fileNames: byIcon(fileNames),
    fileExtensions: byIcon(fileExtensions),
    folderNames: byIcon(m.folderNames),
    light: {
      fileNames: byIcon(lightNames),
      fileExtensions: byIcon(lightExtensions),
      folderNames: byIcon(m.light.folderNames ?? {}),
      folderNamesExpanded: byIcon(m.light.folderNamesExpanded ?? {}),
    },
    clones,
  };
  return { theme, files: [...files].map((icon) => m.iconDefinitions[icon].iconPath.replace(/^.*\//, "")) };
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
        const file = decodeURIComponent((req.url ?? "").replace(/^\//, "").replace(/\?.*$/, ""));
        if (!/^[\w.+-]+\.svg$/.test(file)) return next();
        res.setHeader("Content-Type", "image/svg+xml");
        res.setHeader("Cache-Control", "max-age=86400");
        createReadStream(`${DIR}icons/${file}`)
          .on("error", () => ((res.statusCode = 404), res.end()))
          .pipe(res);
      });
    },
    generateBundle() {
      for (const file of get().files) this.emitFile({ type: "asset", fileName: `file-icons/${file}`, source: readFileSync(`${DIR}icons/${file}`) });
      this.emitFile({ type: "asset", fileName: "file-icons/LICENSE", source: readFileSync(`${DIR}LICENSE`) });
    },
  };
}
