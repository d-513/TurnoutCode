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

export const lspLook = EditorView.theme({
  ".cm-lintRange": { backgroundImage: "none", paddingBottom: "0", textDecorationLine: "underline", textUnderlineOffset: "3px", textDecorationThickness: "1px" },
  ".cm-lintRange-error": { textDecorationColor: "var(--color-err)" },
  ".cm-lintRange-warning, .cm-lintRange-info, .cm-lintRange-hint": { textDecorationColor: "var(--color-faint)" },
  ".cm-lintRange-active": { backgroundColor: "color-mix(in oklab, var(--color-err) 12%, transparent)" },
  ".cm-lint-marker": { width: "0.9em", height: "0.9em", content: "none" },
  ".cm-lint-marker-error": { content: "none", backgroundColor: "var(--color-err)", borderRadius: "0", width: "6px", height: "6px", margin: "auto" },
  ".cm-lint-marker-warning, .cm-lint-marker-info, .cm-lint-marker-hint": { content: "none", backgroundColor: "var(--color-faint)", width: "6px", height: "6px", margin: "auto" },
  ".cm-gutter-lint": { width: "12px" },
  ".cm-tooltip-lint": { padding: "4px 0" },
  ".cm-diagnostic": { padding: "2px 10px", borderLeft: "none", fontFamily: "var(--font-sans)", fontSize: "12px", letterSpacing: "0" },
  ".cm-diagnostic-error": { color: "var(--color-err)" },
  ".cm-lsp-hover-tooltip, .cm-lsp-signature-tooltip, .cm-lsp-completion-doc": { padding: "6px 10px", maxWidth: "min(520px, 80vw)", maxHeight: "300px", overflow: "auto", fontFamily: "var(--font-sans)", fontSize: "12px", lineHeight: "1.5", letterSpacing: "0" },
  ".cm-lsp-documentation pre": { margin: "4px 0", fontFamily: "var(--font-code)", whiteSpace: "pre-wrap" },
  ".cm-lsp-documentation code": { fontFamily: "var(--font-code)" },
  ".cm-lsp-documentation a": { textDecoration: "underline" },
  ".cm-lsp-message": { fontFamily: "var(--font-sans)", fontSize: "12px", letterSpacing: "0" },
});
