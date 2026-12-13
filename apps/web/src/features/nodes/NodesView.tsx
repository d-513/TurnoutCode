// Nodes infrastructure: host → child VM tree, capabilities, providers, active sessions and
// lifecycle actions (provision, drain, destroy). OWNER: W5 (Team C).
import { useEffect, useMemo, useState, type ReactNode } from "react";
import type { Block, HarnessKind, Node } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { handleServerEvent, loadGraph, loadNodes, loadProjects, notify, useApp } from "../../store/app";
import { harnessLabel, KIND_LABEL, NODE_TONE, relativeTime, shortId } from "../../lib/format";
import { href } from "../../lib/router";
import { PageHeader } from "../../components/Layout";
import { Badge, Button, cx, Dot, EmptyState, ErrorLine, IconButton, Modal, Skeleton } from "../../components/ui";
import { NodeStatusBadge, StatusDot } from "../../components/status";
import { IconChevron, IconCpu, IconMonitor, IconPause, IconPlus, IconRefresh, IconServer, IconTrash } from "../../components/icons";
import { activeSessionsByNode, buildNodeTree, descendantCount, type NodeTreeEntry } from "./nodeTree";
import { JoinTokenModal, PROVIDER_LABEL, ProvisionModal } from "./NodeModals";

/** Harness → the CLI binary people know it by. */
const AGENT_CLI: Record<HarnessKind, string> = {
  claude_code: "claude",
  codex: "codex",
  gemini: "gemini",
  ollama: "ollama",
  llama_cpp: "llama.cpp",
  lm_studio: "lms",
};

type Actions = {
  onProvision: (n: Node) => void;
  onDestroy: (n: Node) => void;
};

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
    // Active sessions are derived from branch graphs (lease holders).
    loadProjects()
      .then((ps) => ps.forEach((p) => void loadGraph(p.id).catch(() => {})))
      .catch(() => {});
  };
  useEffect(refresh, []);

  const tree = useMemo(() => buildNodeTree(nodes ?? []), [nodes]);
  const active = useMemo(() => activeSessionsByNode(Object.values(graphs)), [graphs]);
  const online = nodes?.filter((n) => n.status === "online").length ?? 0;
  const actions: Actions = { onProvision: setProvisionOn, onDestroy: setDestroying };

  const addNode = (
    <Button size="sm" variant="primary" icon={<IconPlus size={13} />} onClick={() => setJoining(true)}>
      Add node
    </Button>
  );

  return (
    <>
      <PageHeader
        title="Nodes"
        subtitle={nodes ? `${online} of ${nodes.length} online` : undefined}
        actions={
          <>
            <IconButton label="Refresh" tooltip={false} title="Refresh" onClick={refresh} disabled={busy}>
              <IconRefresh size={15} className={busy ? "animate-spin" : undefined} />
            </IconButton>
            {addNode}
          </>
        }
      />
      <div className="mx-auto w-full max-w-6xl px-4 py-5 md:px-8 md:py-7">
        <ErrorLine error={error} />
        {nodes?.length ? (
          <p className="mb-5 max-w-2xl text-sm leading-relaxed text-pretty text-muted">
            Nodes are the machines your agents work on. On a <span className="text-fg">host</span>, agents run as you, next to your own files. A{" "}
            <span className="text-fg">sandbox</span> is a container or virtual machine on a host, where an agent can do anything without touching the
            rest of the computer.
          </p>
        ) : null}
        {nodes === null && !error ? (
          <div className="flex flex-col gap-3" aria-busy="true" aria-label="Loading nodes">
            <Skeleton className="h-28 rounded-xl" />
            <Skeleton className="ml-8 h-20 rounded-xl" />
          </div>
        ) : nodes?.length === 0 ? (
          <EmptyState
            icon={<IconServer size={18} />}
            title="No nodes connected"
            description={
              <>
                Agents need a machine to work on. The desktop app adds the computer it runs on by itself; for any other, use Add node.
              </>
            }
            action={addNode}
          />
        ) : (
          <ul className="flex flex-col gap-4" aria-label="Nodes">
            {tree.map((t) => (
              <NodeBranch key={t.node.id} entry={t} active={active} actions={actions} />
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

// --- tree ---------------------------------------------------------------------------------

/** Vertical offset from a child's top edge to the middle of its card header (elbow height). */
const ELBOW = "h-[34px]";

function NodeBranch({ entry, active, actions, last }: { entry: NodeTreeEntry; active: Map<string, Block[]>; actions: Actions; last?: boolean }) {
  const nested = last !== undefined;
  return (
    <li className={cx("relative", nested && "pt-2 pl-6")}>
      {nested ? (
        <>
          {/* Hairline connectors: a rounded elbow into this card, plus a straight rail to later siblings. */}
          <span aria-hidden className={cx("absolute top-0 left-0 w-4 rounded-bl-md border-b border-l border-line-strong", ELBOW)} />
          {!last ? <span aria-hidden className="absolute top-0 bottom-0 left-0 border-l border-line-strong" /> : null}
        </>
      ) : null}
      <NodeCard node={entry.node} sessions={active.get(entry.node.id) ?? []} childCount={descendantCount(entry)} actions={actions} />
      {entry.children.length ? (
        <ul className="ml-[29px]" aria-label={`Nodes on ${entry.node.name}`}>
          {entry.children.map((c, i) => (
            <NodeBranch key={c.node.id} entry={c} active={active} actions={actions} last={i === entry.children.length - 1} />
          ))}
        </ul>
      ) : null}
    </li>
  );
}

// --- card ---------------------------------------------------------------------------------

function NodeCard({ node, sessions, childCount, actions }: { node: Node; sessions: Block[]; childCount: number; actions: Actions }) {
  const r = node.capabilities.runner;
  const providers = node.capabilities.providers;
  const tone = node.status === "offline" ? "err" : NODE_TONE[node.status];
  const sandboxed = node.isolation_tier === "sandboxed";
  const live = node.status === "online" || node.status === "draining";
  const dim = node.status === "offline" || node.status === "destroying";
  const canProvision = !sandboxed && node.status === "online";
  const canDestroy = sandboxed && node.status !== "destroying";
  const Glyph = sandboxed ? IconCpu : IconServer;

  return (
    <article
      data-testid="node-card"
      aria-label={node.name}
      className={cx(
        "overflow-hidden rounded-xl border bg-surface shadow-card transition-colors duration-150",
        dim ? "border-line-soft bg-surface/60" : "border-line hover:border-line-strong",
      )}
    >
      <header className="flex flex-wrap items-center gap-x-3 gap-y-2 px-4 py-3">
        <span className="relative inline-flex size-7 shrink-0 items-center justify-center rounded-md bg-raised text-muted ring-1 ring-inset ring-line">
          <Glyph size={15} />
          {/* Healthy is the default: no dot. Only anomalies (offline, draining, provisioning…) mark the glyph. */}
          {node.status !== "online" ? (
            <Dot tone={tone} pulse={node.status === "provisioning"} className="absolute -right-0.5 -bottom-0.5 size-2 ring-2 ring-surface" />
          ) : null}
        </span>

        <div className={cx("min-w-0 flex-1", dim && "opacity-70")}>
          <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
            <h2 className="truncate text-sm font-semibold text-fg">{node.name}</h2>
            <Badge size="xs" tone={sandboxed ? "merge" : "muted"} title={sandboxed ? "Isolated from its host" : "Agents run directly on this computer"}>
              {sandboxed ? "Sandbox" : "Host"}
            </Badge>
            {node.provider_instance ? (
              <span className="truncate font-mono text-2xs text-faint" title="Provider instance">
                {node.provider_instance}
              </span>
            ) : null}
          </div>
          <p className="mt-0.5 flex flex-wrap items-center gap-x-1.5 font-mono text-2xs text-faint tabular-nums">
            {r ? (
              <>
                <span className="text-muted">{r.os}</span>
                <span aria-hidden>·</span>
                <span className="text-muted">{r.arch}</span>
                {r.git_version ? (
                  <>
                    <span aria-hidden>·</span>
                    <span>git {r.git_version}</span>
                  </>
                ) : null}
              </>
            ) : (
              <span title="Started with --no-runner: provider only, never runs sessions">No runner</span>
            )}
            {childCount ? (
              <>
                <span aria-hidden>·</span>
                <span>
                  {childCount} sandbox{childCount === 1 ? "" : "es"}
                </span>
              </>
            ) : null}
          </p>
        </div>

        <div className="flex shrink-0 items-center gap-2">
          <span className="hidden text-2xs text-faint sm:inline" title={new Date(node.last_seen_at).toLocaleString()}>
            {live ? "Seen" : "Last seen"} {relativeTime(node.last_seen_at)}
          </span>
          <NodeStatusBadge status={node.status} />
        </div>
      </header>

      {/* Capabilities */}
      <dl className={cx("grid gap-x-6 gap-y-3 border-t border-line px-4 py-3 text-xs sm:grid-cols-[1.4fr_1fr_1fr]", dim && "opacity-70")}>
        <Spec label="Agents">
          {r?.harnesses.length ? (
            r.harnesses.map((h) => (
              <Pill key={h} title={harnessLabel(h)}>
                {AGENT_CLI[h] ?? h}
              </Pill>
            ))
          ) : (
            <span className="text-faint">None detected</span>
          )}
          {r?.gui ? (
            <Badge size="xs" tone="info" title="Headless GUI stack (VNC) available">
              <IconMonitor size={10} />
              GUI
            </Badge>
          ) : null}
        </Spec>
        {sandboxed ? null : (
        <Spec label="Sandboxes through">
          {providers.length ? (
            providers.map((p) => (
              <Badge key={p.kind} size="xs" tone="accent" title={p.detail ? `${PROVIDER_LABEL[p.kind]} · ${p.detail}` : PROVIDER_LABEL[p.kind]}>
                {PROVIDER_LABEL[p.kind]}
              </Badge>
            ))
          ) : (
            <button type="button" className="text-faint underline decoration-line-strong underline-offset-2 hover:text-fg" onClick={() => actions.onProvision(node)} disabled={!canProvision}>
              Not set up
            </button>
          )}
        </Spec>
        )}
        <Spec label="Endpoint">
          <span className="truncate font-mono text-2xs text-muted" title={node.endpoint_id ?? undefined}>
            {node.endpoint_id ? shortId(node.endpoint_id, 16) : "—"}
          </span>
        </Spec>
      </dl>

      {/* Active sessions */}
      {sessions.length ? (
        <div className="border-t border-line py-1">
          <p className="px-4 pt-1.5 pb-0.5 text-2xs font-medium text-faint">
            Active sessions <span className="tabular-nums">{sessions.length}</span>
          </p>
          <ul>
            {sessions.map((b) => (
              <li key={b.id}>
                <a
                  href={href({ name: "block", blockId: b.id, tab: "session" })}
                  className="group/s flex h-8 items-center gap-2.5 px-4 text-xs transition-colors hover:bg-white/[0.025]"
                >
                  <StatusDot status={b.status} />
                  <span className="w-11 shrink-0 text-2xs text-faint">{KIND_LABEL[b.kind]}</span>
                  <span className="min-w-0 flex-1 truncate text-fg">{b.title}</span>
                  <span className="hidden max-w-[40%] truncate font-mono text-2xs text-faint sm:inline">{b.branch}</span>
                  <IconChevron size={12} className="shrink-0 text-ghost transition-colors group-hover/s:text-muted" />
                </a>
              </li>
            ))}
          </ul>
        </div>
      ) : null}

      {canProvision || node.status === "online" || canDestroy ? (
        <footer className="flex flex-wrap items-center gap-1.5 border-t border-line bg-bg/30 px-3 py-2">
          {canProvision ? (
            <Button size="sm" variant="secondary" icon={<IconPlus size={13} />} onClick={() => actions.onProvision(node)}>
              New sandbox
            </Button>
          ) : null}
          {node.status === "online" ? <DrainButton node={node} /> : null}
          {canDestroy ? (
            <Button size="sm" variant="ghost" className="ml-auto text-err hover:bg-err/10 hover:text-err" icon={<IconTrash size={13} />} onClick={() => actions.onDestroy(node)}>
              Destroy
            </Button>
          ) : null}
        </footer>
      ) : null}
    </article>
  );
}

function Spec({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="min-w-0">
      <dt className="mb-1 text-2xs text-faint">{label}</dt>
      <dd className="flex min-w-0 flex-wrap items-center gap-1">{children}</dd>
    </div>
  );
}

function Pill({ children, title }: { children: ReactNode; title?: string }) {
  return (
    <span title={title} className="inline-flex h-[18px] items-center rounded-full bg-white/[0.04] px-2 font-mono text-[10.5px] text-muted ring-1 ring-inset ring-line">
      {children}
    </span>
  );
}

function DrainButton({ node }: { node: Node }) {
  const [busy, setBusy] = useState(false);
  return (
    <Button
      size="sm"
      variant="ghost"
      busy={busy}
      icon={<IconPause size={13} />}
      title="Start no new chats here; running ones finish"
      onClick={async () => {
        setBusy(true);
        try {
          handleServerEvent({ type: "node_upserted", node: await api.drainNode(node.id) });
          notify("info", `${node.name} is draining: running chats finish, no new ones start`);
        } catch (e) {
          notify("error", errorMessage(e));
        } finally {
          setBusy(false);
        }
      }}
    >
      Drain
    </Button>
  );
}

function DestroyModal({ node, onClose }: { node: Node; onClose: () => void }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  return (
    <Modal
      title={`Destroy ${node.name}?`}
      onClose={onClose}
      size="sm"
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button
            variant="danger"
            busy={busy}
            icon={<IconTrash size={13} />}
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
            Destroy sandbox
          </Button>
        </>
      }
    >
      <ErrorLine error={error} />
      <p className="text-sm leading-relaxed text-muted">
        This deletes{" "}
        {node.provider_instance ? <code className="rounded bg-white/[0.06] px-1 font-mono text-xs text-fg">{node.provider_instance}</code> : "this machine"}.
        Commits and synced changes are safe in the Hub. Anything the sandbox hasn't synced yet is lost.
      </p>
    </Modal>
  );
}
