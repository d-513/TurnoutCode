// Conflict markers Git leaves in a file, as plain data.

export type Part = { from: number; to: number; label: string };
/** Offsets of one conflict; a part's text runs from the line after its marker to the next marker. */
export type Conflict = { from: number; to: number; ours: Part; base: Part | null; theirs: Part };

export const hasMarkers = (text: string) => text.startsWith("<<<<<<< ") || text.includes("\n<<<<<<< ");

export function findConflicts(text: string): Conflict[] {
  if (!hasMarkers(text)) return [];
  const out: Conflict[] = [];
  let open: { from: number; ours: Part; base: Part | null; theirs: Part | null } | null = null;
  for (let at = 0; at <= text.length; ) {
    const nl = text.indexOf("\n", at);
    const end = nl < 0 ? text.length : nl;
    const next = Math.min(end + 1, text.length);
    const mark = text.slice(at, at + 7);
    const label = () => text.slice(at + 7, end).trim();
    if (mark === "<<<<<<<") {
      open = { from: at, ours: { from: next, to: next, label: label() }, base: null, theirs: null };
    } else if (open && mark === "|||||||" && !open.base && !open.theirs) {
      open.ours.to = at;
      open.base = { from: next, to: next, label: label() };
    } else if (open && mark === "=======" && end === at + 7 && !open.theirs) {
      (open.base ?? open.ours).to = at;
      open.theirs = { from: next, to: next, label: "" };
    } else if (open?.theirs && mark === ">>>>>>>") {
      open.theirs.to = at;
      open.theirs.label = label();
      out.push({ from: open.from, to: next, ours: open.ours, base: open.base, theirs: open.theirs });
      open = null;
    }
    if (nl < 0) break;
    at = nl + 1;
  }
  return out;
}

export type Take = "ours" | "theirs" | "both";

export function resolution(text: string, c: Conflict, take: Take): string {
  const ours = text.slice(c.ours.from, c.ours.to);
  const theirs = text.slice(c.theirs.from, c.theirs.to);
  return take === "ours" ? ours : take === "theirs" ? theirs : ours + theirs;
}
