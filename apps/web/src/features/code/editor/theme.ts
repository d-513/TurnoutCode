// Look of every CodeMirror on the Code page: Turnout's tokens, so light and dark follow by themselves.
import { HighlightStyle, syntaxHighlighting } from "@codemirror/language";
import { EditorView } from "@codemirror/view";
import { tags as t } from "@lezer/highlight";
import { CODICONS } from "../lsp/codicons";
import { ICON_GROUP, ICONS, type SymbolIcon } from "../lsp/kinds";

const ink = (pct: number) => `color-mix(in oklab, var(--color-fg) ${pct}%, transparent)`;
const tint = (name: string, pct: number) => `color-mix(in oklab, var(--color-${name}) ${pct}%, transparent)`;

// VS Code's roles (Dark Modern / Light Modern): declarations and control flow apart, names of
// variables, functions and types each in their own colour, operators and punctuation in plain text.
const syntax = HighlightStyle.define([
  { tag: [t.comment, t.lineComment, t.blockComment, t.docComment], color: "var(--syntax-comment)" },
  { tag: [t.keyword, t.definitionKeyword, t.modifier, t.operatorKeyword, t.self, t.bool, t.null, t.atom], color: "var(--syntax-keyword)" },
  { tag: [t.controlKeyword, t.moduleKeyword], color: "var(--syntax-control)" },
  { tag: [t.string, t.special(t.string), t.docString, t.character, t.attributeValue, t.monospace], color: "var(--syntax-string)" },
  { tag: [t.regexp], color: "var(--syntax-regexp)" },
  { tag: [t.escape, t.special(t.brace)], color: "var(--syntax-escape)" },
  { tag: [t.number, t.integer, t.float, t.unit, t.color], color: "var(--syntax-number)" },
  { tag: [t.typeName, t.className, t.namespace, t.definition(t.typeName), t.definition(t.className), t.standard(t.typeName)], color: "var(--syntax-type)" },
  { tag: [t.function(t.variableName), t.function(t.propertyName), t.function(t.definition(t.variableName)), t.macroName], color: "var(--syntax-function)" },
  { tag: [t.variableName, t.definition(t.variableName), t.propertyName, t.definition(t.propertyName), t.special(t.propertyName), t.special(t.variableName), t.labelName], color: "var(--syntax-variable)" },
  { tag: [t.constant(t.variableName), t.standard(t.variableName), t.constant(t.propertyName)], color: "var(--syntax-constant)" },
  { tag: [t.tagName, t.standard(t.tagName)], color: "var(--syntax-tag)" },
  { tag: [t.attributeName], color: "var(--syntax-attribute)" },
  { tag: [t.operator, t.punctuation, t.bracket, t.separator, t.angleBracket, t.derefOperator, t.meta, t.documentMeta, t.processingInstruction], color: "var(--color-fg)" },
  { tag: t.heading, fontWeight: "700", color: "var(--syntax-tag)" },
  { tag: t.strong, fontWeight: "700" },
  { tag: t.emphasis, fontStyle: "italic" },
  { tag: t.strikethrough, textDecoration: "line-through" },
  { tag: [t.link, t.url], color: "var(--syntax-constant)" },
  { tag: t.quote, color: "var(--syntax-comment)" },
  { tag: t.contentSeparator, color: "var(--syntax-keyword)" },
  { tag: t.invalid, color: "var(--color-err)" },
]);

/** A codicon as a mask, so it takes the colour of the text. */
function icon(name: SymbolIcon): string {
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="black">${CODICONS[name]}</svg>`;
  return `url("data:image/svg+xml,${encodeURIComponent(svg)}")`;
}

const GROUP_COLOR = { function: "var(--symbol-function)", value: "var(--symbol-value)", type: "var(--symbol-type)" };
/** CodeMirror's own types that have another name here. */
const ALIASES: Record<string, SymbolIcon> = { function: "method", type: "type-parameter" };

function completionIcons() {
  const rules: Record<string, Record<string, string>> = {};
  const add = (cls: string, name: SymbolIcon) => {
    rules[`.cm-completionIcon-${cls}::after`] = { maskImage: icon(name) };
    const group = ICON_GROUP[name];
    if (group) rules[`.cm-completionIcon-${cls}`] = { color: GROUP_COLOR[group] };
  };
  for (const name of ICONS) add(name, name);
  for (const [cls, name] of Object.entries(ALIASES)) add(cls, name);
  return rules;
}

const theme = EditorView.theme({
  "&": { height: "100%", color: "var(--color-fg)", backgroundColor: "var(--color-bg)", fontSize: "var(--code-size)" },
  "&.cm-focused": { outline: "none" },
  ".cm-scroller": { fontFamily: "var(--font-code)", lineHeight: "var(--code-line)", letterSpacing: "var(--code-spacing)", fontVariantLigatures: "none", overflowX: "auto" },
  ".cm-content": { padding: "8px 0 24px", caretColor: "var(--color-fg)" },
  ".cm-line": { padding: "0 16px 0 8px" },
  ".cm-cursor, .cm-dropCursor": { borderLeft: "2px solid var(--color-fg)", marginLeft: "-1px" },
  ".cm-activeLine": { backgroundColor: "transparent" },
  "&.cm-focused .cm-activeLine": { backgroundColor: ink(3.5) },
  ".cm-selectionBackground, &.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground": { background: ink(13) },
  "&.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground": { background: ink(19) },
  ".cm-selectionMatch": { backgroundColor: ink(9), borderRadius: "3px" },
  "&.cm-focused .cm-matchingBracket, &.cm-focused .cm-nonmatchingBracket": { backgroundColor: ink(10), borderRadius: "3px", boxShadow: `inset 0 0 0 1px ${ink(24)}` },
  "&.cm-focused .cm-nonmatchingBracket": { boxShadow: "inset 0 0 0 1px var(--color-err)" },
  ".cm-specialChar": { color: "var(--color-err)" },

  ".cm-gutters": { backgroundColor: "var(--color-bg)", color: "var(--code-number)", border: "none", userSelect: "none" },
  ".cm-lineNumbers .cm-gutterElement": { minWidth: "calc(var(--code-cell) * 4 + 12px)", padding: "0 4px 0 8px" },
  ".cm-activeLineGutter": { backgroundColor: "transparent" },
  "&.cm-focused .cm-activeLineGutter": { color: "var(--color-fg)" },
  ".cm-foldGutter": { width: "16px" },
  ".cm-foldGutter .cm-gutterElement": { display: "flex", alignItems: "center", justifyContent: "center", cursor: "pointer", color: "var(--color-faint)" },
  ".cm-fold-open": { opacity: 0 },
  ".cm-gutters:hover .cm-fold-open": { opacity: 1 },
  ".cm-foldPlaceholder": { margin: "0 4px", padding: "0 6px", border: "none", borderRadius: "var(--radius-md)", backgroundColor: ink(7), color: "var(--color-muted)" },

  ".cm-marks": { width: "7px", cursor: "pointer" },
  ".cm-marks .cm-gutterElement": { position: "relative" },
  ".cm-mark-added, .cm-mark-modified": { boxShadow: "inset 3px 0 0 var(--color-ok)" },
  ".cm-mark-modified": { boxShadow: "inset 3px 0 0 var(--color-warn)" },
  ".cm-mark-deleted::after": { content: "''", position: "absolute", top: "-4px", left: "0", borderLeft: "5px solid var(--color-err)", borderTop: "4px solid transparent", borderBottom: "4px solid transparent", zIndex: 1 },
  ".cm-mark-cut::after": { content: "''", position: "absolute", bottom: "-4px", left: "0", borderLeft: "5px solid var(--color-err)", borderTop: "4px solid transparent", borderBottom: "4px solid transparent", zIndex: 1 },

  // Guides: one line per step of indentation, on whole pixels (a character is 8px wide).
  ".cm-guides": {
    backgroundImage: "repeating-linear-gradient(90deg, var(--color-line-soft) 0 1px, transparent 1px calc(var(--code-cell) * var(--step)))",
    backgroundSize: "calc(var(--code-cell) * var(--step) * var(--guides)) 100%",
    backgroundRepeat: "no-repeat",
    backgroundPosition: "8px 0",
  },
  ".cm-hang": { paddingLeft: "calc(8px + var(--code-cell) * var(--hang))", textIndent: "calc(var(--code-cell) * var(--hang) * -1)" },

  ".cm-searchMatch": { backgroundColor: tint("warn", 24), borderRadius: "3px" },
  ".cm-searchMatch-selected": { backgroundColor: tint("warn", 46), borderRadius: "3px", boxShadow: "0 0 0 1px var(--color-warn)" },
  ".cm-found": { backgroundColor: tint("warn", 24), borderRadius: "3px" },

  ".cm-panels": { backgroundColor: "transparent", color: "inherit", zIndex: 20 },
  ".cm-panels.cm-panels-top": { position: "absolute", top: "8px", right: "14px", left: "auto", border: "none" },

  ".cm-tooltip": { border: "none", borderRadius: "var(--radius-xl)", backgroundColor: "var(--color-overlay)", color: "var(--color-fg)", boxShadow: "var(--shadow-pop)" },
  // Completion, as VS Code's suggest widget: an icon per kind, the label in the code font, what it is on the right.
  ".cm-tooltip.cm-tooltip-autocomplete > ul": { padding: "5px", minWidth: "280px", maxWidth: "min(560px, 70vw)", maxHeight: "280px", fontFamily: "var(--font-code)", fontSize: "12px", letterSpacing: "0", scrollbarWidth: "thin" },
  ".cm-tooltip.cm-tooltip-autocomplete > ul > li": { display: "flex", alignItems: "center", height: "26px", padding: "0 8px 0 6px", lineHeight: "26px", borderRadius: "var(--radius-md)" },
  ".cm-tooltip.cm-tooltip-autocomplete > ul > li:hover": { backgroundColor: ink(4.5) },
  ".cm-tooltip-autocomplete ul li[aria-selected]": { backgroundColor: ink(9), color: "var(--color-fg)" },
  ".cm-completionLabel": { flex: "none", whiteSpace: "pre" },
  ".cm-completionMatchedText": { textDecoration: "none", fontWeight: "700", color: "var(--symbol-value)" },
  ".cm-completionDetail": { minWidth: "0", marginLeft: "auto", paddingLeft: "16px", overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "pre", color: "var(--color-faint)", fontStyle: "normal" },
  ".cm-completionIcon": { flex: "none", width: "16px", height: "16px", padding: "0", marginRight: "6px", opacity: "1", fontSize: "0", color: "var(--color-muted)", boxSizing: "border-box" },
  ".cm-completionIcon::after": { content: "''", display: "block", width: "16px", height: "16px", backgroundColor: "currentColor", maskRepeat: "no-repeat", maskSize: "16px 16px", maskImage: icon("text") },
  ...completionIcons(),
  ".cm-tooltip.cm-completionInfo": { padding: "0", width: "max-content", maxWidth: "min(440px, 50vw)", maxHeight: "264px", overflow: "auto", scrollbarWidth: "thin" },
  ".cm-completionInfo.cm-completionInfo-right": { marginLeft: "4px" },
  ".cm-completionInfo.cm-completionInfo-left": { marginRight: "4px" },
  // The library's pane keeps line breaks (`pre-line`); markdown's HTML must not.
  ".cm-lsp-completion-info": { whiteSpace: "normal" },
  ".cm-lsp-completion-info > div": { padding: "8px 12px" },
  ".cm-lsp-completion-info > .cm-lsp-completion-detail": { fontFamily: "var(--font-code)", fontSize: "12px" },
  ".cm-lsp-completion-info > .cm-lsp-completion-detail + div": { borderTop: "1px solid var(--color-line-soft)" },
  ".cm-lsp-completion-detail pre": { margin: "0" },

  // Conflict markers.
  ".cm-conflict-head": { display: "flex", alignItems: "center", gap: "4px", height: "26px", padding: "0 8px 0 8px", fontFamily: "var(--font-sans)", fontSize: "12px", letterSpacing: "0", color: "var(--color-warn)" },
  ".cm-conflict-head button": { height: "22px", padding: "0 8px", borderRadius: "var(--radius-md)", color: "var(--color-fg)", cursor: "pointer" },
  ".cm-conflict-head button:hover": { backgroundColor: ink(7) },
  ".cm-conflict-head .cm-conflict-count": { marginRight: "4px", fontWeight: "500" },
  ".cm-conflict-marker": { color: "var(--color-faint)", backgroundColor: tint("warn", 14) },
  ".cm-conflict-ours": { backgroundColor: tint("warn", 7) },
  ".cm-conflict-theirs": { backgroundColor: ink(4.5) },
  ".cm-conflict-base": { color: "var(--color-faint)" },

  // Comparing.
  "&.cm-merge-a .cm-changedLine, .cm-deletedChunk": { backgroundColor: tint("err", 9) },
  "&.cm-merge-b .cm-changedLine, .cm-inlineChangedLine": { backgroundColor: tint("ok", 10) },
  "&.cm-merge-a .cm-changedText, .cm-deletedChunk .cm-deletedText, &.cm-merge-b .cm-deletedText": { background: `${tint("err", 22)} !important`, borderRadius: "3px" },
  "&.cm-merge-b .cm-changedText": { background: `${tint("ok", 22)} !important`, borderRadius: "3px" },
  ".cm-deletedChunk": { paddingLeft: "8px", paddingRight: "64px" },
  ".cm-deletedChunk .cm-chunkButtons": { insetInlineEnd: "8px", zIndex: 1 },
  ".cm-changeGutter": { width: "3px", paddingLeft: "0" },
  "&.cm-merge-a .cm-changedLineGutter, .cm-deletedLineGutter": { background: "var(--color-err) !important" },
  "&.cm-merge-b .cm-changedLineGutter, .cm-inlineChangedLineGutter": { background: "var(--color-ok) !important" },
  ".cm-collapsedLines": { height: "28px", padding: "0 12px !important", lineHeight: "28px", fontFamily: "var(--font-sans)", fontSize: "12px", letterSpacing: "0", color: "var(--color-faint) !important", background: `${ink(3)} !important` },
  ".cm-collapsed-gutter": { backgroundColor: ink(3) },
  ".cm-whole .cm-changedText": { background: "none !important" },
  ".cm-collapsedLines:hover": { color: "var(--color-fg) !important" },
  ".cm-collapsedLines:before, .cm-collapsedLines:after": { content: "none !important" },
});

export const look = [theme, syntaxHighlighting(syntax)];
