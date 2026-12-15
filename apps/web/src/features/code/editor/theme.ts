// Look of every CodeMirror on the Code page: Turnout's tokens, so light and dark follow by themselves.
import { HighlightStyle, syntaxHighlighting } from "@codemirror/language";
import { EditorView } from "@codemirror/view";
import { tags as t } from "@lezer/highlight";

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

const theme = EditorView.theme({
  "&": { height: "100%", color: "var(--color-fg)", backgroundColor: "var(--color-bg)", fontSize: "var(--code-size)" },
  "&.cm-focused": { outline: "none" },
  ".cm-scroller": { fontFamily: "var(--font-code)", lineHeight: "var(--code-line)", letterSpacing: "var(--code-spacing)", fontVariantLigatures: "none", overflowX: "auto" },
  ".cm-content": { padding: "4px 0", caretColor: "var(--color-fg)" },
  ".cm-line": { padding: "0 16px 0 6px" },
  ".cm-cursor, .cm-dropCursor": { borderLeft: "2px solid var(--color-fg)", marginLeft: "-1px" },
  ".cm-activeLine": { backgroundColor: "transparent" },
  "&.cm-focused .cm-activeLine": { backgroundColor: ink(4) },
  ".cm-selectionBackground, &.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground": { background: ink(13) },
  "&.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground": { background: ink(19) },
  ".cm-selectionMatch": { backgroundColor: ink(9) },
  "&.cm-focused .cm-matchingBracket, &.cm-focused .cm-nonmatchingBracket": { backgroundColor: ink(10), boxShadow: `inset 0 0 0 1px ${ink(28)}` },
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
  ".cm-foldPlaceholder": { margin: "0 4px", padding: "0 4px", border: "none", borderRadius: "var(--radius-sm)", backgroundColor: ink(8), color: "var(--color-muted)" },

  ".cm-marks": { width: "7px", cursor: "pointer" },
  ".cm-marks .cm-gutterElement": { position: "relative" },
  ".cm-mark-added, .cm-mark-modified": { boxShadow: "inset 3px 0 0 var(--color-ok)" },
  ".cm-mark-modified": { boxShadow: "inset 3px 0 0 var(--color-warn)" },
  ".cm-mark-deleted::after": { content: "''", position: "absolute", top: "-4px", left: "0", borderLeft: "5px solid var(--color-err)", borderTop: "4px solid transparent", borderBottom: "4px solid transparent", zIndex: 1 },
  ".cm-mark-cut::after": { content: "''", position: "absolute", bottom: "-4px", left: "0", borderLeft: "5px solid var(--color-err)", borderTop: "4px solid transparent", borderBottom: "4px solid transparent", zIndex: 1 },

  // Guides: one line per step of indentation, on whole pixels (a character is 8px wide).
  ".cm-guides": {
    backgroundImage: "repeating-linear-gradient(90deg, var(--color-line) 0 1px, transparent 1px calc(var(--code-cell) * var(--step)))",
    backgroundSize: "calc(var(--code-cell) * var(--step) * var(--guides)) 100%",
    backgroundRepeat: "no-repeat",
    backgroundPosition: "6px 0",
  },
  ".cm-hang": { paddingLeft: "calc(6px + var(--code-cell) * var(--hang))", textIndent: "calc(var(--code-cell) * var(--hang) * -1)" },

  ".cm-searchMatch": { backgroundColor: tint("warn", 26), borderRadius: "1px" },
  ".cm-searchMatch-selected": { backgroundColor: tint("warn", 50), boxShadow: "0 0 0 1px var(--color-warn)" },
  ".cm-found": { backgroundColor: tint("warn", 26), borderRadius: "1px" },

  ".cm-panels": { backgroundColor: "transparent", color: "inherit", zIndex: 20 },
  ".cm-panels.cm-panels-top": { position: "absolute", top: 0, right: "14px", left: "auto", border: "none" },

  ".cm-tooltip": { border: "none", borderRadius: "var(--radius-lg)", backgroundColor: "var(--color-overlay)", color: "var(--color-fg)", boxShadow: "var(--shadow-pop)" },
  ".cm-tooltip.cm-tooltip-autocomplete > ul": { padding: "4px", maxHeight: "228px", fontFamily: "var(--font-code)", fontSize: "12px", letterSpacing: "0", scrollbarWidth: "thin" },
  ".cm-tooltip.cm-tooltip-autocomplete > ul > li": { height: "22px", padding: "0 8px", lineHeight: "22px", borderRadius: "var(--radius-sm)" },
  ".cm-tooltip-autocomplete ul li[aria-selected]": { backgroundColor: ink(9), color: "var(--color-fg)" },
  ".cm-completionMatchedText": { textDecoration: "none", fontWeight: "700" },
  ".cm-completionDetail": { color: "var(--color-faint)", fontStyle: "normal" },

  // Conflict markers.
  ".cm-conflict-head": { display: "flex", alignItems: "center", gap: "4px", height: "24px", padding: "0 8px 0 6px", fontFamily: "var(--font-sans)", fontSize: "12px", letterSpacing: "0", color: "var(--color-warn)" },
  ".cm-conflict-head button": { height: "20px", padding: "0 6px", borderRadius: "var(--radius-sm)", color: "var(--color-fg)", cursor: "pointer" },
  ".cm-conflict-head button:hover": { backgroundColor: ink(8) },
  ".cm-conflict-head .cm-conflict-count": { marginRight: "4px", fontWeight: "500" },
  ".cm-conflict-marker": { color: "var(--color-faint)", backgroundColor: tint("warn", 16) },
  ".cm-conflict-ours": { backgroundColor: tint("warn", 7) },
  ".cm-conflict-theirs": { backgroundColor: ink(5) },
  ".cm-conflict-base": { color: "var(--color-faint)" },

  // Comparing.
  "&.cm-merge-a .cm-changedLine, .cm-deletedChunk": { backgroundColor: tint("err", 9) },
  "&.cm-merge-b .cm-changedLine, .cm-inlineChangedLine": { backgroundColor: tint("ok", 10) },
  "&.cm-merge-a .cm-changedText, .cm-deletedChunk .cm-deletedText, &.cm-merge-b .cm-deletedText": { background: `${tint("err", 24)} !important`, borderRadius: "1px" },
  "&.cm-merge-b .cm-changedText": { background: `${tint("ok", 24)} !important`, borderRadius: "1px" },
  ".cm-deletedChunk": { paddingLeft: "6px", paddingRight: "64px" },
  ".cm-deletedChunk .cm-chunkButtons": { insetInlineEnd: "8px", zIndex: 1 },
  ".cm-changeGutter": { width: "3px", paddingLeft: "0" },
  "&.cm-merge-a .cm-changedLineGutter, .cm-deletedLineGutter": { background: "var(--color-err) !important" },
  "&.cm-merge-b .cm-changedLineGutter, .cm-inlineChangedLineGutter": { background: "var(--color-ok) !important" },
  ".cm-collapsedLines": { height: "24px", padding: "0 12px !important", lineHeight: "24px", fontFamily: "var(--font-sans)", fontSize: "12px", letterSpacing: "0", color: "var(--color-faint) !important", background: `${ink(4)} !important` },
  ".cm-collapsed-gutter": { backgroundColor: ink(4) },
  ".cm-whole .cm-changedText": { background: "none !important" },
  ".cm-collapsedLines:hover": { color: "var(--color-fg) !important" },
  ".cm-collapsedLines:before, .cm-collapsedLines:after": { content: "none !important" },
});

export const look = [theme, syntaxHighlighting(syntax)];
