// Which grammar a file gets. Grammars are loaded when the first file needs them.
import type { LanguageDescription as Description, LanguageSupport } from "@codemirror/language";
import { LanguageDescription } from "@codemirror/language";
import { languages } from "@codemirror/language-data";
import { baseName } from "../tree";

const ALIAS: [RegExp, string][] = [
  [/^(Cargo|poetry|uv)\.lock$/, "TOML"],
  [/\.(webmanifest|lock|jsonc|json5|map)$/, "JSON"],
  [/^\.env|\.(conf|cfg|service|desktop|editorconfig)$|^\.(gitconfig|npmrc|editorconfig)$/, "Properties files"],
  [/^Dockerfile|^Containerfile/, "Dockerfile"],
  [/^\.?(bashrc|zshrc|profile|envrc)$|^PKGBUILD$/, "Shell"],
  [/\.(mdx|markdown)$/, "Markdown"],
];

export function describeLanguage(path: string): Description | null {
  const name = baseName(path);
  const alias = ALIAS.find(([re]) => re.test(name));
  return (alias && languages.find((l) => l.name === alias[1])) ?? LanguageDescription.matchFilename(languages, name);
}

const NAMES: Record<string, string> = { TSX: "TypeScript JSX", JSX: "JavaScript JSX", "Properties files": "Properties" };
export const languageName = (path: string) => {
  const l = describeLanguage(path);
  return l ? (NAMES[l.name] ?? l.name) : "Plain text";
};

export function loadLanguage(path: string): { now?: LanguageSupport; later?: Promise<LanguageSupport | null> } {
  const l = describeLanguage(path);
  if (!l) return {};
  return l.support ? { now: l.support } : { later: l.load().catch(() => null) };
}
