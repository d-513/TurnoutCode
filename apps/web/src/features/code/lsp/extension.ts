// How the editor and the language server meet: one compartment whose content is the server's features
// while one answers, else the built-in checks, else nothing.
import { Compartment, type Extension } from "@codemirror/state";
import { EditorView } from "@codemirror/view";
import { bundledChecks } from "./bundled";
import { lspFile } from "./servers";
import { serverFeatures } from "./client";
import type { LspSessions } from "./sessions";

export const lspSlot = new Compartment();

/** Slot content for `path` now. `key` changes when it should be put in the slot again. */
export function wanted(sessions: LspSessions | null, path: string, touch: boolean): { key: string; extension: Extension } {
  const file = sessions && lspFile(path);
  if (!sessions || !file) return { key: "none", extension: bundledChecks(path) };
  const session = sessions.want(file.server);
  const features = serverFeatures(session, sessions, path, touch);
  return features ? { key: `server:${session.state.get().epoch}`, extension: features } : { key: "bundled", extension: bundledChecks(path) };
}

/** Keep `view`'s slot right for `path` as the server comes and goes. Returns what to call when done. */
export function follow(view: EditorView, sessions: LspSessions | null, path: string, touch: boolean): () => void {
  let shown = "";
  const apply = () => {
    const w = wanted(sessions, path, touch);
    if (w.key === shown) return;
    shown = w.key;
    view.dispatch({ effects: lspSlot.reconfigure(w.extension) });
  };
  apply();
  const file = sessions && lspFile(path);
  return (file && sessions.peek(file.server)?.state.subscribe(apply)) || (() => {});
}

/** A state to keep for a tab that isn't shown: with nobody to talk to. */
export const withoutServer = (state: import("@codemirror/state").EditorState) => state.update({ effects: lspSlot.reconfigure([]) }).state;

const ink = (pct: number) => `color-mix(in oklab, var(--color-fg) ${pct}%, transparent)`;
const squiggle = (color: string) => ({ textDecorationColor: color, textDecorationLine: "underline", textDecorationStyle: "wavy", textDecorationThickness: "1px", textUnderlineOffset: "3px", textDecorationSkipInk: "none" });

/** Hover cards, signatures, problems: VS Code's shapes in Turnout's tokens. */
export const lspLook = EditorView.theme({
  // Problems: wavy lines under the code, red for errors, amber for warnings, grey for the rest.
  ".cm-lintRange": { backgroundImage: "none", paddingBottom: "0" },
  ".cm-lintRange-error": squiggle("var(--color-err)"),
  ".cm-lintRange-warning": squiggle("var(--color-warn)"),
  ".cm-lintRange-info, .cm-lintRange-hint": squiggle("var(--color-faint)"),
  ".cm-lintRange-active": { backgroundColor: "color-mix(in oklab, var(--color-err) 12%, transparent)" },
  ".cm-lintPoint:after": { borderBottomColor: "var(--color-err)" },
  ".cm-lint-marker": { width: "0.9em", height: "0.9em", content: "none" },
  ".cm-lint-marker-error": { content: "none", backgroundColor: "var(--color-err)", borderRadius: "2px", width: "6px", height: "6px", margin: "auto" },
  ".cm-lint-marker-warning": { content: "none", backgroundColor: "var(--color-warn)", borderRadius: "2px", width: "6px", height: "6px", margin: "auto" },
  ".cm-lint-marker-info, .cm-lint-marker-hint": { content: "none", backgroundColor: "var(--color-faint)", borderRadius: "2px", width: "6px", height: "6px", margin: "auto" },
  ".cm-gutter-lint": { width: "12px" },
  ".cm-tooltip-lint": {
    padding: "4px 0",
    maxWidth: "min(560px, 80vw)",
    maxHeight: "260px",
    overflow: "auto",
    scrollbarWidth: "thin",
    border: "1px solid var(--color-line-soft)",
  },
  ".cm-diagnostic": {
    padding: "6px 12px",
    borderLeft: "2px solid transparent",
    fontFamily: "var(--font-sans)",
    fontSize: "12px",
    lineHeight: "1.45",
    letterSpacing: "0",
    whiteSpace: "pre-wrap",
    color: "var(--color-fg)",
  },
  ".cm-diagnostic + .cm-diagnostic": { borderTop: "1px solid var(--color-line-soft)" },
  ".cm-diagnostic-error": { borderLeftColor: "var(--color-err)" },
  ".cm-diagnostic-warning": { borderLeftColor: "var(--color-warn)" },
  ".cm-diagnostic-info, .cm-diagnostic-hint": { borderLeftColor: "var(--color-faint)" },
  ".cm-diagnosticSource": { marginLeft: "6px", fontFamily: "var(--font-code)", fontSize: "11px", color: "var(--color-faint)", opacity: "1" },
  ".cm-diagnosticAction": { marginLeft: "8px", padding: "1px 6px", borderRadius: "var(--radius-sm)", backgroundColor: ink(7), color: "var(--color-fg)", fontSize: "11px", cursor: "pointer" },
  ".cm-panels.cm-panels-bottom": { borderTop: "1px solid var(--color-line-soft)", backgroundColor: "var(--color-pane)" },
  ".cm-panel.cm-panel-lint ul": { maxHeight: "160px", padding: "4px 6px" },
  ".cm-panel.cm-panel-lint ul li": { borderRadius: "var(--radius-md)" },
  ".cm-panel.cm-panel-lint ul [aria-selected]": { backgroundColor: ink(8), color: "var(--color-fg)" },
  ".cm-panel.cm-panel-lint ul:focus [aria-selected]": { backgroundColor: ink(12), color: "var(--color-fg)" },
  ".cm-panel.cm-panel-lint [name=close]": { top: "5px", right: "8px", color: "var(--color-muted)", cursor: "pointer", fontSize: "16px" },

  // References panel (Shift-F12): matches the problems panel.
  ".cm-panel.cm-lsp-reference-panel": {
    maxHeight: "180px",
    padding: "6px 8px",
    overflow: "auto",
    scrollbarWidth: "thin",
    fontFamily: "var(--font-code)",
    fontSize: "12px",
    lineHeight: "1.5",
    letterSpacing: "0",
    whiteSpace: "pre",
    outline: "none",
  },
  ".cm-lsp-reference-panel .cm-lsp-reference-file": {
    padding: "4px 6px 2px",
    fontFamily: "var(--font-sans)",
    fontSize: "11px",
    fontWeight: "600",
    color: "var(--color-muted)",
  },
  ".cm-lsp-reference-panel .cm-lsp-reference": {
    padding: "2px 8px",
    borderRadius: "var(--radius-md)",
    color: "var(--color-fg)",
    cursor: "pointer",
  },
  ".cm-lsp-reference-panel .cm-lsp-reference:hover": { backgroundColor: ink(5) },
  ".cm-lsp-reference-panel .cm-lsp-reference[aria-selected]": { backgroundColor: ink(9), color: "var(--color-fg)" },
  ".cm-lsp-reference-panel:focus .cm-lsp-reference[aria-selected]": { backgroundColor: ink(13), color: "var(--color-fg)" },
  ".cm-lsp-reference-panel .cm-lsp-reference-line": { color: "var(--color-faint)", opacity: "1", marginRight: "4px" },
  ".cm-lsp-reference-panel .cm-lsp-reference strong": { fontWeight: "600", color: "var(--symbol-value)" },

  // Rename dialog (F2).
  ".cm-lsp-rename-panel": {
    display: "flex",
    alignItems: "center",
    gap: "8px",
    padding: "6px 10px",
    fontFamily: "var(--font-sans)",
    fontSize: "12px",
    letterSpacing: "0",
  },
  ".cm-lsp-rename-panel input": {
    height: "24px",
    padding: "0 8px",
    borderRadius: "var(--radius-md)",
    border: "1px solid var(--color-line)",
    backgroundColor: "var(--color-bg)",
    color: "var(--color-fg)",
    fontFamily: "var(--font-code)",
    fontSize: "12px",
    outline: "none",
  },
  ".cm-lsp-rename-panel input:focus": { borderColor: "var(--color-fg)" },
  ".cm-lsp-rename-panel button[type=submit]": {
    display: "inline-flex",
    alignItems: "center",
    height: "24px",
    padding: "0 10px",
    borderRadius: "var(--radius-md)",
    backgroundColor: ink(8),
    color: "var(--color-fg)",
    fontWeight: "500",
    cursor: "pointer",
  },
  ".cm-lsp-rename-panel button[type=submit]:hover": { backgroundColor: ink(13) },

  // Hover cards: the signature in the code font, a line, then the documentation.
  ".cm-lsp-hover-tooltip, .cm-lsp-signature-tooltip": {
    maxWidth: "min(560px, 80vw)",
    maxHeight: "340px",
    overflow: "auto",
    scrollbarWidth: "thin",
    border: "1px solid var(--color-line-soft)",
  },
  ".cm-lsp-hover-tooltip": { padding: "10px 12px" },
  ".cm-lsp-documentation": { fontFamily: "var(--font-sans)", fontSize: "12px", lineHeight: "1.55", letterSpacing: "0", color: "var(--color-fg)" },
  ".cm-lsp-documentation p": { margin: "6px 0" },
  ".cm-lsp-documentation p:first-child, .cm-lsp-documentation pre:first-child": { marginTop: "0" },
  ".cm-lsp-documentation p:last-child, .cm-lsp-documentation pre:last-child": { marginBottom: "0" },
  ".cm-lsp-documentation pre": {
    margin: "6px 0",
    padding: "6px 8px",
    borderRadius: "var(--radius-md)",
    backgroundColor: ink(4.5),
    border: "1px solid var(--color-line-soft)",
    fontFamily: "var(--font-code)",
    fontSize: "12px",
    lineHeight: "1.45",
    whiteSpace: "pre-wrap",
    overflowX: "auto",
  },
  ".cm-lsp-documentation code": { fontFamily: "var(--font-code)", fontSize: "12px" },
  ".cm-lsp-documentation :not(pre) > code": { padding: "1px 4px", borderRadius: "var(--radius-sm)", backgroundColor: ink(6.5), fontSize: "11.5px" },
  ".cm-lsp-documentation hr": { margin: "8px -12px", border: "none", borderTop: "1px solid var(--color-line-soft)" },
  ".cm-lsp-documentation a": { textDecoration: "underline", color: "inherit" },
  ".cm-lsp-documentation ul, .cm-lsp-documentation ol": { margin: "4px 0", paddingLeft: "18px" },
  ".cm-lsp-documentation h1, .cm-lsp-documentation h2, .cm-lsp-documentation h3, .cm-lsp-documentation h4": { margin: "6px 0 2px", fontSize: "12px", fontWeight: "700" },

  // Signature help: the call in the code font, the parameter being written in bold.
  ".cm-lsp-signature-tooltip": { padding: "7px 12px", fontSize: "12px" },
  ".cm-lsp-signature-tooltip .cm-lsp-signature": { fontFamily: "var(--font-code)", fontSize: "12px", whiteSpace: "pre-wrap" },
  ".cm-lsp-signature-tooltip .cm-lsp-active-parameter": { fontWeight: "700", textDecoration: "underline", textUnderlineOffset: "3px", color: "var(--color-fg)" },
  ".cm-lsp-signature-tooltip .cm-lsp-documentation": { margin: "6px -12px 0", padding: "6px 12px 0", fontSize: "12px", borderTop: "1px solid var(--color-line-soft)", color: "var(--color-muted)" },
  ".cm-lsp-signature-tooltip .cm-lsp-signature-num": { fontFamily: "var(--font-sans)", color: "var(--color-faint)" },
  ".cm-lsp-message": { fontFamily: "var(--font-sans)", fontSize: "12px", letterSpacing: "0" },
});
