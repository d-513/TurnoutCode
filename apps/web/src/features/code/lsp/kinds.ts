// What a completion is, as VS Code shows it: one icon per kind of thing, in the colour of its group
// (functions purple, values blue, types orange, the rest ink). Pure.

/** The icons there are (`codicons.ts`). */
export type SymbolIcon =
  | "method"
  | "field"
  | "variable"
  | "class"
  | "interface"
  | "namespace"
  | "property"
  | "enum"
  | "enum-member"
  | "keyword"
  | "snippet"
  | "color"
  | "file"
  | "folder"
  | "reference"
  | "constant"
  | "struct"
  | "event"
  | "operator"
  | "type-parameter"
  | "unit"
  | "text";

/** LSP's `CompletionItemKind` (1–25) → the icon, as VS Code maps them. */
const BY_KIND: Record<number, SymbolIcon> = {
  1: "text",
  2: "method",
  3: "method", // Function
  4: "method", // Constructor
  5: "field",
  6: "variable",
  7: "class",
  8: "interface",
  9: "namespace", // Module
  10: "property",
  11: "unit",
  12: "enum", // Value
  13: "enum",
  14: "keyword",
  15: "snippet",
  16: "color",
  17: "file",
  18: "reference",
  19: "folder",
  20: "enum-member",
  21: "constant",
  22: "struct",
  23: "event",
  24: "operator",
  25: "type-parameter",
};

/** Completions that come from the grammar or the file's words carry CodeMirror's own types. */
const BY_TYPE: Record<string, SymbolIcon> = {
  function: "method",
  method: "method",
  class: "class",
  interface: "interface",
  variable: "variable",
  constant: "constant",
  type: "type-parameter",
  enum: "enum",
  property: "property",
  keyword: "keyword",
  namespace: "namespace",
  text: "text",
};

export function iconOfKind(kind: number | undefined): SymbolIcon | undefined {
  return kind === undefined ? undefined : BY_KIND[kind];
}

/** The icon for a CodeMirror completion `type` (several may be given, space-separated: the first known wins). */
export function iconOfType(type: string | undefined): SymbolIcon | undefined {
  for (const t of type?.split(/\s+/) ?? []) {
    if (t in BY_TYPE) return BY_TYPE[t];
    if ((ICONS as readonly string[]).includes(t)) return t as SymbolIcon;
  }
  return undefined;
}

export const ICONS: readonly SymbolIcon[] = [
  "method",
  "field",
  "variable",
  "class",
  "interface",
  "namespace",
  "property",
  "enum",
  "enum-member",
  "keyword",
  "snippet",
  "color",
  "file",
  "folder",
  "reference",
  "constant",
  "struct",
  "event",
  "operator",
  "type-parameter",
  "unit",
  "text",
];

/** VS Code's colour groups for symbol icons; everything else is ink. */
export const ICON_GROUP: Partial<Record<SymbolIcon, "function" | "value" | "type">> = {
  method: "function",
  field: "value",
  variable: "value",
  interface: "value",
  "enum-member": "value",
  class: "type",
  enum: "type",
  event: "type",
};

/** What the status bar says about the file's problems. `null`: none. */
export function problemsText(errors: number, warnings: number): string | null {
  if (!errors && !warnings) return null;
  const n = (k: number, w: string) => `${k} ${w}${k === 1 ? "" : "s"}`;
  return [errors && n(errors, "error"), warnings && n(warnings, "warning")].filter(Boolean).join(", ");
}
