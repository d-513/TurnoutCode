// Checks that need no language server: the grammar the editor has anyway says where a file of a small
// language is broken. Only for languages whose grammars are complete enough that an error is a real one.
import { syntaxTree } from "@codemirror/language";
import { linter, lintGutter, type Diagnostic } from "@codemirror/lint";
import type { EditorState, Extension } from "@codemirror/state";
import { lspFile } from "./servers";

/** Servers whose language gets the built-in check while no server answers. */
const CHECKED = new Set(["json", "css", "html", "yaml"]);
const MAX_SHOWN = 50;
const NODES = /^(Mismatched|Missing|Incomplete|Unclosed)\w*/;

const words = (name: string) => name.replace(/([a-z])([A-Z])/g, "$1 $2").toLowerCase();

/** Where the parse found something it could not make sense of. Pure: a state with its grammar loaded. */
export function syntaxProblems(state: EditorState): Diagnostic[] {
  const out: Diagnostic[] = [];
  const end = state.doc.length;
  syntaxTree(state).iterate({
    enter(n) {
      if (out.length >= MAX_SHOWN) return false;
      const error = n.type.isError;
      if (!error && !NODES.test(n.name)) return;
      const from = Math.min(n.from, Math.max(0, end - 1));
      out.push({
        from,
        to: Math.min(Math.max(n.to, from + 1), end),
        severity: "error",
        message: error ? "Syntax error" : `Syntax error: ${words(n.name)}`,
      });
      return error ? false : undefined;
    },
  });
  return out;
}

export const hasBundledChecks = (path: string) => {
  const f = lspFile(path);
  return !!f && CHECKED.has(f.server) && f.languageId !== "jsonc";
};

/** The built-in check of this file, or nothing. */
export function bundledChecks(path: string): Extension {
  return hasBundledChecks(path) ? [linter((view) => syntaxProblems(view.state), { delay: 400, needsRefresh: (u) => syntaxTree(u.startState) !== syntaxTree(u.state) }), lintGutter()] : [];
}
