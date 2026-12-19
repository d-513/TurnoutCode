// Which language server a file is for, and what the server calls its language. Pure. The node has the
// other half: which commands it may start for each kind (`crates/daemon/src/runner/lsp/table.rs`).
import type { LspServer } from "../../../bindings";
import { baseName } from "../tree";

export type LspFile = { server: LspServer; languageId: string };

const f = (server: LspServer, languageId: string): LspFile => ({ server, languageId });

const BY_EXTENSION: Record<string, LspFile> = {
  rs: f("rust", "rust"),
  ts: f("typescript", "typescript"),
  mts: f("typescript", "typescript"),
  cts: f("typescript", "typescript"),
  tsx: f("typescript", "typescriptreact"),
  js: f("typescript", "javascript"),
  mjs: f("typescript", "javascript"),
  cjs: f("typescript", "javascript"),
  jsx: f("typescript", "javascriptreact"),
  go: f("go", "go"),
  py: f("python", "python"),
  pyi: f("python", "python"),
  c: f("clang", "c"),
  h: f("clang", "c"),
  cc: f("clang", "cpp"),
  cpp: f("clang", "cpp"),
  cxx: f("clang", "cpp"),
  hh: f("clang", "cpp"),
  hpp: f("clang", "cpp"),
  hxx: f("clang", "cpp"),
  nix: f("nix", "nix"),
  zig: f("zig", "zig"),
  lua: f("lua", "lua"),
  sh: f("bash", "shellscript"),
  bash: f("bash", "shellscript"),
  json: f("json", "json"),
  jsonc: f("json", "jsonc"),
  css: f("css", "css"),
  scss: f("css", "scss"),
  less: f("css", "less"),
  html: f("html", "html"),
  htm: f("html", "html"),
  yaml: f("yaml", "yaml"),
  yml: f("yaml", "yaml"),
  toml: f("toml", "toml"),
  md: f("markdown", "markdown"),
  markdown: f("markdown", "markdown"),
};

/** JSON that allows comments, by the names tools give such files. */
const JSONC = /^(tsconfig|jsconfig)(\..+)?\.json$|^\.(eslintrc|babelrc|swcrc)(\.json)?$|^(deno|devcontainer|biome|settings|launch|tasks|extensions)\.jsonc?$/;

/** `null`: no language server is known for the file. */
export function lspFile(path: string): LspFile | null {
  const name = baseName(path);
  if (JSONC.test(name)) return f("json", "jsonc");
  const dot = name.lastIndexOf(".");
  return (dot > 0 ? BY_EXTENSION[name.slice(dot + 1).toLowerCase()] : undefined) ?? null;
}

/** What the status bar calls what serves a language. */
export const LABEL: Record<LspServer, string> = {
  rust: "Rust",
  typescript: "TypeScript",
  go: "Go",
  python: "Python",
  clang: "C and C++",
  nix: "Nix",
  zig: "Zig",
  lua: "Lua",
  bash: "Shell",
  json: "JSON",
  css: "CSS",
  html: "HTML",
  yaml: "YAML",
  toml: "TOML",
  markdown: "Markdown",
};
