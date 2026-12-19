// Nodes page, two sections: runners (computers where chats run) and sandbox backends (Incus and
// Proxmox driven by the Hub, executors on their computer), each backend with its sandboxes inside.
// A computer with several jobs is listed for each, cross-linked.
import { createContext, useContext, useEffect, useMemo, useState, type ReactNode } from "react";
import type { BackendTestResult, Block, ExecutorCapability, Node, NodeLink, SandboxBackend } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { handleServerEvent, loadGraph, loadNodes, loadProjects, notify, useApp } from "../../store/app";
import { harnessLabel, relativeTime } from "../../lib/format";
import { href } from "../../lib/router";
import { PageHeader } from "../../components/Layout";
import { AgentLogo } from "../../components/AgentLogo";
import { Button, cx, EmptyState, ErrorLine, IconButton, Modal, Skeleton, Spinner } from "../../components/ui";
import { NodeStatusBadge, StatusMark } from "../../components/status";
import { IconRefresh } from "../../components/icons";
import { activeSessionsByNode, groupNodes, linkWords, routesThrough, type BackendGroup } from "./nodeTree";
import { JoinTokenModal, ProvisionModal } from "./NodeModals";
import type { NodeRolesChoice } from "../../lib/join";
import { BackendDialog, abilities } from "./BackendDialog";
import { BACKEND_LABEL, routeWords, statusWords } from "./backendForm";

/** How the Hub reaches each connected node (`GET /nodes/links`), by node id. */
const Links = createContext<Map<string, NodeLink>>(new Map());

/** Paths change (a relayed node goes direct, Wi-Fi changes, round trips move): look again now and then. */
function useLinks(nodes: Node[] | null): Map<string, NodeLink> {
  const [links, setLinks] = useState<Map<string, NodeLink>>(new Map());
  useEffect(() => {
    let live = true;
    const load = () =>
      api.nodeLinks().then(
        (ls) => live && setLinks(new Map(ls.map((l) => [l.node_id, l]))),
        () => {},
      );
    void load();
    const t = setInterval(load, 5000);
    return () => {
      live = false;
      clearInterval(t);
    };
  }, [nodes]);
  return links;
}

export function NodesView() {
  const nodes = useApp((s) => s.nodes);
  const graphs = useApp((s) => s.graphs);
  const backendsRev = useApp((s) => s.backendsRev);
  const [backends, setBackends] = useState<SandboxBackend[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [adding, setAdding] = useState<NodeRolesChoice | null>(null);
  const [editing, setEditing] = useState<SandboxBackend | "new" | null>(null);
  const [provisionOn, setProvisionOn] = useState<SandboxBackend | null>(null);
  const [destroying, setDestroying] = useState<Node | null>(null);

  const loadBackends = () => api.listSandboxBackends().then(setBackends, (e) => setError(errorMessage(e)));
  const refresh = () => {
    setBusy(true);
    setError(null);
    Promise.all([loadNodes(), loadBackends()])
      .catch((e) => setError(errorMessage(e)))
      .finally(() => setBusy(false));
    // Running chats are derived from branch graphs (lease holders).
    loadProjects()
      .then((ps) => ps.forEach((p) => void loadGraph(p.id).catch(() => {})))
      .catch(() => {});
  };
  useEffect(refresh, []);
  // Routes and hosts going on- or offline, and sandboxes coming and going, change backends too.
  useEffect(() => {
    if (nodes) void loadBackends();
  }, [nodes, backendsRev]);

  const all = nodes ?? [];
  const links = useLinks(nodes);
  const { runners, apis, hosts, orphans } = useMemo(() => groupNodes(nodes ?? [], backends ?? []), [nodes, backends]);
  const active = useMemo(() => activeSessionsByNode(Object.values(graphs)), [graphs]);
  const online = nodes?.filter((n) => n.status === "online").length ?? 0;
  const isHost = (n: Node) => hosts.some((h) => h.node.id === n.id);
  const routes = (n: Node) => routesThrough(n, backends ?? []);

  const sandbox = (n: Node) => <RunnerCard key={n.id} node={n} sandbox chats={active.get(n.id) ?? []} onDestroy={() => setDestroying(n)} />;
  const backendCard = (g: BackendGroup) => (
    <BackendCard
      key={g.backend.id}
      group={g}
      nodes={all}
      onProvision={() => setProvisionOn(g.backend)}
      onEdit={g.backend.driver === "hub" ? () => setEditing(g.backend) : undefined}
    >
      {g.sandboxes.map(sandbox)}
    </BackendCard>
  );

  return (
    <Links.Provider value={links}>
      <PageHeader
        title="Nodes"
        subtitle={nodes?.length ? `${online} of ${nodes.length} online` : undefined}
        actions={
          <>
            <IconButton label="Refresh" tooltip={false} title="Refresh" onClick={refresh} disabled={busy}>
              {busy ? <Spinner /> : <IconRefresh size={15} />}
            </IconButton>
            <Button size="sm" onClick={() => setEditing("new")}>
              Add backend
            </Button>
            <Button size="sm" variant="primary" onClick={() => setAdding({ chats: true, executors: false })}>
              Add node
            </Button>
          </>
        }
      />
      <div className="mx-auto w-full max-w-5xl px-4 py-5 md:px-8 md:py-7">
        <ErrorLine error={error} />
        {nodes === null ? (
          error ? null : (
            <div className="flex flex-col gap-3" aria-busy="true" aria-label="Loading nodes">
              <Skeleton className="h-28 rounded-xl" />
              <Skeleton className="h-40 rounded-xl" />
            </div>
          )
        ) : (
          <>
            <Section title="Runners" description="Computers where chats run directly, as you and next to your own files.">
              {runners.length ? (
                <div className="divide-y divide-line border-y border-line">
                  {runners.map((n) => (
                    <RunnerCard
                      key={n.id}
                      node={n}
                      alsoHost={isHost(n)}
                      routes={routes(n)}
                      chats={active.get(n.id) ?? []}
                      onDestroy={n.status === "offline" ? () => setDestroying(n) : undefined}
                    />
                  ))}
                </div>
              ) : (
                <EmptyState
                  title="No runners"
                  description={
                    apis.some((g) => g.sandboxes.length) || orphans.length
                      ? "Chats run only in the sandboxes below. Add a runner to also run them directly on a computer."
                      : "Chats need somewhere to run. The Turnout desktop app makes its own computer a runner; on any other, run one command."
                  }
                  action={
                    <Button size="sm" onClick={() => setAdding({ chats: true, executors: false })}>
                      Add runner
                    </Button>
                  }
                />
              )}
            </Section>

            <Section
              title="Sandbox backends"
              description="Where sandboxes are made: containers and VMs with a runner inside, kept apart from your files. The Hub drives Incus and Proxmox itself, directly or through one of your computers; Firecracker runs on a computer."
            >
              {backends === null ? (
                <Skeleton className="h-20 rounded-xl" />
              ) : apis.length || hosts.length ? (
                <div className="divide-y divide-line border-y border-line">
                  {apis.map(backendCard)}
                  {hosts.map((h) => (
                    <HostCard
                      key={h.node.id}
                      node={h.node}
                      executors={h.executors}
                      routes={routes(h.node)}
                      onRemove={h.node.status === "offline" && !h.node.capabilities.runner ? () => setDestroying(h.node) : undefined}
                    >
                      {h.executors.map(backendCard)}
                    </HostCard>
                  ))}
                </div>
              ) : null}
              {backends !== null && !apis.length ? (
                <EmptyState
                  className={hosts.length ? "mt-4" : undefined}
                  title={hosts.length ? "No Incus or Proxmox yet" : "No sandbox backends"}
                  description="Optional. With one, agents can work in a sandbox and do anything there without touching your files. Incus is the easiest."
                  action={
                    <Button size="sm" onClick={() => setEditing("new")}>
                      Add backend
                    </Button>
                  }
                />
              ) : null}
            </Section>

            {orphans.length ? (
              <Section title="Sandboxes without a backend" description="The backend that made them is gone from this Hub.">
                <div className="divide-y divide-line border-y border-line">{orphans.map(sandbox)}</div>
              </Section>
            ) : null}
          </>
        )}
      </div>

      {adding ? <JoinTokenModal roles={adding} onClose={() => setAdding(null)} /> : null}
      {editing ? (
        <BackendDialog
          backend={editing === "new" ? undefined : editing}
          nodes={all}
          onClose={() => setEditing(null)}
          onSaved={() => void loadBackends()}
        />
      ) : null}
      {provisionOn ? <ProvisionModal backend={provisionOn} onClose={() => setProvisionOn(null)} /> : null}
      {destroying ? <DestroyModal node={destroying} onClose={() => setDestroying(null)} /> : null}
    </Links.Provider>
  );
}

function Section({ title, description, children }: { title: string; description: string; children: ReactNode }) {
  return (
    <section aria-label={title} className="mb-12 last:mb-0">
      <h2 className="text-lg font-semibold text-fg">{title}</h2>
      <p className="mt-0.5 mb-4 max-w-prose text-sm text-pretty text-muted">{description}</p>
      {children}
    </section>
  );
}

function TextButton({ onClick, children }: { onClick: () => void; children: ReactNode }) {
  return (
    <button type="button" onClick={onClick} className="rounded-sm pointer-coarse:min-h-11 text-left text-muted underline decoration-line-strong underline-offset-2 hover:text-fg">
      {children}
    </button>
  );
}

// --- rows --------------------------------------------------------------------------------

type Role = "runner" | "host" | "backend";
const cardId = (role: Role, id: string) => `${role}-${id.replace(/[^\w-]/g, "_")}`;

/** Moves to another row on the page (the same computer in the other section, a backend). */
function jump(role: Role, id: string) {
  const el = document.getElementById(cardId(role, id));
  el?.scrollIntoView?.({ block: "center", behavior: "smooth" });
  el?.focus({ preventScroll: true });
}

const isDim = (n: Node) => n.status === "offline" || n.status === "destroying";

const ROW = "outline-none focus-visible:bg-fg/[0.05]";
const GRID = "grid grid-cols-[minmax(0,1fr)_auto] gap-x-6 gap-y-3 md:grid-cols-[13rem_minmax(0,1fr)_auto]";

/** Name and what kind of thing it is, in the first column. */
function Identity({ name, dim, meta, title }: { name: string; dim?: boolean; meta: ReactNode; title?: string }) {
  return (
    <div className="min-w-0">
      <h3 className={cx("truncate text-base font-semibold", dim ? "text-muted" : "text-fg")}>{name}</h3>
      <p className="mt-0.5 flex flex-col items-start gap-y-0.5 text-xs text-faint" title={title}>
        {meta}
      </p>
    </div>
  );
}

/** Online is the normal case and needs no time; for anything else it matters since when. */
function State({ node }: { node: Node }) {
  const link = useContext(Links).get(node.id);
  const words = link && node.status !== "offline" ? linkWords(link) : null;
  return (
    <span className="inline-flex flex-col items-end">
      <span className="inline-flex h-7 items-center gap-1 text-2xs text-muted" title={new Date(node.last_seen_at).toLocaleString()}>
        <NodeStatusBadge status={node.status} />
        {node.status === "offline" ? <span>since {relativeTime(node.last_seen_at)}</span> : null}
      </span>
      {words ? (
        <span className="text-2xs text-faint" title={words.title}>
          {words.text}
        </span>
      ) : null}
    </span>
  );
}

/** "Forwards for lab-incus": links to the backends a computer is the route of. */
function RouteLinks({ routes }: { routes: SandboxBackend[] }) {
  return routes.map((b) => (
    <TextButton key={b.id} onClick={() => jump("backend", b.id)}>
      Forwards for {b.name}
    </TextButton>
  ));
}

/** A place where chats run: a computer itself, or a sandbox. */
function RunnerCard({
  node,
  chats,
  sandbox,
  alsoHost,
  routes = [],
  onDestroy,
}: {
  node: Node;
  chats: Block[];
  sandbox?: boolean;
  alsoHost?: boolean;
  routes?: SandboxBackend[];
  onDestroy?: () => void;
}) {
  const r = node.capabilities.runner;
  const tech = [node.endpoint_id ? `Endpoint ${node.endpoint_id}` : null, r?.git_version ? `git ${r.git_version}` : null].filter(Boolean).join(", ");
  const canDestroy = !!onDestroy && node.status !== "destroying";
  return (
    <article id={cardId("runner", node.id)} tabIndex={-1} data-testid="runner-card" aria-label={`Runner ${node.name}`} className={cx(ROW, GRID, "py-4")}>
      <Identity
        name={node.name}
        dim={isDim(node)}
        title={tech || undefined}
        meta={
          <>
            <span>
              {r ? `${r.os} ${r.arch}` : node.status === "provisioning" ? "Starting; it connects by itself when ready" : "No runner has connected from it"}
              {r?.gui ? <span title="Has a virtual screen agents can open apps on">, with a screen</span> : null}
            </span>
            {sandbox && node.provider_instance && node.provider_instance !== node.name ? <span className="max-w-full truncate font-mono text-2xs">{node.provider_instance}</span> : null}
            {alsoHost ? <TextButton onClick={() => jump("host", node.id)}>Also runs sandboxes</TextButton> : null}
            <RouteLinks routes={routes} />
          </>
        }
      />
      <div className="min-w-0 max-md:order-last max-md:col-span-2">
        {r ? (
          <ul aria-label="Agents" className={cx("flex min-h-6 flex-wrap items-center gap-x-4 gap-y-1.5 text-sm text-muted", isDim(node) && "text-faint")}>
            {r.harnesses.length ? (
              r.harnesses.map((h) => (
                <li key={h} className="inline-flex items-center gap-1.5">
                  <AgentLogo agent={h} size={14} className={cx(isDim(node) && "opacity-60 grayscale")} />
                  {harnessLabel(h)}
                </li>
              ))
            ) : (
              <li className="text-warn">No agents installed</li>
            )}
          </ul>
        ) : null}
        {chats.length ? (
          <ul className="mt-2.5 -mb-1" aria-label={`Running chats on ${node.name}`}>
            {chats.map((b) => (
              <li key={b.id}>
                <a href={href({ name: "block", blockId: b.id, tab: "session" })} className="-mx-2 flex h-8 items-center gap-2.5 rounded-md px-2 text-sm transition-colors hover:bg-fg/[0.05] pointer-coarse:h-11">
                  <StatusMark status={b.status} />
                  <span className="min-w-0 truncate text-fg">{b.title}</span>
                  <span className="ml-auto hidden max-w-[40%] truncate font-mono text-2xs text-faint sm:inline">{b.branch}</span>
                </a>
              </li>
            ))}
          </ul>
        ) : null}
      </div>
      <div className="flex items-start gap-1 justify-self-end">
        <State node={node} />
        {r && node.status === "online" ? <DrainButton node={node} /> : null}
        {canDestroy ? (
          <Button size="sm" variant="ghost" onClick={onDestroy}>
            {sandbox ? "Destroy" : "Remove"}
          </Button>
        ) : null}
      </div>
    </article>
  );
}

/** A computer in the backends section: the executors it runs, or why it has none. */
function HostCard({
  node,
  executors,
  routes,
  onRemove,
  children,
}: {
  node: Node;
  executors: BackendGroup[];
  routes: SandboxBackend[];
  onRemove?: () => void;
  children: ReactNode;
}) {
  const listed = new Set(executors.map((g) => g.backend.kind));
  const missing: ExecutorCapability[] = node.capabilities.executors.filter((e) => !e.available && !listed.has(e.kind) && e.kind !== "docker");
  return (
    <article id={cardId("host", node.id)} tabIndex={-1} data-testid="host-card" aria-label={`Computer ${node.name}`} className={cx(ROW, "py-4")}>
      <div className={GRID}>
        <Identity
          name={node.name}
          dim={isDim(node)}
          meta={
            <>
              {node.capabilities.runner ? <TextButton onClick={() => jump("runner", node.id)}>Also runs chats directly</TextButton> : <span>Runs no chats itself</span>}
              <RouteLinks routes={routes} />
            </>
          }
        />
        <div className="min-w-0 text-sm text-muted max-md:order-last max-md:col-span-2">
          {missing.map((e) => (
            <p key={e.kind} className="text-xs leading-relaxed">
              <span className="text-fg">{BACKEND_LABEL[e.kind]} can't be used: </span>
              {e.detail}
              {e.hint ? `. ${e.hint}` : null}
            </p>
          ))}
          {!executors.length && !missing.length && !routes.length && !node.capabilities.runner ? <p>Nothing to do: it runs no chats and no sandboxes.</p> : null}
        </div>
        <div className="flex flex-wrap items-start justify-end gap-1">
          <State node={node} />
          {onRemove ? (
            <Button size="sm" variant="ghost" onClick={onRemove}>
              Remove
            </Button>
          ) : null}
        </div>
      </div>
      {executors.length ? <div className="mt-4 -mb-4 ml-4 divide-y divide-line border-t border-line md:ml-8">{children}</div> : null}
    </article>
  );
}

const STATUS_TONE: Record<SandboxBackend["status"], string> = { ok: "text-muted", unreachable: "text-err", misconfigured: "text-warn", route_offline: "text-muted" };

/** One sandbox backend, followed by its sandboxes. */
function BackendCard({
  group,
  nodes,
  onProvision,
  onEdit,
  children,
}: {
  group: BackendGroup;
  nodes: Node[];
  onProvision: () => void;
  onEdit?: () => void;
  children: ReactNode;
}) {
  const { backend: b, sandboxes } = group;
  const [test, setTest] = useState<BackendTestResult | "busy" | null>(null);
  const via = b.route?.kind === "via_node" ? b.route.node_id : null;
  const viaNode = nodes.find((n) => n.id === via);
  const ready = b.status === "ok";
  const runTest = async () => {
    setTest("busy");
    try {
      setTest(await api.testSandboxBackend(b.id));
    } catch (e) {
      setTest({ ok: false, reason: errorMessage(e), capabilities: { containers: false, vms: false } });
    }
  };
  return (
    <article id={cardId("backend", b.id)} tabIndex={-1} data-testid="backend-card" aria-label={`Backend ${b.name}`} className={cx(ROW, "py-4")}>
      <div className={GRID}>
        <Identity
          name={b.name}
          dim={b.status === "route_offline"}
          meta={
            <>
              {b.name !== BACKEND_LABEL[b.kind] ? <span>{BACKEND_LABEL[b.kind]}</span> : null}
              {b.driver === "hub" ? (
                viaNode ? (
                  <TextButton onClick={() => jump(viaNode.capabilities.runner ? "runner" : "host", viaNode.id)}>{routeWords(b, nodes)}</TextButton>
                ) : (
                  <span>{routeWords(b, nodes)}</span>
                )
              ) : null}
              {b.route?.kind === "via_node" ? <span className="max-w-full truncate font-mono text-2xs">{b.route.target}</span> : null}
            </>
          }
        />
        <div className="min-w-0 text-sm max-md:order-last max-md:col-span-2">
          <p className={STATUS_TONE[b.status]}>
            {statusWords(b, nodes)}
            {ready ? <span className="text-faint">. {abilities(b.capabilities)}</span> : null}
          </p>
          {b.reason ? <p className="mt-0.5 text-xs leading-relaxed text-muted">{b.reason}</p> : null}
          {ready && !sandboxes.length ? <p className="mt-0.5 text-xs text-faint">No sandboxes yet</p> : null}
          {test && test !== "busy" ? (
            <p role="status" className={cx("mt-1 text-xs", test.ok ? "text-fg" : "text-err")}>
              {test.ok ? `Works. ${abilities(test.capabilities)}` : `Doesn't work: ${test.reason ?? "no reason given"}`}
            </p>
          ) : null}
        </div>
        <div className="flex flex-wrap items-start justify-end gap-1">
          <Button size="sm" variant="ghost" busy={test === "busy"} onClick={() => void runTest()}>
            Test
          </Button>
          {onEdit ? (
            <Button size="sm" variant="ghost" onClick={onEdit}>
              Change
            </Button>
          ) : null}
          <Button size="sm" className="ml-2" disabled={!ready} title={ready ? undefined : statusWords(b, nodes)} onClick={onProvision}>
            New sandbox
          </Button>
        </div>
      </div>
      {sandboxes.length ? <div className="mt-4 -mb-4 ml-4 divide-y divide-line border-t border-line md:ml-8">{children}</div> : null}
    </article>
  );
}

function DrainButton({ node }: { node: Node }) {
  const [busy, setBusy] = useState(false);
  return (
    <Button
      size="sm"
      variant="ghost"
      busy={busy}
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

/** Destroys a sandbox, or forgets a computer that is gone. */
function DestroyModal({ node, onClose }: { node: Node; onClose: () => void }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const sandbox = node.isolation_tier === "sandboxed";
  return (
    <Modal
      title={`${sandbox ? "Destroy" : "Remove"} ${node.name}?`}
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
            {sandbox ? "Destroy sandbox" : "Remove node"}
          </Button>
        </>
      }
    >
      <ErrorLine error={error} />
      {sandbox ? (
        <p className="text-sm leading-relaxed text-muted">
          This deletes{" "}
          {node.provider_instance ? <code className="rounded bg-fg/[0.06] px-1 font-mono text-xs text-fg">{node.provider_instance}</code> : "the sandbox"}.
          Commits and synced changes are safe in the Hub. Anything the sandbox hasn't synced yet is lost.
        </p>
      ) : (
        <p className="text-sm leading-relaxed text-muted">
          The Hub forgets this computer; nothing on it is deleted. Chats that were waiting for it run on another node. If it starts Turnout again, it
          joins as a new node.
          
        </p>
      )}
    </Modal>
  );
}
