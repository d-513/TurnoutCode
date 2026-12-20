// Pure rules of the Terminal page (features/terminal/): which terminal shows, how one reads, and whether opening one
// on the node asked for moves the branch. Tested in shells.test.ts.
import type { NodeId, Terminal, TerminalId } from "../bindings";

/** The terminal shown: the one picked if it is still there, else the newest that runs, else the newest. */
export function shownTerminal(list: Terminal[], picked: TerminalId | null): Terminal | null {
  const kept = picked ? list.find((t) => t.id === picked) : undefined;
  if (kept) return kept;
  const live = list.filter((t) => t.state !== "exited");
  return live.at(-1) ?? list.at(-1) ?? null;
}

/** "Terminal 2", and how it ended when it did. */
export function terminalTitle(t: Pick<Terminal, "number">): string {
  return `Terminal ${t.number}`;
}

/** Why a terminal is not a shell (yet, or any more); `null` while its shell runs. */
export function terminalNote(t: Pick<Terminal, "state" | "exit_code" | "reason">): string | null {
  if (t.state === "preparing") return "Preparing the folder's environment";
  if (t.state === "running") return null;
  if (t.reason) return `Ended: ${t.reason}`;
  return t.exit_code == null ? "The shell ended" : `The shell ended (exit ${t.exit_code})`;
}

/**
 * Where a new terminal goes, as the Hub decides it (`scheduler/terminals.rs`): the node asked for, else the one that
 * has the branch. `move`: that is another node than the branch's, which needs the user's yes.
 */
export function terminalPlace(holder: NodeId | null, asked: NodeId | null): { node: NodeId | null; move: boolean } {
  const node = asked ?? holder;
  return { node, move: !!holder && !!asked && asked !== holder };
}
