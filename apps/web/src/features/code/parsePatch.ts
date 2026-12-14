export type DiffRow = { kind: "ctx" | "add" | "del" | "hunk" | "note"; text: string; old?: number; new?: number };

/** Unified diff hunks (from the first `@@`) to numbered rows. */
export function parsePatch(patch: string): DiffRow[] {
  const lines = patch.split("\n");
  if (lines[lines.length - 1] === "") lines.pop();
  let a = 0;
  let b = 0;
  return lines.map((raw): DiffRow => {
    const line = raw.endsWith("\r") ? raw.slice(0, -1) : raw;
    const hunk = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(line);
    if (hunk) {
      a = Number(hunk[1]);
      b = Number(hunk[2]);
      return { kind: "hunk", text: line };
    }
    const text = line.slice(1);
    switch (line[0]) {
      case "+":
        return { kind: "add", text, new: b++ };
      case "-":
        return { kind: "del", text, old: a++ };
      case "\\":
        return { kind: "note", text: text.trim() };
      default:
        return { kind: "ctx", text, old: a++, new: b++ };
    }
  });
}
