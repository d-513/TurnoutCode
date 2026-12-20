import { describe, expect, it } from "vitest";
import type { Terminal } from "../bindings";
import { shownTerminal, terminalNote, terminalPlace, terminalTitle } from "./shells";

const t = (id: string, number: number, state: Terminal["state"] = "running", extra: Partial<Terminal> = {}): Terminal => ({
  id,
  project_id: "p",
  branch: "main",
  node_id: "n",
  number,
  shell: "/bin/sh",
  state,
  exit_code: null,
  reason: null,
  started_at: number,
  ended_at: null,
  ports: null,
  ...extra,
});

describe("terminal page", () => {
  it("shows the picked terminal, else the newest that runs, else the newest", () => {
    const list = [t("a", 1), t("b", 2), t("c", 3, "exited")];
    expect(shownTerminal(list, "a")?.id).toBe("a");
    expect(shownTerminal(list, "gone")?.id).toBe("b");
    expect(shownTerminal([t("c", 3, "exited")], null)?.id).toBe("c");
    expect(shownTerminal([], null)).toBeNull();
  });

  it("says why a terminal is not a shell", () => {
    expect(terminalTitle(t("a", 2))).toBe("Terminal 2");
    expect(terminalNote(t("a", 1))).toBeNull();
    expect(terminalNote(t("a", 1, "preparing"))).toMatch(/Preparing/);
    expect(terminalNote(t("a", 1, "exited", { exit_code: 3 }))).toBe("The shell ended (exit 3)");
    expect(terminalNote(t("a", 1, "exited", { reason: "no shell" }))).toBe("Ended: no shell");
  });

  it("asking for another node than the branch's is a move", () => {
    expect(terminalPlace(null, null)).toEqual({ node: null, move: false });
    expect(terminalPlace("a", null)).toEqual({ node: "a", move: false });
    expect(terminalPlace(null, "b")).toEqual({ node: "b", move: false });
    expect(terminalPlace("a", "a")).toEqual({ node: "a", move: false });
    expect(terminalPlace("a", "b")).toEqual({ node: "b", move: true });
  });
});
