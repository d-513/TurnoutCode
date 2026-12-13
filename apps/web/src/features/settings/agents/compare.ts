// Pure helpers behind "Compare nodes" and the agent list: what state an agent is in, which entries
// need a look, and line-by-line comparison of two versions of a file.
import type { AgentAccess, AgentEntryKind, AgentNodeSync, AgentSyncReport, AgentSyncState, HarnessKind } from "../../../bindings";
import type { Tone } from "../../../lib/format";

export const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

/** "a", "a and b", "a, b and c". */
export const listed = (names: string[]) => (names.length < 2 ? (names[0] ?? "") : `${names.slice(0, -1).join(", ")} and ${names[names.length - 1]}`);

/** These run models on the user's own hardware: there is no account. */
export const isLocalAgent = (h: HarnessKind) => h === "ollama" || h === "llama_cpp" || h === "lm_studio";

export type Truth = { tone: Tone; label: string; state: "ready" | "partial" | "sign_in" | "missing" | "unknown" };

/** One glance: can this agent do work, and if not, why. */
export function agentTruth(harness: HarnessKind, report: AgentSyncReport | null): Truth {
  if (!report) return { tone: "muted", label: "Couldn't check", state: "unknown" };
  const up = report.nodes.filter((n) => n.reachable);
  if (!report.nodes.length) return { tone: "muted", label: "No nodes yet", state: "unknown" };
  if (!up.length) return { tone: "muted", label: "No node is online", state: "unknown" };
  const installed = up.filter((n) => n.installed);
  if (!installed.length) return { tone: "muted", label: "Not installed anywhere", state: "missing" };
  const ready = isLocalAgent(harness) ? installed : installed.filter((n) => n.signed_in);
  if (!ready.length) return { tone: "warn", label: "Needs sign-in", state: "sign_in" };
  if (ready.length < installed.length) return { tone: "ok", label: `Ready on ${ready.length} of ${installed.length} nodes`, state: "partial" };
  return { tone: "ok", label: `Ready on ${ready.length === 1 ? ready[0].node_name : plural(ready.length, "node")}`, state: "ready" };
}

/** "2 MCP servers, instructions": what Turnout holds for an agent. */
export function setupSummary(a: AgentAccess): string {
  const parts: string[] = [];
  if (a.mcp_servers.length) parts.push(plural(a.mcp_servers.length, "MCP server"));
  if (a.files.length) parts.push(plural(a.files.length, "file"));
  if (a.instructions) parts.push("instructions");
  return parts.join(", ");
}

// --- matrix -------------------------------------------------------------------------------

export type MatrixRow = {
  kind: AgentEntryKind;
  name: string;
  /** Per node id. Missing: the node doesn't have it and neither was it reported. */
  cells: Map<string, AgentSyncState>;
  /** Nodes whose version Turnout doesn't have. */
  differs: AgentNodeSync[];
  onlyThere: AgentNodeSync[];
};

const KIND_ORDER: AgentEntryKind[] = ["mcp_server", "instructions", "file", "variable", "login"];

export function matrix(report: AgentSyncReport): MatrixRow[] {
  const rows = new Map<string, MatrixRow>();
  for (const n of report.nodes) {
    for (const e of n.entries) {
      const key = `${e.kind}:${e.name}`;
      let r = rows.get(key);
      if (!r) rows.set(key, (r = { kind: e.kind, name: e.name, cells: new Map(), differs: [], onlyThere: [] }));
      r.cells.set(n.node_id, e.state);
      if (e.state === "differs") r.differs.push(n);
      if (e.state === "only_node") r.onlyThere.push(n);
    }
  }
  return [...rows.values()].sort((a, b) => KIND_ORDER.indexOf(a.kind) - KIND_ORDER.indexOf(b.kind) || a.name.localeCompare(b.name));
}

/** A computer with its own login is how it should be, so only files and MCP servers count. */
export const needsLook = (r: MatrixRow) => (r.kind === "file" || r.kind === "mcp_server") && r.differs.length + r.onlyThere.length > 0;

/** Nodes that agree on every row share a column: ten identical sandboxes say nothing new ten times. */
export function columns(nodes: AgentNodeSync[], rows: MatrixRow[]): AgentNodeSync[][] {
  const groups = new Map<string, AgentNodeSync[]>();
  for (const n of nodes) {
    const key = [n.sandbox, n.signed_in, ...rows.map((r) => r.cells.get(n.node_id) ?? "")].join();
    const g = groups.get(key);
    if (g) g.push(n);
    else groups.set(key, [n]);
  }
  return [...groups.values()];
}

// --- text comparison ------------------------------------------------------------------------

export type SideRow = { left?: string; right?: string; l?: number; r?: number; same: boolean };

/** Aligned rows of two texts (longest common subsequence, line by line). */
export function sideBySide(left: string, right: string): SideRow[] {
  const split = (s: string) => {
    const l = s.replace(/\r/g, "").split("\n");
    if (l[l.length - 1] === "") l.pop();
    return l;
  };
  const a = split(left);
  const b = split(right);
  let start = 0;
  while (start < a.length && start < b.length && a[start] === b[start]) start++;
  let end = 0;
  while (end < a.length - start && end < b.length - start && a[a.length - 1 - end] === b[b.length - 1 - end]) end++;
  const n = a.length - start - end;
  const m = b.length - start - end;

  const rows: SideRow[] = [];
  const same = (i: number, j: number) => rows.push({ left: a[i], right: b[j], l: i + 1, r: j + 1, same: true });
  for (let i = 0; i < start; i++) same(i, i);

  let dels: number[] = [];
  let adds: number[] = [];
  const flush = () => {
    for (let k = 0; k < Math.max(dels.length, adds.length); k++) {
      const i = dels[k];
      const j = adds[k];
      rows.push({ left: a[i], right: b[j], l: i === undefined ? undefined : i + 1, r: j === undefined ? undefined : j + 1, same: false });
    }
    dels = [];
    adds = [];
  };
  // Config files are small; past this the middle is shown as replaced as a whole.
  if (n * m <= 4_000_000) {
    const w = m + 1;
    const len = new Uint32Array((n + 1) * w);
    for (let i = n - 1; i >= 0; i--)
      for (let j = m - 1; j >= 0; j--)
        len[i * w + j] = a[start + i] === b[start + j] ? len[(i + 1) * w + j + 1] + 1 : Math.max(len[(i + 1) * w + j], len[i * w + j + 1]);
    let i = 0;
    let j = 0;
    while (i < n && j < m) {
      if (a[start + i] === b[start + j]) {
        flush();
        same(start + i++, start + j++);
      } else if (len[(i + 1) * w + j] >= len[i * w + j + 1]) dels.push(start + i++);
      else adds.push(start + j++);
    }
    while (i < n) dels.push(start + i++);
    while (j < m) adds.push(start + j++);
  } else {
    for (let i = 0; i < n; i++) dels.push(start + i);
    for (let j = 0; j < m; j++) adds.push(start + j);
  }
  flush();
  for (let k = end; k > 0; k--) same(a.length - k, b.length - k);
  return rows;
}

export type Fold = { rows: SideRow[] } | { hidden: number };

/** Keep `context` unchanged lines around changes, fold the rest away. */
export function foldSame(rows: SideRow[], context = 3): Fold[] {
  const keep = rows.map((r) => !r.same);
  rows.forEach((r, i) => {
    if (!r.same) for (let k = Math.max(0, i - context); k <= Math.min(rows.length - 1, i + context); k++) keep[k] = true;
  });
  const out: Fold[] = [];
  let i = 0;
  while (i < rows.length) {
    let j = i;
    while (j < rows.length && keep[j] === keep[i]) j++;
    if (keep[i] || j - i <= 2) out.push({ rows: rows.slice(i, j) });
    else out.push({ hidden: j - i });
    i = j;
  }
  return out;
}

/** The same comparison as unified diff text, for `Patch` (phones). */
export function unifiedPatch(rows: SideRow[]): string {
  let out = "";
  let l = 1;
  let r = 1;
  for (const f of foldSame(rows)) {
    if ("hidden" in f) {
      l += f.hidden;
      r += f.hidden;
      continue;
    }
    out += `@@ -${l} +${r} @@\n`;
    let dels = "";
    let adds = "";
    const flush = () => {
      out += dels + adds;
      dels = adds = "";
    };
    for (const row of f.rows) {
      if (row.same) {
        flush();
        out += ` ${row.left}\n`;
      } else {
        if (row.left !== undefined) dels += `-${row.left}\n`;
        if (row.right !== undefined) adds += `+${row.right}\n`;
      }
      if (row.l !== undefined) l++;
      if (row.r !== undefined) r++;
    }
    flush();
  }
  return out;
}
