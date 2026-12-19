// What the status bar says about the language features of the file in front of the user. Pure. The language's
// own name is already next to it, so these say only what serves it.
import type { LspServer } from "../../../bindings";
import { LABEL } from "./servers";
import type { SessionState } from "./session";

export type LspLine = { text: string; title: string; tone?: "err"; /** Pressing it asks again. */ retry?: boolean };

/** `bundled`: the file gets checks that need no server (`bundled.ts`) while there is none. */
export function describeServer(server: LspServer, s: SessionState | undefined, bundled: boolean): LspLine {
  const name = LABEL[server];
  const meanwhile = bundled ? " Checks that need no server still run." : " Names are completed from the file only.";
  switch (s?.phase) {
    case "ready": {
      const program = (s.command ?? "").split(" ")[0].split("/").pop() ?? "";
      const from = s.environment ? ` Found in ${s.environment}.` : "";
      return { text: program, title: `${name}: ${s.command} runs in this branch's folder on its computer.${from}` };
    }
    case "missing":
      return {
        text: bundled ? "Built-in checks" : "No language server",
        title: `${name}: looked for ${(s.tried ?? []).join(", ")}, in the repo's environment and on the computer's PATH. Turnout never installs one: add it to the repo's dev shell or to PATH, then press here.${meanwhile}`,
        retry: true,
      };
    case "failed":
      return { text: "Language server stopped", title: `${name}: ${s.detail ?? "it stopped."} Press here to start it again.${meanwhile}`, tone: "err", retry: true };
    case "unavailable": {
      // Not "no language server": there may well be one, on a computer that doesn't have this branch.
      const where = /computer/i.test(s.detail ?? "computer") ? " A language server runs where the branch's folder is: start a chat or a command on it." : "";
      return { text: bundled ? "Built-in checks" : "Language server unavailable", title: `${name}: ${s.detail ?? "no computer holds this branch right now"}.${where} Press here to try again.${meanwhile}`, retry: true };
    }
    default:
      return { text: "Language server starting", title: `${name}: ${s?.detail ?? "looking for a language server on the computer that has this branch."}` };
  }
}
