// Nodes & infrastructure: parent/child machine tree, capabilities, providers, running blocks.
// OWNER: W5.
import { useEffect, useMemo, useState } from "react";
import type { Block, Node } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { handleServerEvent, loadGraph, loadNodes, loadProjects, useApp } from "../../store/app";
import { harnessLabel, NODE_TONE, relativeTime, shortId } from "../../lib/format";
import { href } from "../../lib/router";
import { PageHeader } from "../../components/Layout";
import { Badge, Button, cx, Dot, Empty, ErrorLine, Modal, Spinner } from "../../components/ui";
import { StatusBadge } from "../../components/status";
import { IconKey, IconPlus, IconRefresh } from "../../components/icons";
import { activeBlocksByNode, buildNodeTree, type NodeTreeEntry } from "./nodeTree";
import { JoinTokenModal, ProvisionModal } from "./NodeModals";

export function NodesView() {
  const nodes = useApp((s) => s.nodes);
  const graphs = useApp((s) => s.graphs);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [joining, setJoining] = useState(false);
  const [provisionOn, setProvisionOn] = useState<Node | null>(null);
  const [destroying, setDestroying] = useState<Node | null>(null);

  const refresh = () => {
    setBusy(true);
    setError(null);
    loadNodes()
      .catch((e) => setError(errorMessage(e)))
      .finally(() => setBusy(false));
    // Running blocks are derived from branch graphs (lease holders).
    loadProjects()
      .then((ps) => ps.forEach((p) => void loadGraph(p.id).catch(() => {})))
      .catch(() => {});
  };
  useEffect(refresh, []);

  const tree = useMemo(() => buildNodeTree(nodes ?? []), [nodes]);
  const active = useMemo(() => activeBlocksByNode(Object.values(graphs)), [graphs]);
  const online = nodes?.filter((n) => n.status === "online").length ?? 0;

  return (
    <>
      <PageHeader
        title="Nodes"
        subtitle={nodes ? `${online} of ${nodes.length} online` : undefined}
        actions={
          <>
            <Button size="sm" variant="ghost" aria-label="Refresh" onClick={refresh} busy={busy}>
              {busy ? null : <IconRefresh size={14} />}
            </Button>
            <Button variant="primary" onClick={() => setJoining(true)}>
              <IconKey size={14} /> Add node
            </Button>
          </>
        }
      />
      <div className="p-4 md:p-6">
        <ErrorLine error={error} />
        {nodes === null && !error ? (
          <div className="flex items-center gap-2 text-muted">
            <Spinner /> Loading nodes…
          </div>
        ) : nodes?.length === 0 ? (
          <Empty
            title="No nodes yet"
            action={
              <Button variant="primary" onClick={() => setJoining(true)}>
                <IconKey size={14} /> Generate join token
              </Button>
            }
          >
            Nodes run <code className="font-mono">turnoutd</code> and dial out to this Hub. Add your laptop, a server or a hypervisor host.
          </Empty>
        ) : (
          <ul className="flex flex-col gap-3">
            {tree.map((t) => (
              <NodeBranch key={t.node.id} entry={t} depth={0} active={active} onProvision={setProvisionOn} onDestroy={setDestroying} />
            ))}
          </ul>
        )}
      </div>

      {joining ? <JoinTokenModal nodes={nodes ?? []} onClose={() => setJoining(false)} /> : null}
      {provisionOn ? <ProvisionModal host={provisionOn} onClose={() => setProvisionOn(null)} /> : null}
      {destroying ? <DestroyModal node={destroying} onClose={() => setDestroying(null)} /> : null}
    </>
  );
}

function NodeBranch({
  entry,
  depth,
  active,
  onProvision,
  onDestroy,
}: {
  entry: NodeTreeEntry;
  depth: number;
  active: Map<string, Block[]>;
  onProvision: (n: Node) => void;
  onDestroy: (n: Node) => void;
}) {
  return (
    <li>
      <NodeCard node={entry.node} blocks={active.get(entry.node.id) ?? []} onProvision={onProvision} onDestroy={onDestroy} />
      {entry.children.length ? (
        <ul className={cx("mt-2 flex flex-col gap-2 border-l border-line pl-3 md:pl-5", depth === 0 ? "ml-3 md:ml-5" : "ml-2")}>
          {entry.children.map((c) => (
            <NodeBranch key={c.node.id} entry={c} depth={depth + 1} active={active} onProvision={onProvision} onDestroy={onDestroy} />
          ))}
        </ul>
      ) : null}
    </li>
  );
}

function NodeCard({
  node,
  blocks,
  onProvision,
  onDestroy,
}: {
  node: Node;
  blocks: Block[];
  onProvision: (n: Node) => void;
  onDestroy: (n: Node) => void;
}) {
  const r = node.capabilities.runner;
  const providers = node.capabilities.providers;
  const tone = NODE_TONE[node.status];
  return (
    <article className={cx("rounded-lg border bg-surface", node.status === "online" ? "border-line" : "border-line/60 opacity-80")} data-testid="node-card">
      <header className="flex flex-wrap items-center gap-2 px-4 py-3">
        <Dot tone={tone} pulse={node.status === "provisioning"} label={node.status} />
        <h2 className="text-sm font-semibold">{node.name}</h2>
        <Badge tone={node.isolation_tier === "sandboxed" ? "merge" : "muted"}>{node.isolation_tier}</Badge>
        <Badge tone={tone}>{node.status}</Badge>
        {node.provider_instance ? <Badge title="Provider instance">{node.provider_instance}</Badge> : null}
        <span className="ml-auto text-[11px] text-muted">
          {node.status === "online" || node.status === "draining" ? "seen " : "last seen "}
          {relativeTime(node.last_seen_at)}
        </span>
      </header>
      <dl className="grid gap-x-6 gap-y-2 border-t border-line px-4 py-3 text-xs sm:grid-cols-2 lg:grid-cols-4">
        <div>
          <dt className="text-[11px] text-faint">Runner</dt>
          <dd>{r ? `${r.os}/${r.arch}${r.git_version ? ` · git ${r.git_version}` : ""}` : <span className="text-muted">disabled</span>}</dd>
        </div>
        <div>
          <dt className="text-[11px] text-faint">Agents</dt>
          <dd className="flex flex-wrap gap-1">
            {r?.harnesses.length ? r.harnesses.map((h) => <Badge key={h}>{harnessLabel(h)}</Badge>) : <span className="text-muted">none</span>}
            {r?.gui ? <Badge tone="info">GUI</Badge> : null}
          </dd>
        </div>
        <div>
          <dt className="text-[11px] text-faint">Providers</dt>
          <dd className="flex flex-wrap gap-1">
            {providers.length ? (
              providers.map((p) => (
                <Badge key={p.kind} tone="accent" title={p.detail ?? undefined}>
                  {p.kind}
                </Badge>
              ))
            ) : (
              <span className="text-muted">none</span>
            )}
          </dd>
        </div>
        <div>
          <dt className="text-[11px] text-faint">Endpoint</dt>
          <dd className="truncate font-mono text-muted" title={node.endpoint_id ?? undefined}>
            {node.endpoint_id ? shortId(node.endpoint_id, 16) : "—"}
          </dd>
        </div>
      </dl>
      {blocks.length ? (
        <ul className="border-t border-line px-4 py-2">
          {blocks.map((b) => (
            <li key={b.id}>
              <a href={href({ name: "block", blockId: b.id, tab: "session" })} className="flex items-center gap-2 py-1 text-xs hover:text-accent">
                <span className="w-9 shrink-0 font-mono text-[10px] uppercase text-muted">{b.kind}</span>
                <span className="min-w-0 flex-1 truncate">{b.title}</span>
                <span className="hidden font-mono text-[10px] text-faint sm:inline">{b.branch}</span>
                <StatusBadge status={b.status} />
              </a>
            </li>
          ))}
        </ul>
      ) : null}
      {(providers.length && node.status === "online") || node.isolation_tier === "sandboxed" ? (
        <footer className="flex gap-2 border-t border-line px-4 py-2">
          {providers.length && node.status === "online" ? (
            <Button size="sm" onClick={() => onProvision(node)}>
              <IconPlus size={13} /> Provision child
            </Button>
          ) : null}
          {node.isolation_tier === "sandboxed" && node.status !== "destroying" ? (
            <Button size="sm" variant="danger" className="ml-auto" onClick={() => onDestroy(node)}>
              Destroy
            </Button>
          ) : null}
        </footer>
      ) : null}
    </article>
  );
}

function DestroyModal({ node, onClose }: { node: Node; onClose: () => void }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  return (
    <Modal
      title={`Destroy ${node.name}?`}
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button
            variant="danger"
            busy={busy}
            onClick={async () => {
              setBusy(true);
              try {
                handleServerEvent({ type: "node_upserted", node: await api.destroyNode(node.id) });
                onClose();
              } catch (e) {
                setError(errorMessage(e));
                setBusy(false);
              }
            }}
          >
            Destroy
          </Button>
        </>
      }
    >
      <ErrorLine error={error} />
      <p className="text-[13px] text-muted">
        The parent's provider tears down this {node.provider_instance ? <code className="font-mono">{node.provider_instance}</code> : "instance"}. Committed and
        snapshotted work stays in the Hub; anything not yet synced from this node is lost.
      </p>
    </Modal>
  );
}
