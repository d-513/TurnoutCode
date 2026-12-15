// Deleting branches and freeing disk space: what there is to gain and what would be lost. Pure; the dialog is
// CleanUpDialog.tsx.
import type { BranchUsage, DeleteWhat } from "../../bindings";

const DAY = 86_400_000;
/** Not touched for this long: its folder is most likely in the way. */
export const QUIET_MS = 14 * DAY;

const UNITS = ["B", "kB", "MB", "GB", "TB"];
export function formatBytes(n: number): string {
  let i = 0;
  while (n >= 1000 && i < UNITS.length - 1) {
    n /= 1000;
    i++;
  }
  return `${i < 2 || n >= 100 ? Math.round(n) : n.toFixed(1)} ${UNITS[i]}`;
}

/** `partly`: a node is offline or didn't answer, so it is at least this much. */
export function sizeOf(list: BranchUsage[]): { bytes: number; partly: boolean } {
  let bytes = 0;
  let partly = false;
  for (const u of list)
    for (const f of u.folders) {
      if (f.bytes == null) partly = true;
      else bytes += f.bytes;
    }
  return { bytes, partly };
}

export function sizeText(list: BranchUsage[]): string {
  const { bytes, partly } = sizeOf(list);
  if (!bytes) return partly ? "size unknown" : "no folder";
  return `${partly ? "at least " : ""}${formatBytes(bytes)}`;
}

/** Nodes are still measuring. */
export const measuring = (usage: BranchUsage[]) => usage.some((u) => u.folders.some((f) => f.node_online && f.bytes == null));

/**
 * Branches that can be chosen at all, largest first. Those that can't be touched now come last.
 * `here`: those the Hub has itself; nothing of the others is in Turnout, except for left over folders.
 */
export function offered(usage: BranchUsage[], o: { what: DeleteWhat; defaultBranch: string; here: ReadonlySet<string> }): BranchUsage[] {
  return usage
    .filter((u) => (o.what === "folders" ? u.folders.length > 0 : u.branch !== o.defaultBranch && (o.here.has(u.branch) || u.folders.length > 0)))
    // The default branch can't be deleted, its folders can.
    .map((u) => (o.what === "folders" && u.branch === o.defaultBranch ? { ...u, blocked: null } : u))
    .sort((a, b) => Number(!!a.blocked) - Number(!!b.blocked) || sizeOf([b]).bytes - sizeOf([a]).bytes || a.branch.localeCompare(b.branch));
}

const count = (n: number, one: string) => `${n} ${one}${n === 1 ? "" : "s"}`;

/** What would be gone for good. Empty: everything is somewhere else too. */
export function losses(u: BranchUsage, o: { what: DeleteWhat; origin: boolean }): string[] {
  if (o.what === "folders") return [];
  const out: string[] = [];
  if (u.own_commits) out.push(`${count(u.own_commits, "commit")} that no other branch has`);
  if (u.uncommitted_files) out.push(`${count(u.uncommitted_files, "uncommitted file")}`);
  if (o.origin && u.on_origin && !u.merged_into) out.push("its copy on origin, which isn't merged here");
  return out;
}

/** Safe to pick for the user: nothing is lost, and nobody has needed it lately. */
export function suggested(u: BranchUsage, what: DeleteWhat, now: number): boolean {
  if (u.blocked) return false;
  if (what === "branch") return !!u.merged_into && !losses(u, { what, origin: false }).length;
  return !!u.merged_into || now - u.last_activity_at > QUIET_MS;
}
