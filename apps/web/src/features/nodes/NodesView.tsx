// Nodes page. Two lists:
//  * Computers: every computer that runs turnoutd, with what it does (chats, built-in sandboxes, a
//    route for a connected backend), its running chats, and under it the built-in sandbox types it
//    offers (Firecracker microVMs, containers, …) with the sandboxes they made.
//  * Connected: Incus and Proxmox the Hub drives through their APIs, each with its sandboxes.
// Sorting and words live in `nodeTree.ts` (pure, tested).
import { createContext, useContext, useEffect, useMemo, useState, type ReactNode } from "react";
import type { BackendTestResult, Block, Node, NodeLink, SandboxBackend } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { NEEDS_HUB, useHubLink } from "../../api/hub";
import { handleServerEvent, loadGraph, loadNodes, loadProjects, notify, useApp } from "../../store/app";
import { harnessLabel } from "../../lib/format";
import { href } from "../../lib/router";
import { copyText } from "../../lib/clipboard";
import { useLocalNodeId } from "../../lib/localNode";
import { PageHeader } from "../../components/Layout";
import { AgentLogo } from "../../components/AgentLogo";
import { BranchName } from "../../components/BranchName";
import { Button, cx, EmptyState, ErrorLine, IconButton, Menu, Modal, Skeleton, Spinner, type MenuItem } from "../../components/ui";
import { StatusMark } from "../../components/status";
import { IconContainer, IconCopy, IconCpu, IconMonitor, IconPause, IconRefresh, IconRoute, IconSandbox, IconServer, IconTrash } from "../../components/icons";
import {
  activeSessionsByNode,
  builtinLabel,
  linkWords,
  mapNodes,
  nodeState,
  oddBuilds,
  shortBuild,
  summary,
  type BackendGroup,
  type Builtin,
  type Computer,
} from "./nodeTree";
import { JoinTokenModal, ProvisionModal } from "./NodeModals";
import type { NodeRolesChoice } from "../../lib/join";
import { BackendDialog, abilities } from "./BackendDialog";
import { backendLabel, statusWords } from "./backendForm";

/** What every row needs to know about the page: links, odd builds, whether the Hub answers, the actions. */
type Page = {
  links: Map<string, NodeLink>;
  odd: Set<string>;
  offline: boolean;
  nodes: Node[];
  active: Map<string, Block[]>;
  drain: (n: Node) => void;
  destroy: (n: Node) => void;
  provision: (b: SandboxBackend) => void;
  edit: (b: SandboxBackend) => void;
};
const PageCtx = createContext<Page | null>(null);
const usePage = () => useContext(PageCtx)!;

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
  const offline = useHubLink().state === "offline";
  const [backends, setBackends] = useState<SandboxBackend[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [adding, setAdding] = useState<NodeRolesChoice | null>(null);
  const [editing, setEditing] = useState<SandboxBackend | "new" | null>(null);
  const [provisionOn, setProvisionOn] = useState<SandboxBackend | null>(null);
  const [destroying, setDestroying] = useState<Node | null>(null);
  const [draining, setDraining] = useState<Node | null>(null);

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

  const all = useMemo(() => nodes ?? [], [nodes]);
  const links = useLinks(nodes);
  const local = useLocalNodeId(all);
  const map = useMemo(() => mapNodes(all, backends ?? []), [all, backends]);
  const active = useMemo(() => activeSessionsByNode(Object.values(graphs)), [graphs]);
  const odd = useMemo(() => oddBuilds(all), [all]);
  const page: Page = {
    links,
    odd,
    offline,
    nodes: all,
    active,
    drain: setDraining,
    destroy: setDestroying,
    provision: setProvisionOn,
    edit: setEditing,
  };
  const addComputer = () => setAdding({ chats: true, executors: false });
  const hubTitle = offline ? NEEDS_HUB : undefined;

  return (
    <PageCtx.Provider value={page}>
      <PageHeader
        title="Nodes"
        subtitle={summary(all)}
        actions={
          <IconButton label="Refresh" tooltip={false} title="Refresh" onClick={refresh} disabled={busy || offline}>
            {busy ? <Spinner /> : <IconRefresh size={15} />}
          </IconButton>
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
            <Section
              title="Computers"
              description="Your computers running turnoutd. Chats run on them next to your files. Built-in sandboxes, which Turnout runs itself on a computer, are listed under it."
              action={
                map.computers.length ? (
                  <Button size="sm" disabled={offline} title={hubTitle} onClick={addComputer}>
                    Add computer
                  </Button>
                ) : null
              }
            >
              {map.computers.length ? (
                <div className="divide-y divide-line border-y border-line">
                  {map.computers.map((c) => (
                    <ComputerRow key={c.node.id} computer={c} local={c.node.id === local} />
                  ))}
                </div>
              ) : (
                <EmptyState
                  title="No computers yet"
                  description={
                    map.connected.some((g) => g.sandboxes.length) || map.orphans.length
                      ? "Chats run only in sandboxes for now. Add a computer to run them next to your own files too."
                      : "Chats need somewhere to run. The Turnout desktop app makes its own computer a node by itself; on any other computer, run one command."
                  }
                  action={
                    <Button size="sm" variant="primary" disabled={offline} title={hubTitle} onClick={addComputer}>
                      Add a computer
                    </Button>
                  }
                />
              )}
            </Section>

            <Section
              title="Connected"
              description="Incus and Proxmox servers the Hub drives through their APIs, directly or through one of your computers. Their sandboxes are listed under them."
              action={
                map.connected.length ? (
                  <Button size="sm" disabled={offline} title={hubTitle} onClick={() => setEditing("new")}>
                    Connect
                  </Button>
                ) : null
              }
            >
              {backends === null ? (
                <Skeleton className="h-20 rounded-xl" />
              ) : map.connected.length ? (
                <div className="divide-y divide-line border-y border-line">
                  {map.connected.map((g) => (
                    <BackendRow key={g.backend.id} group={g} />
                  ))}
                </div>
              ) : (
                <EmptyState
                  title="Nothing connected"
                  description="Optional. Connect Incus or Proxmox and agents can work in sandboxes there, apart from your files. Incus is the easiest."
                  action={
                    <Button size="sm" disabled={offline} title={hubTitle} onClick={() => setEditing("new")}>
                      Connect Incus or Proxmox
                    </Button>
                  }
                />
              )}
            </Section>

            {map.orphans.length ? (
              <Section title="Sandboxes without a source" description="What made them is gone from this Hub. Destroy them from here when you no longer need them.">
                <div className="divide-y divide-line border-y border-line">
                  {map.orphans.map((n) => (
                    <SandboxRow key={n.id} node={n} />
                  ))}
                </div>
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
      {draining ? <DrainModal node={draining} onClose={() => setDraining(null)} /> : null}
    </PageCtx.Provider>
  );
}

function Section({ title, description, action, children }: { title: string; description: string; action?: ReactNode; children: ReactNode }) {
  return (
    <section aria-label={title} className="mb-12 last:mb-0">
      <div className="flex flex-col items-start gap-x-4 gap-y-3 md:flex-row md:justify-between">
        <div className="min-w-0">
          <h2 className="text-lg font-semibold text-fg">{title}</h2>
          <p className="mt-0.5 max-w-prose text-sm text-pretty text-muted">{description}</p>
        </div>
        {action ? <div className="shrink-0 md:pt-0.5">{action}</div> : null}
      </div>
      <div className="mt-4">{children}</div>
    </section>
  );
}

/** An inline link to another row on the page. */
function Jump({ to, children }: { to: string; children: ReactNode }) {
  return (
    <button
      type="button"
      onClick={() => {
        const el = document.getElementById(to);
        el?.scrollIntoView?.({ block: "center", behavior: "smooth" });
        el?.focus({ preventScroll: true });
      }}
      className="rounded-sm text-left text-muted underline decoration-line-strong underline-offset-2 hover:text-fg pointer-coarse:min-h-11"
    >
      {children}
    </button>
  );
}

const rowId = (kind: "node" | "backend", id: string) => `${kind}-${id.replace(/[^\w-]/g, "_")}`;
const isDim = (n: Node) => n.status === "offline" || n.status === "destroying";

// --- the shape every row shares ---------------------------------------------------------
//
// [icon] title ......................... state  [actions]
//        facts, agents, chats, what is under it
//
// On a phone the actions drop to their own line under everything else.

function Row({
  id,
  label,
  icon,
  title,
  state,
  menu,
  actions,
  children,
  below,
  testId,
  compact,
}: {
  id: string;
  label: string;
  icon: ReactNode;
  title: ReactNode;
  state?: ReactNode;
  /** Icon-only, so it stays at the end of the first line even on a phone. */
  menu?: ReactNode;
  /** Text buttons: at the end of the first line, on a phone a line of their own under the rest. */
  actions?: ReactNode;
  children?: ReactNode;
  /** What is under it (sandboxes): after the actions on a phone. */
  below?: ReactNode;
  testId?: string;
  compact?: boolean;
}) {
  return (
    <article
      id={id}
      tabIndex={-1}
      aria-label={label}
      data-testid={testId}
      className={cx("grid grid-cols-[1rem_minmax(0,1fr)_auto_auto] gap-x-3 outline-none focus-visible:bg-fg/[0.05]", compact ? "py-3" : "py-4")}
    >
      <span className="flex h-7 items-center text-faint">{icon}</span>
      <div className="flex min-h-7 min-w-0 flex-wrap items-baseline gap-x-2 self-center">{title}</div>
      <div className="flex min-h-7 items-center justify-end text-xs">{state}</div>
      {menu ? <div className="col-start-4 row-start-1 -my-0.5 flex items-center">{menu}</div> : null}
      {actions ? (
        <div className="col-span-3 col-start-2 row-start-3 mt-2.5 flex flex-wrap items-center gap-1 md:col-span-1 md:col-start-4 md:row-start-1 md:mt-0 md:ml-3 md:justify-end">
          {actions}
        </div>
      ) : null}
      {children ? <div className="col-span-3 col-start-2 row-start-2 min-w-0">{children}</div> : null}
      {below ? <div className="col-span-3 col-start-2 row-start-4 min-w-0">{below}</div> : null}
    </article>
  );
}

/** Facts in one quiet line, separated by middle dots; wraps on narrow screens. */
function Facts({ items: all, className }: { items: ReactNode[]; className?: string }) {
  const items = all.filter(Boolean);
  if (!items.length) return null;
  return (
    <p className={cx("flex flex-wrap items-baseline gap-x-1.5 text-xs text-faint", className)}>
      {items.map((c, i) => (
        <span key={i} className="inline-flex items-baseline gap-x-1.5">
          {i ? <span aria-hidden>·</span> : null}
          {c}
        </span>
      ))}
    </p>
  );
}

/** Online, offline for how long, starting, draining: a word, amber only when it wants a look. */
function NodeState({ node }: { node: Node }) {
  const s = nodeState(node);
  return (
    <span className={cx("inline-flex items-center gap-1.5 whitespace-nowrap", s.warn ? "text-warn" : node.status === "online" ? "text-muted" : "text-faint")} title={new Date(node.last_seen_at).toLocaleString()}>
      {s.busy ? <Spinner /> : null}
      {s.text}
    </span>
  );
}

/** OS, screen, connection, build: what a node is, in one line. */
function NodeFacts({ node, extra = [] }: { node: Node; extra?: ReactNode[] }) {
  const { links, odd } = usePage();
  const r = node.capabilities.runner;
  const link = node.status !== "offline" ? links.get(node.id) : undefined;
  const words = link ? linkWords(link) : null;
  const build = node.capabilities.build;
  return (
    <Facts
      items={[
        ...extra,
        r ? `${osName(r.os)} ${r.arch}` : null,
        r?.gui ? <span title="Has a virtual screen agents can open apps on">With a screen</span> : null,
        words ? <span title={words.title}>{words.text}</span> : null,
        build ? (
          odd.has(node.id) ? (
            <span className="text-warn" title={`Built from ${build}, unlike most nodes: restart it with the same build as the Hub`}>
              Other build {shortBuild(build)}
            </span>
          ) : (
            <span title={build}>Build {shortBuild(build)}</span>
          )
        ) : null,
      ]}
    />
  );
}

const osName = (os: string) => ({ linux: "Linux", macos: "macOS", windows: "Windows", freebsd: "FreeBSD" })[os] ?? os;

/** The agents installed on a node, as quiet logos in ink. */
function Agents({ node }: { node: Node }) {
  const r = node.capabilities.runner;
  if (!r) return null;
  const dim = isDim(node);
  if (!r.harnesses.length) return <p className="mt-2 text-sm text-warn">Runs chats, but no agents are installed</p>;
  return (
    <ul aria-label="Agents" className={cx("mt-2 flex flex-wrap items-center gap-x-4 gap-y-1.5 text-sm", dim ? "text-faint" : "text-muted")}>
      {r.harnesses.map((h) => (
        <li key={h} className="inline-flex items-center gap-1.5">
          <AgentLogo agent={h} size={14} mono />
          {harnessLabel(h)}
        </li>
      ))}
    </ul>
  );
}

/** Chats working on a node now, each a link to the chat. */
function Chats({ node }: { node: Node }) {
  const chats = usePage().active.get(node.id) ?? [];
  if (!chats.length) return null;
  return (
    <ul className="mt-2" aria-label={`Running chats on ${node.name}`}>
      {chats.map((b) => (
        <li key={b.id}>
          <a href={href({ name: "block", blockId: b.id, tab: "session" })} className="-mx-2 flex h-8 items-center gap-2.5 rounded-md px-2 text-sm transition-colors hover:bg-fg/[0.05] pointer-coarse:h-11">
            <StatusMark status={b.status} />
            <span className="min-w-0 truncate text-fg">{b.title}</span>
            <BranchName name={b.branch} className="ml-auto hidden max-w-[40%] text-2xs text-faint sm:inline-flex" />
          </a>
        </li>
      ))}
    </ul>
  );
}

/** The ⋯ menu of a node: drain, remove or destroy, copy its id. Each says what it will do before it does. */
function NodeMenu({ node, sandbox }: { node: Node; sandbox?: boolean }) {
  const { offline, drain, destroy } = usePage();
  const items: MenuItem[] = [];
  if (node.capabilities.runner && node.status === "online") items.push({ label: "Drain…", icon: <IconPause size={15} />, onSelect: () => drain(node), disabled: offline });
  items.push({ label: "Copy node ID", icon: <IconCopy size={15} />, onSelect: () => void copyText(node.id) });
  // A computer is only forgotten once it is gone; a sandbox can be destroyed any time.
  if (node.status !== "destroying" && (sandbox || node.status === "offline")) {
    items.push("separator", {
      label: sandbox ? "Destroy sandbox…" : "Remove…",
      icon: <IconTrash size={15} />,
      danger: true,
      disabled: offline,
      onSelect: () => destroy(node),
    });
  }
  return <Menu label={`Actions for ${node.name}`} items={items} />;
}

// --- computers ---------------------------------------------------------------------------

function ComputerRow({ computer, local }: { computer: Computer; local: boolean }) {
  const { node, builtins, routes } = computer;
  const r = node.capabilities.runner;
  const dim = isDim(node);
  const usable = builtins.some((b) => b.backend);
  return (
    <Row
      id={rowId("node", node.id)}
      label={`Computer ${node.name}`}
      testId="computer-row"
      icon={<IconMonitor size={16} />}
      title={
        <>
          <h3 className={cx("truncate text-base font-semibold", dim ? "text-muted" : "text-fg")}>{node.name}</h3>
          {local ? <span className="text-xs text-faint">This computer</span> : null}
        </>
      }
      state={<NodeState node={node} />}
      menu={<NodeMenu node={node} />}
    >
      <NodeFacts node={node} extra={[r ? null : usable ? "Runs no chats itself" : null]} />
      <Agents node={node} />
      {routes.length ? (
        <p className="mt-2 flex items-center gap-1.5 text-sm text-muted">
          <IconRoute size={14} className="shrink-0 text-faint" />
          <span>
            Route for{" "}
            {routes.map((b, i) => (
              <span key={b.id}>
                {i ? ", " : null}
                <Jump to={rowId("backend", b.id)}>{b.name}</Jump>
              </span>
            ))}
          </span>
        </p>
      ) : null}
      {!r && !builtins.length && !routes.length ? <p className="mt-2 text-sm text-muted">Runs no chats and no sandboxes, and is no route.</p> : null}
      <Chats node={node} />
      {builtins.map((b) => (
        <BuiltinBlock key={b.kind} builtin={b} host={node} />
      ))}
    </Row>
  );
}

const builtinIcon = (kind: string) => (kind === "firecracker" ? <IconCpu size={15} /> : kind === "oci" ? <IconContainer size={15} /> : <IconSandbox size={15} />);

/** One built-in sandbox type on a computer, and the sandboxes it made. */
function BuiltinBlock({ builtin, host }: { builtin: Builtin; host: Node }) {
  const { offline, provision } = usePage();
  const { backend: b, capability: c, sandboxes } = builtin;
  const label = builtinLabel(builtin.kind);
  const ready = b?.status === "ok";
  return (
    <div className="mt-3 border-t border-line" data-testid="builtin" aria-label={`Built-in ${label} on ${host.name}`} role="group">
      <div className="grid grid-cols-[1rem_minmax(0,1fr)_auto] gap-x-3 pt-3">
        <span className="flex h-7 items-center text-faint">{builtinIcon(builtin.kind)}</span>
        <div className="min-w-0 self-center">
          <p className="flex flex-wrap items-baseline gap-x-2">
            <span className="text-xs text-faint">Built-in</span>
            <span className={cx("text-sm font-medium", b ? "text-fg" : "text-muted")}>{label}</span>
          </p>
        </div>
        <div className="flex min-h-7 items-center justify-end">
          {b ? (
            <Button size="sm" disabled={!ready || offline} title={offline ? NEEDS_HUB : ready ? undefined : statusWords(b, [host])} onClick={() => provision(b)}>
              New sandbox
            </Button>
          ) : null}
        </div>
        <div className="col-start-2 col-span-2 min-w-0">
          {b ? (
            <Facts
              items={[
                <span className={ready ? undefined : b.status === "unreachable" ? "text-err" : "text-faint"}>{ready ? abilities(b.capabilities).replace(/\.$/, "") : statusWords(b, [host])}</span>,
                c?.detail ? <span className="break-all">{c.detail}</span> : null,
                ready && !sandboxes.length ? "No sandboxes yet" : null,
              ]}
            />
          ) : (
            <p className="text-xs text-muted">
              Can't be used: {c?.detail}
              {c?.hint ? `. ${c.hint}` : null}
            </p>
          )}
          {b?.description ? <p className="mt-0.5 text-xs text-muted">{b.description}</p> : null}
          {b?.reason ? <p className="mt-0.5 text-xs text-muted">{b.reason}</p> : null}
        </div>
      </div>
      {sandboxes.length ? (
        <div className="mt-1 ml-7 divide-y divide-line">
          {sandboxes.map((n) => (
            <SandboxRow key={n.id} node={n} />
          ))}
        </div>
      ) : null}
    </div>
  );
}

// --- sandboxes ---------------------------------------------------------------------------

function SandboxRow({ node }: { node: Node }) {
  const dim = isDim(node);
  const starting = node.status === "provisioning";
  return (
    <Row
      compact
      id={rowId("node", node.id)}
      label={`Sandbox ${node.name}`}
      testId="sandbox-row"
      icon={<IconSandbox size={15} />}
      title={
        <>
          <h4 className={cx("truncate text-sm font-medium", dim ? "text-muted" : "text-fg")}>{node.name}</h4>
          {node.provider_instance && node.provider_instance !== node.name ? <span className="truncate font-mono text-2xs text-faint">{node.provider_instance}</span> : null}
        </>
      }
      state={<NodeState node={node} />}
      menu={<NodeMenu node={node} sandbox />}
    >
      {starting ? (
        <p className="text-xs text-faint">{nodeState(node).warn ? "Its runner never connected. Look at the sandbox's console, or destroy it and make another." : "It connects by itself once it has started."}</p>
      ) : (
        <>
          <NodeFacts node={node} />
          <Agents node={node} />
          <Chats node={node} />
        </>
      )}
    </Row>
  );
}

// --- connected backends -------------------------------------------------------------------

const STATUS_TONE: Record<SandboxBackend["status"], string> = { ok: "text-muted", unreachable: "text-err", misconfigured: "text-warn", route_offline: "text-faint" };

function BackendRow({ group }: { group: BackendGroup }) {
  const { backend: b, sandboxes } = group;
  const { nodes, offline, provision, edit } = usePage();
  const [test, setTest] = useState<BackendTestResult | "busy" | null>(null);
  const route = b.route?.kind === "via_node" ? b.route : null;
  const via = route ? nodes.find((n) => n.id === route.node_id) : undefined;
  const ready = b.status === "ok";
  const runTest = async () => {
    setTest("busy");
    try {
      setTest(await api.testSandboxBackend(b.id));
    } catch (e) {
      setTest({ ok: false, reason: errorMessage(e), capabilities: { containers: false, vms: false } });
    }
  };
  const hub = offline ? NEEDS_HUB : undefined;
  return (
    <Row
      id={rowId("backend", b.id)}
      label={`Backend ${b.name}`}
      testId="backend-row"
      icon={<IconServer size={16} />}
      title={
        <>
          <h3 className={cx("truncate text-base font-semibold", b.status === "route_offline" ? "text-muted" : "text-fg")}>{b.name}</h3>
          {b.name !== backendLabel(b.kind) ? <span className="text-xs text-faint">{backendLabel(b.kind)}</span> : null}
        </>
      }
      state={<span className={cx("whitespace-nowrap", STATUS_TONE[b.status])}>{statusWords(b, nodes)}</span>}
      below={
        sandboxes.length ? (
          <div className="mt-3 divide-y divide-line border-t border-line">
            {sandboxes.map((n) => (
              <SandboxRow key={n.id} node={n} />
            ))}
          </div>
        ) : null
      }
      actions={
        <>
          <Button size="sm" variant="ghost" busy={test === "busy"} disabled={offline} title={hub} onClick={() => void runTest()}>
            Test
          </Button>
          <Button size="sm" variant="ghost" disabled={offline} title={hub} onClick={() => edit(b)}>
            Change
          </Button>
          <Button size="sm" className="md:ml-1" disabled={!ready || offline} title={hub ?? (ready ? undefined : statusWords(b, nodes))} onClick={() => provision(b)}>
            New sandbox
          </Button>
        </>
      }
    >
      <Facts
        items={[
          b.route?.kind === "via_node" ? (
            <span className="inline-flex items-baseline gap-1">
              Through{" "}
              {via ? <Jump to={rowId("node", via.id)}>{via.name}</Jump> : "a computer the Hub no longer knows"}
              <span className="font-mono text-2xs break-all">{b.route.target}</span>
            </span>
          ) : (
            "Direct from the Hub"
          ),
          ready ? abilities(b.capabilities).replace(/\.$/, "") : null,
          ready && !sandboxes.length ? "No sandboxes yet" : null,
        ]}
      />
      {b.reason ? <p className="mt-1 text-xs leading-relaxed text-muted">{b.reason}</p> : null}
      {test && test !== "busy" ? (
        <p role="status" className={cx("mt-1 text-xs", test.ok ? "text-fg" : "text-err")}>
          {test.ok ? `Works. ${abilities(test.capabilities)}` : `Doesn't work: ${test.reason ?? "no reason given"}`}
        </p>
      ) : null}
    </Row>
  );
}

// --- confirmations -----------------------------------------------------------------------

function DrainModal({ node, onClose }: { node: Node; onClose: () => void }) {
  const [busy, setBusy] = useState(false);
  return (
    <Modal
      title={`Drain ${node.name}?`}
      onClose={onClose}
      size="sm"
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button
            variant="primary"
            busy={busy}
            onClick={async () => {
              setBusy(true);
              try {
                handleServerEvent({ type: "node_upserted", node: await api.drainNode(node.id) });
                notify("info", `${node.name} is draining: running chats finish, no new ones start`);
                onClose();
              } catch (e) {
                notify("error", errorMessage(e));
                setBusy(false);
              }
            }}
          >
            Drain
          </Button>
        </>
      }
    >
      <p className="text-sm leading-relaxed text-muted">
        Chats running there finish; no new chats start on it. It stays drained until turnoutd on it starts again.
      </p>
    </Modal>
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
            {sandbox ? "Destroy sandbox" : "Remove computer"}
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
