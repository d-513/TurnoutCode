// "Is it the same everywhere?": entries × nodes, what differs, and how to bring it into Turnout.
import { useMemo, useRef, useState, useSyncExternalStore, type ReactNode } from "react";
import type { AgentAccess, AgentNodeSync, AgentSyncReport, AgentSyncState, HarnessKind } from "../../../bindings";
import { api, errorMessage } from "../../../api/client";
import { Button, cx, EmptyState, ErrorLine, Modal, Segmented, Skeleton } from "../../../components/ui";
import { Select } from "../../../components/form";
import { IconCheck, IconDiff, IconMonitor, IconPlus, IconRefresh, IconServer } from "../../../components/icons";
import { harnessLabel } from "../../../lib/format";
import { notify } from "../../../store/app";
import { Patch } from "../../code/Diff";
import { useLoad } from "../../code/parts";
import { entryTitle, KIND_NAME } from "./catalog";
import { columns, foldSame, isLocalAgent, listed, matrix, needsLook, plural, sideBySide, unifiedPatch, type MatrixRow } from "./compare";
import { MCP_PREFIX } from "./mcp";
import { CodeText } from "./parts";

/** False in tests and other places without `matchMedia`: they get the table. */
export function useNarrow(): boolean {
  const mq = useRef(typeof window.matchMedia === "function" ? window.matchMedia("(max-width: 767px)") : null).current;
  return useSyncExternalStore(
    (cb) => {
      mq?.addEventListener("change", cb);
      return () => mq?.removeEventListener("change", cb);
    },
    () => mq?.matches ?? false,
  );
}

type Cell = { label: string; tone: string; icon?: ReactNode; why: string };

function cell(state: AgentSyncState, row: MatrixRow, n: AgentNodeSync): Cell {
  if (row.kind !== "file" && row.kind !== "mcp_server" && state !== "per_chat" && state !== "in_sync")
    return state === "only_turnout"
      ? { label: "Not there", tone: "text-faint", why: `${n.node_name} doesn't have this` }
      : { label: "Its own", tone: "text-muted", why: `${n.node_name} has its own` };
  switch (state) {
    case "in_sync":
      return { label: "Same", tone: "text-muted", icon: <IconCheck size={12} className="text-ok" />, why: `${n.node_name} has what Turnout has` };
    case "differs":
      return { label: "Differs", tone: "text-warn", icon: <IconDiff size={12} />, why: `${n.node_name} has another version` };
    case "only_node":
      return { label: "Only there", tone: "text-info", icon: <IconPlus size={12} />, why: `Only ${n.node_name} has it. Chats elsewhere don't get it` };
    case "only_turnout":
      return n.sandbox
        ? { label: "Not yet", tone: "text-faint", why: `Arrives on ${n.node_name} with its next chat` }
        : { label: "Not there", tone: "text-faint", why: `Turnout has it, ${n.node_name} doesn't. Turnout doesn't write files on your computers` };
    case "per_chat":
      return { label: "Every chat", tone: "text-faint", why: "Handed to the agent when a chat starts" };
  }
}

const nodeNote = (n: AgentNodeSync, h: HarnessKind) =>
  isLocalAgent(h) ? "Installed" : n.signed_in ? "Signed in" : "Not signed in";

export function CompareTab({
  access: a,
  report,
  checking,
  onRefresh,
  onChanged,
}: {
  access: AgentAccess;
  /** `undefined`: still loading, `null`: failed. */
  report: AgentSyncReport | null | undefined;
  checking: boolean;
  onRefresh: () => void;
  onChanged: (agents: HarnessKind[]) => void;
}) {
  const narrow = useNarrow();
  const [open, setOpen] = useState<MatrixRow | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const rows = useMemo(() => (report ? matrix(report) : []), [report]);
  // Computers first, then sandboxes. Nodes with nothing to compare are named below the table.
  const nodes = useMemo(
    () => (report?.nodes ?? []).filter((n) => n.reachable && n.installed).sort((x, y) => Number(x.sandbox) - Number(y.sandbox) || x.node_name.localeCompare(y.node_name)),
    [report],
  );
  const name = harnessLabel(a.harness);

  if (report === undefined) return <Skeleton className="h-64 rounded-xl" />;
  if (!report)
    return (
      <EmptyState
        compact
        title="Couldn't check your nodes"
        action={
          <Button size="sm" busy={checking} icon={<IconRefresh size={13} />} onClick={onRefresh}>
            Try again
          </Button>
        }
      />
    );
  if (!report.nodes.length) return <EmptyState compact title="No nodes yet" description="Connect a computer on the Nodes page. What it has then shows up here next to what Turnout has." />;

  /** Take the node's version. The Hub fetches it, so secrets come along without being shown. */
  const copy = async (row: MatrixRow, n: AgentNodeSync): Promise<void> => {
    await api.importAgentConfig(n.node_id, { harness: a.harness, paths: [row.kind === "mcp_server" ? `${MCP_PREFIX}${row.name}` : row.name] });
    notify("info", `Copied ${entryTitle(row.kind, row.name)} from ${n.node_name}`);
    onChanged([a.harness]);
  };
  const quickCopy = (row: MatrixRow) => {
    setBusy(`${row.kind}:${row.name}`);
    copy(row, row.onlyThere[0])
      .catch((e) => notify("error", errorMessage(e)))
      .finally(() => setBusy(null));
  };

  const action = (row: MatrixRow) => {
    if (!needsLook(row)) return null;
    const title = entryTitle(row.kind, row.name);
    const one = !row.differs.length && row.onlyThere.length === 1;
    return one ? (
      <Button size="sm" busy={busy === `${row.kind}:${row.name}`} aria-label={`Copy ${title} to Turnout`} onClick={() => quickCopy(row)}>
        Copy to Turnout
      </Button>
    ) : (
      <Button size="sm" aria-label={`Compare ${title}`} onClick={() => setOpen(row)}>
        Compare
      </Button>
    );
  };

  const look = rows.filter(needsLook);
  const rest = rows.filter((r) => !needsLook(r));
  const off = report.nodes.filter((n) => !n.reachable);
  const without = report.nodes.filter((n) => n.reachable && !n.installed);
  const View = narrow ? Cards : Table;

  return (
    <>
      <div className="mb-4 flex items-start justify-between gap-4">
        <div className="max-w-xl">
          <p className="text-sm font-medium text-fg">
            {!nodes.length ? `${name} isn't on any node that is online` : !rows.length ? "Nothing to compare yet" : look.length ? `${plural(look.length, "thing")} on your nodes ${look.length === 1 ? "isn't" : "aren't"} what Turnout has` : "Your nodes match Turnout"}
          </p>
          <p className="mt-1 text-xs leading-relaxed text-pretty text-muted">
            Turnout never writes to your computers: {name} keeps using your own files there, and each chat gets Turnout's sign-in, variables and MCP servers on top. Sandboxes get
            everything.
          </p>
        </div>
        <Button size="sm" variant="ghost" busy={checking} icon={<IconRefresh size={13} />} onClick={onRefresh}>
          Check again
        </Button>
      </div>
      {rows.length ? <View groups={[{ title: look.length ? "Worth a look" : "", rows: look }, { title: look.length ? "Everything else" : "", rows: rest }].filter((g) => g.rows.length)} nodes={nodes} harness={a.harness} action={action} /> : null}
      {off.length + without.length ? (
        <div className="mt-3 space-y-1 text-xs text-faint">
          {without.length ? (
            <p>
              <span className="text-muted">{listed(without.map((n) => n.node_name))}</span> {without.length === 1 ? "doesn't" : "don't"} have {name} installed.
            </p>
          ) : null}
          {off.length ? (
            <p>
              <span className="text-muted">{listed(off.map((n) => n.node_name))}</span> {off.length === 1 ? "is" : "are"} offline, so there was nothing to check.
            </p>
          ) : null}
        </div>
      ) : null}

      {open ? <CompareDialog row={open} access={a} copy={copy} onClose={() => setOpen(null)} /> : null}
    </>
  );
}

type ViewProps = { groups: { title: string; rows: MatrixRow[] }[]; nodes: AgentNodeSync[]; harness: HarnessKind; action: (r: MatrixRow) => ReactNode };

const NodeIcon = ({ node }: { node: AgentNodeSync }) => (node.sandbox ? <IconServer size={12} className="shrink-0 text-faint" /> : <IconMonitor size={12} className="shrink-0 text-faint" />);

function Table({ groups, nodes, harness, action }: ViewProps) {
  // The entry column and the action stay put while many nodes scroll between them.
  const sticky = "sticky z-10 bg-surface";
  const edge = groups.some((g) => g.rows.some(needsLook)) && "border-l border-l-line-soft";
  const cols = columns(nodes, groups.flatMap((g) => g.rows));
  return (
    <div className="overflow-x-auto rounded-xl border border-line bg-surface">
      <table className="w-full border-separate border-spacing-0 text-left text-xs">
        <thead>
          <tr>
            <th scope="col" className={cx(sticky, "left-0 min-w-44 border-b border-line px-4 py-2.5 align-bottom font-medium text-faint")}>
              Compared with Turnout
            </th>
            {cols.map(([n, ...more]) => (
              <th
                key={n.node_id}
                scope="col"
                title={`${listed([n, ...more].map((x) => x.node_name))}: ${n.sandbox ? "sandbox" : "computer"}${more.length ? (n.sandbox ? "es" : "s") : ""}`}
                className="min-w-22 border-b border-line px-2 py-2.5 align-bottom font-normal"
              >
                {[n, ...more].slice(0, more.length > 2 ? 2 : 3).map((x) => (
                  <span key={x.node_id} className="flex items-center gap-1.5 leading-5">
                    <NodeIcon node={x} />
                    <span className="max-w-28 truncate font-medium text-fg">{x.node_name}</span>
                  </span>
                ))}
                {more.length > 2 ? <span className="block pl-[18px] leading-5 text-muted">and {more.length - 1} more</span> : null}
                <span className={cx("mt-0.5 block pl-[18px] text-2xs whitespace-nowrap", nodeNote(n, harness) === "Not signed in" ? "text-warn" : "text-faint")}>{nodeNote(n, harness)}</span>
              </th>
            ))}
            <th scope="col" className={cx(sticky, "right-0 border-b border-line px-3", edge)}>
              <span className="sr-only">Action</span>
            </th>
          </tr>
        </thead>
        {groups.map((g, gi) => (
          <tbody key={gi}>
            {g.title ? (
              <tr>
                <th scope="rowgroup" colSpan={cols.length + 2} className={cx("border-b border-line bg-white/[0.02] py-1.5 text-2xs font-medium text-faint", gi > 0 && "border-t")}>
                  <span className="sticky left-0 pl-4">{g.title}</span>
                </th>
              </tr>
            ) : null}
            {g.rows.map((r) => (
              <tr key={`${r.kind}:${r.name}`} className="group/row *:border-b *:border-line-soft last:*:border-b-0">
                <th scope="row" className={cx(sticky, "left-0 max-w-52 px-4 py-2 font-normal")}>
                  <EntryName row={r} />
                </th>
                {cols.map(([n]) => {
                  const s = r.cells.get(n.node_id);
                  const c = s ? cell(s, r, n) : null;
                  return (
                    <td key={n.node_id} title={c?.why} className="px-2 py-2 whitespace-nowrap">
                      {c ? (
                        <span className={cx("inline-flex items-center gap-1.5", c.tone)}>
                          {c.icon}
                          {c.label}
                        </span>
                      ) : (
                        <span className="text-ghost" aria-label="Not there">
                          –
                        </span>
                      )}
                    </td>
                  );
                })}
                <td className={cx(sticky, "right-0 py-1.5 pr-3 pl-2 text-right whitespace-nowrap", edge)}>{action(r)}</td>
              </tr>
            ))}
          </tbody>
        ))}
      </table>
    </div>
  );
}

function EntryName({ row: r }: { row: MatrixRow }) {
  const title = entryTitle(r.kind, r.name);
  const path = title.startsWith("~/");
  // The file's name is what tells files apart; its folder goes below.
  const cut = path ? title.lastIndexOf("/") : -1;
  return (
    <>
      <span title={title} className={cx("block truncate text-fg", (path || r.kind === "variable") && "font-mono")}>
        {title.slice(cut + 1)}
      </span>
      {path ? (
        <span className="block truncate font-mono text-2xs text-faint">{title.slice(0, cut)}</span>
      ) : title !== KIND_NAME[r.kind] ? (
        <span className="block text-2xs text-faint">{KIND_NAME[r.kind]}</span>
      ) : null}
    </>
  );
}

/** Phones: one card per entry, nodes grouped by what they have. */
function Cards({ groups, nodes, harness, action }: ViewProps) {
  const signedOut = nodes.filter((n) => nodeNote(n, harness) === "Not signed in").map((n) => n.node_name);
  return (
    <>
      {signedOut.length ? <p className="mb-4 text-xs text-warn">Not signed in on {listed(signedOut)}.</p> : null}
      {groups.map((g) => (
        <section key={g.title} className="mb-5">
          {g.title ? <h3 className="mb-2 text-xs font-medium text-faint">{g.title}</h3> : null}
          <ul className="divide-y divide-line overflow-hidden rounded-xl border border-line bg-surface">
            {g.rows.map((r) => {
              const by = new Map<string, { c: Cell; names: string[] }>();
              for (const n of nodes) {
                const s = r.cells.get(n.node_id);
                if (!s) continue;
                const c = cell(s, r, n);
                const at = by.get(c.label);
                if (at) at.names.push(n.node_name);
                else by.set(c.label, { c, names: [n.node_name] });
              }
              return (
                <li key={`${r.kind}:${r.name}`} className="px-4 py-3 text-xs">
                  <div className="flex items-start justify-between gap-3">
                    <div className="min-w-0">
                      <EntryName row={r} />
                    </div>
                    {action(r)}
                  </div>
                  <ul className="mt-2 space-y-1">
                    {[...by.values()].map(({ c, names }) => (
                      <li key={c.label} className="flex gap-2">
                        <span className={cx("inline-flex w-20 shrink-0 items-center gap-1.5", c.tone)}>
                          {c.icon}
                          {c.label}
                        </span>
                        <span className="min-w-0 text-muted">{names.length > 1 && names.length === nodes.length ? "All nodes" : names.join(", ")}</span>
                      </li>
                    ))}
                  </ul>
                </li>
              );
            })}
          </ul>
        </section>
      ))}
    </>
  );
}

// --- both versions ----------------------------------------------------------------------------

function CompareDialog({ row, access: a, copy, onClose }: { row: MatrixRow; access: AgentAccess; copy: (r: MatrixRow, n: AgentNodeSync) => Promise<void>; onClose: () => void }) {
  const narrow = useNarrow();
  const nodes = [...row.differs, ...row.onlyThere];
  const [id, setId] = useState<string>(nodes[0].node_id);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const node = nodes.find((n) => n.node_id === id) ?? nodes[0];
  const stored = row.differs.length > 0;
  const key = `${a.harness}:${row.kind}:${row.name}`;
  const ours = useLoad(stored ? key : null, 0, () => api.agentEntry(a.harness, row.kind, row.name));
  const theirs = useLoad(`${key}:${node.node_id}`, 0, () => api.agentEntry(a.harness, row.kind, row.name, node.node_id));
  const failed = error ?? ours.error ?? theirs.error ?? null;
  const ready = (!stored || ours.data) && theirs.data;
  const left = ours.data?.content ?? "";
  const right = theirs.data?.content ?? "";
  const rows = useMemo(() => (ready && stored ? sideBySide(left, right) : []), [ready, stored, left, right]);

  const take = async () => {
    setBusy(true);
    setError(null);
    try {
      await copy(row, node);
      onClose();
    } catch (e) {
      setError(errorMessage(e));
      setBusy(false);
    }
  };

  return (
    <Modal
      title={entryTitle(row.kind, row.name)}
      description={stored ? "Copying replaces the version in Turnout. The computer keeps its own." : "Turnout doesn't have this yet, so chats on other nodes don't get it."}
      size="xl"
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Close
          </Button>
          <Button variant="primary" busy={busy} disabled={!theirs.data} onClick={() => void take()}>
            {stored ? `Use ${node.node_name}'s version` : "Copy to Turnout"}
          </Button>
        </>
      }
    >
      <ErrorLine error={failed} />
      {nodes.length > 3 ? (
        <Select label="Node" className="mb-3 max-w-60" value={id} onChange={setId} options={nodes.map((n) => ({ value: n.node_id as string, label: n.node_name }))} />
      ) : nodes.length > 1 ? (
        <Segmented label="Node" className="mb-3" value={id} onChange={setId} options={nodes.map((n) => ({ value: n.node_id as string, label: n.node_name }))} />
      ) : null}
      {!ready ? (
        failed ? null : <Skeleton className="h-40 rounded-lg" />
      ) : (
        <div className="overflow-hidden rounded-lg ring-1 ring-line-strong ring-inset">
          {!stored ? (
            <CodeText path={row.name} text={right} />
          ) : !rows.some((r) => !r.same) ? (
            <p className="px-4 py-6 text-center text-xs text-muted">What can be shown is the same. The difference is in secret values, which stay hidden.</p>
          ) : narrow ? (
            <>
              <p className="flex items-center gap-3 border-b border-line px-3 py-2 text-xs">
                <span className="text-err">− Turnout</span>
                <span className="text-ok">+ {node.node_name}</span>
              </p>
              <Patch patch={unifiedPatch(rows)} />
            </>
          ) : (
            <SideBySide rows={rows} left="In Turnout" right={`On ${node.node_name}`} />
          )}
        </div>
      )}
    </Modal>
  );
}

function SideBySide({ rows, left, right }: { rows: ReturnType<typeof sideBySide>; left: string; right: string }) {
  const half = (n: number | undefined, text: string | undefined, changed: string) => (
    <div className={cx("flex min-w-0", text === undefined ? "bg-white/[0.02]" : changed)}>
      <span className="w-9 shrink-0 pr-2 text-right text-ghost tabular-nums select-none">{n}</span>
      <span className="min-w-0 flex-1 pr-3 [overflow-wrap:anywhere] whitespace-pre-wrap">{text || " "}</span>
    </div>
  );
  return (
    <div className="max-h-[56vh] overflow-y-auto" data-testid="side-by-side">
      <div className="sticky top-0 grid grid-cols-2 divide-x divide-line border-b border-line bg-raised text-xs font-medium text-fg">
        <span className="px-3 py-2">{left}</span>
        <span className="px-3 py-2">{right}</span>
      </div>
      <div className="py-1 font-mono text-xs leading-5 [tab-size:2]">
        {foldSame(rows).map((f, i) =>
          "hidden" in f ? (
            <p key={i} className="my-1 bg-white/[0.025] py-0.5 text-center font-sans text-2xs text-faint">
              {f.hidden} lines the same
            </p>
          ) : (
            f.rows.map((r, j) => (
              <div key={`${i}-${j}`} className={cx("grid grid-cols-2 divide-x divide-line", r.same ? "text-muted" : "text-fg")}>
                {half(r.l, r.left, r.same ? "" : "bg-err/[0.08]")}
                {half(r.r, r.right, r.same ? "" : "bg-ok/[0.08]")}
              </div>
            ))
          ),
        )}
      </div>
    </div>
  );
}
