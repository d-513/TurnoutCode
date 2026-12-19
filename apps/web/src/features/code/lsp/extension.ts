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
  ".cm-lint-marker-error": { content: "none", backgroundColor: "var(--color-err)", borderRadius: "0", width: "6px", height: "6px", margin: "auto" },
  ".cm-lint-marker-warning": { content: "none", backgroundColor: "var(--color-warn)", width: "6px", height: "6px", margin: "auto" },
  ".cm-lint-marker-info, .cm-lint-marker-hint": { content: "none", backgroundColor: "var(--color-faint)", width: "6px", height: "6px", margin: "auto" },
  ".cm-gutter-lint": { width: "12px" },
  ".cm-tooltip-lint": { padding: "4px 0" },
  ".cm-diagnostic": { padding: "3px 10px", borderLeft: "none", fontFamily: "var(--font-sans)", fontSize: "12px", letterSpacing: "0", whiteSpace: "pre-wrap" },
  ".cm-diagnostic-error": { color: "var(--color-err)" },
  ".cm-diagnostic-warning": { color: "var(--color-warn)" },
  ".cm-panels.cm-panels-bottom": { borderTop: "1px solid var(--color-line)", backgroundColor: "var(--color-surface)" },
  ".cm-panel.cm-panel-lint ul": { maxHeight: "160px", padding: "2px 0" },
  ".cm-panel.cm-panel-lint ul [aria-selected]": { backgroundColor: ink(9), color: "var(--color-fg)" },
  ".cm-panel.cm-panel-lint ul:focus [aria-selected]": { backgroundColor: ink(14), color: "var(--color-fg)" },
  ".cm-panel.cm-panel-lint [name=close]": { top: "4px", right: "8px", color: "var(--color-muted)", cursor: "pointer", fontSize: "16px" },

  // Hover cards: the signature in the code font, a line, then the documentation.
  ".cm-lsp-hover-tooltip, .cm-lsp-signature-tooltip": { maxWidth: "min(560px, 80vw)", maxHeight: "320px", overflow: "auto", scrollbarWidth: "thin" },
  ".cm-lsp-hover-tooltip": { padding: "6px 10px" },
  ".cm-lsp-documentation": { fontFamily: "var(--font-sans)", fontSize: "12px", lineHeight: "1.5", letterSpacing: "0" },
  ".cm-lsp-documentation p": { margin: "4px 0" },
  ".cm-lsp-documentation p:first-child, .cm-lsp-documentation pre:first-child": { marginTop: "0" },
  ".cm-lsp-documentation p:last-child, .cm-lsp-documentation pre:last-child": { marginBottom: "0" },
  ".cm-lsp-documentation pre": { margin: "4px 0", fontFamily: "var(--font-code)", fontSize: "12px", lineHeight: "1.45", whiteSpace: "pre-wrap" },
  ".cm-lsp-documentation code": { fontFamily: "var(--font-code)", fontSize: "12px" },
  ".cm-lsp-documentation :not(pre) > code": { padding: "0 3px", borderRadius: "var(--radius-sm)", backgroundColor: ink(7) },
  ".cm-lsp-documentation hr": { margin: "6px -10px", border: "none", borderTop: "1px solid var(--color-line)" },
  ".cm-lsp-documentation a": { textDecoration: "underline", color: "inherit" },
  ".cm-lsp-documentation ul, .cm-lsp-documentation ol": { margin: "4px 0", paddingLeft: "18px" },
  ".cm-lsp-documentation h1, .cm-lsp-documentation h2, .cm-lsp-documentation h3, .cm-lsp-documentation h4": { margin: "6px 0 2px", fontSize: "12px", fontWeight: "700" },

  // Signature help: the call in the code font, the parameter being written in bold.
  ".cm-lsp-signature-tooltip": { padding: "5px 10px", fontSize: "12px" },
  ".cm-lsp-signature-tooltip .cm-lsp-signature": { fontFamily: "var(--font-code)", fontSize: "12px", whiteSpace: "pre-wrap" },
  ".cm-lsp-signature-tooltip .cm-lsp-active-parameter": { fontWeight: "700", textDecoration: "underline", textUnderlineOffset: "3px", color: "var(--color-fg)" },
  ".cm-lsp-signature-tooltip .cm-lsp-documentation": { margin: "4px -10px 0", padding: "4px 10px 0", fontSize: "12px", borderTop: "1px solid var(--color-line)", color: "var(--color-muted)" },
  ".cm-lsp-signature-tooltip .cm-lsp-signature-num": { fontFamily: "var(--font-sans)", color: "var(--color-faint)" },
  ".cm-lsp-message": { fontFamily: "var(--font-sans)", fontSize: "12px", letterSpacing: "0" },
});
