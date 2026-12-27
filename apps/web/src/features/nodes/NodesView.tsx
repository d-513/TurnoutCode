// Nodes page: clear architectural hierarchy of Standalone Computers -> Built-in Providers -> Sandboxes
// and Connected Sandbox Providers (Incus, Docker/Podman) -> Project Sandboxes, with live configuration
// strips and Hub guest URL visibility.
import { createContext, useContext, useEffect, useMemo, useState, type ReactNode } from "react";
import type { BackendTestResult, Block, HubSettings, Node, NodeLink, Project, SandboxBackend } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { NEEDS_HUB, useHubLink } from "../../api/hub";
import { handleServerEvent, loadGraph, loadNodes, loadProjects, loadSandboxBackends, notify, useApp } from "../../store/app";
import { harnessLabel } from "../../lib/format";
import { href } from "../../lib/router";
import { copyText } from "../../lib/clipboard";
import { useLocalNodeId } from "../../lib/localNode";
import { PageHeader } from "../../components/Layout";
import { AgentLogo } from "../../components/AgentLogo";
import { BranchName } from "../../components/BranchName";
import { Button, cx, EmptyState, ErrorLine, IconButton, Menu, Modal, Skeleton, Spinner, type MenuItem } from "../../components/ui";
import { StatusMark } from "../../components/status";
import {
  IconContainer,
  IconCopy,
  IconCpu,
  IconMonitor,
  IconPause,
  IconPlay,
  IconRefresh,
  IconRoute,
  IconSandbox,
  IconServer,
  IconSettings,
  IconStop,
  IconTrash,
} from "../../components/icons";
import {
  activeSessionsByNode,
  builtinLabel,
  computerRoles,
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
import { NodeConfigModal } from "./NodeConfigModal";
import type { NodeRolesChoice } from "../../lib/join";
import { BackendDialog, abilities } from "./BackendDialog";
import { backendLabel, configSummary, statusWords } from "./backendForm";

type Page = {
  links: Map<string, NodeLink>;
  odd: Set<string>;
  offline: boolean;
  nodes: Node[];
  projects: Map<string, Project>;
  active: Map<string, Block[]>;
  drain: (n: Node) => void;
  destroy: (n: Node) => void;
  startSandbox: (n: Node) => void;
  stopSandbox: (n: Node) => void;
  provision: (b: SandboxBackend) => void;
  edit: (b: SandboxBackend) => void;
  configureNode: (n: Node) => void;
};
const PageCtx = createContext<Page | null>(null);
const usePage = () => useContext(PageCtx)!;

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
  const projects = useApp((s) => s.projects);
  const graphs = useApp((s) => s.graphs);
  const backendsRev = useApp((s) => s.backendsRev);
  const offline = useHubLink().state === "offline";
  const [backends, setBackends] = useState<SandboxBackend[] | null>(null);
  const [hubSettings, setHubSettings] = useState<HubSettings | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [adding, setAdding] = useState<NodeRolesChoice | null>(null);
  const [editing, setEditing] = useState<SandboxBackend | "new" | null>(null);
  const [provisionOn, setProvisionOn] = useState<SandboxBackend | null>(null);
  const [destroying, setDestroying] = useState<Node | null>(null);
  const [draining, setDraining] = useState<Node | null>(null);
  const [configuringNode, setConfiguringNode] = useState<Node | null>(null);

  const reloadBackends = () =>
    loadSandboxBackends().then(setBackends, (e) => setError(errorMessage(e)));

  const refresh = () => {
    setBusy(true);
    setError(null);
    Promise.all([loadNodes(), reloadBackends(), api.getHubSettings().then(setHubSettings).catch(() => {})])
      .catch((e) => setError(errorMessage(e)))
      .finally(() => setBusy(false));
    loadProjects()
      .then((ps) => ps.forEach((p) => void loadGraph(p.id).catch(() => {})))
      .catch(() => {});
  };
  useEffect(refresh, []);
  useEffect(() => {
    if (nodes) void reloadBackends();
  }, [nodes, backendsRev]);

  const all = useMemo(() => nodes ?? [], [nodes]);
  const projectList = useMemo(() => projects ?? [], [projects]);
  const projectMap = useMemo(() => new Map(projectList.map((p) => [p.id, p])), [projectList]);
  const links = useLinks(nodes);
  const local = useLocalNodeId(all);
  const map = useMemo(() => mapNodes(all, backends ?? []), [all, backends]);
  const active = useMemo(() => activeSessionsByNode(Object.values(graphs)), [graphs]);
  const odd = useMemo(() => oddBuilds(all), [all]);

  const startSandbox = async (n: Node) => {
    try {
      handleServerEvent({ type: "node_upserted", node: await api.startNode(n.id) });
      notify("info", `Starting ${n.name}…`);
    } catch (e) {
      notify("error", `Couldn't start ${n.name}: ${errorMessage(e)}`);
    }
  };
  const stopSandbox = async (n: Node) => {
    try {
      handleServerEvent({ type: "node_upserted", node: await api.stopNode(n.id) });
      notify("info", `Stopped ${n.name}`);
    } catch (e) {
      notify("error", `Couldn't stop ${n.name}: ${errorMessage(e)}`);
    }
  };

  const page: Page = {
    links,
    odd,
    offline,
    nodes: all,
    projects: projectMap,
    active,
    drain: setDraining,
    destroy: setDestroying,
    startSandbox: (n) => void startSandbox(n),
    stopSandbox: (n) => void stopSandbox(n),
    provision: setProvisionOn,
    edit: setEditing,
    configureNode: setConfiguringNode,
  };
  const addComputer = () => setAdding({ chats: true, executors: true });
  const hubTitle = offline ? NEEDS_HUB : undefined;

  const onlineComputers = map.computers.filter((c) => c.node.status === "online" || c.node.status === "draining").length;
  const readyProviders = (backends ?? []).filter((b) => b.status === "ok").length;
  const totalProviders = (backends ?? []).length;
  const sandboxNodes = all.filter((n) => n.isolation_tier === "sandboxed");
  const onlineSandboxes = sandboxNodes.filter((n) => n.status === "online").length;

  return (
    <PageCtx.Provider value={page}>
      <PageHeader
        title="Nodes"
        subtitle={summary(all)}
        actions={
          <div className="flex items-center gap-1.5">
            <Button size="sm" variant="ghost" disabled={offline} title={hubTitle} onClick={addComputer}>
              Add computer
            </Button>
            <Button size="sm" disabled={offline} title={hubTitle} onClick={() => setEditing("new")}>
              Connect provider
            </Button>
            <IconButton label="Refresh" tooltip={false} title="Refresh" onClick={refresh} disabled={busy || offline}>
              {busy ? <Spinner /> : <IconRefresh size={15} />}
            </IconButton>
          </div>
        }
      />
      <div className="mx-auto w-full max-w-5xl px-4 py-5 md:px-8 md:py-7">
        <ErrorLine error={error} />
        {nodes === null ? (
          error ? null : (
            <div className="flex flex-col gap-3" aria-busy="true" aria-label="Loading nodes">
              <Skeleton className="h-20 rounded-xl" />
              <Skeleton className="h-36 rounded-xl" />
              <Skeleton className="h-44 rounded-xl" />
            </div>
          )
        ) : (
          <>
            {/* Topology & Configuration Overview Strip */}
            <div
              data-testid="nodes-topology-bar"
              className="mb-8 grid grid-cols-2 divide-y divide-line overflow-hidden rounded-xl border border-line bg-surface/40 sm:grid-cols-4 sm:divide-x sm:divide-y-0"
            >
              <MetricCell
                label="Standalone computers"
                value={`${onlineComputers} / ${map.computers.length}`}
                sub={onlineComputers === map.computers.length ? "All online" : `${map.computers.length - onlineComputers} offline`}
              />
              <MetricCell
                label="Sandbox providers"
                value={`${readyProviders} / ${totalProviders}`}
                sub="Incus, Docker/Podman, MicroVMs"
              />
              <MetricCell
                label="Project sandboxes"
                value={String(sandboxNodes.length)}
                sub={sandboxNodes.length ? `${onlineSandboxes} online` : "Auto-created per project"}
              />
              <div className="flex flex-col justify-between px-3.5 py-2.5">
                <div className="flex items-center justify-between gap-2">
                  <span className="text-2xs font-medium tracking-wide text-faint uppercase">Sandbox Hub URL</span>
                  <a
                    href="#/settings/hub?at=hub.guest_url"
                    className="text-2xs text-muted underline decoration-line-strong underline-offset-2 hover:text-fg"
                  >
                    Configure
                  </a>
                </div>
                <p
                  className={cx(
                    "mt-1 truncate font-mono text-xs",
                    hubSettings?.hub_guest_url ? "text-fg" : "text-muted",
                  )}
                  title={hubSettings?.hub_guest_url ?? "Inherits TURNOUT_HUB_GUEST_URL or Hub listen address"}
                >
                  {hubSettings?.hub_guest_url ?? "Default (Hub address)"}
                </p>
              </div>
            </div>

            {/* Section 1: Connected Sandbox Providers (Incus, Docker / Podman) */}
            <Section
              title="Sandbox providers"
              description="Incus (Fedora bootc VMs & containers) and Docker / Podman servers driven by the Hub. Each project gets its own sandbox automatically when selected."
              action={
                map.connected.length ? (
                  <Button size="sm" disabled={offline} title={hubTitle} onClick={() => setEditing("new")}>
                    Connect provider
                  </Button>
                ) : null
              }
            >
              {backends === null ? (
                <Skeleton className="h-24 rounded-xl" />
              ) : map.connected.length ? (
                <div className="flex flex-col gap-3">
                  {map.connected.map((g) => (
                    <ConnectedProviderCard key={g.backend.id} group={g} />
                  ))}
                </div>
              ) : (
                <EmptyState
                  title="No connected providers"
                  description="Connect Incus (for Fedora bootc VMs and containers) or a Docker / Podman daemon. Built-in local Docker/Podman and Firecracker run under your computers below."
                  action={
                    <Button size="sm" variant="primary" disabled={offline} title={hubTitle} onClick={() => setEditing("new")}>
                      Connect Incus or Docker / Podman
                    </Button>
                  }
                />
              )}
            </Section>

            {/* Section 2: Standalone Computers (+ nested Built-in Providers -> Sandboxes) */}
            <Section
              title="Computers"
              description="Standalone machines running turnoutd. Built-in sandbox runtimes (local Docker / Podman, Firecracker MicroVMs) and their sandboxes nest under their host computer."
              action={
                map.computers.length ? (
                  <Button size="sm" disabled={offline} title={hubTitle} onClick={addComputer}>
                    Add computer
                  </Button>
                ) : null
              }
            >
              {map.computers.length ? (
                <div className="flex flex-col gap-3">
                  {map.computers.map((c) => (
                    <ComputerCard key={c.node.id} computer={c} local={c.node.id === local} />
                  ))}
                </div>
              ) : (
                <EmptyState
                  title="No computers yet"
                  description="Chats can run directly on your computers or inside sandboxes. Start Turnout on this computer or add another one with a single command."
                  action={
                    <Button size="sm" variant="primary" disabled={offline} title={hubTitle} onClick={addComputer}>
                      Add a computer
                    </Button>
                  }
                />
              )}
            </Section>

            {map.orphans.length ? (
              <Section title="Unlinked sandboxes" description="The provider that made them is no longer configured on this Hub. Destroy them when no longer needed.">
                <div className="overflow-hidden rounded-xl border border-line bg-bg divide-y divide-line px-4">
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
          onSaved={() => void reloadBackends()}
        />
      ) : null}
      {provisionOn ? <ProvisionModal backend={provisionOn} projects={projectList} onClose={() => setProvisionOn(null)} /> : null}
      {destroying ? <DestroyModal node={destroying} onClose={() => setDestroying(null)} /> : null}
      {draining ? <DrainModal node={draining} onClose={() => setDraining(null)} /> : null}
      {configuringNode ? <NodeConfigModal node={configuringNode} onClose={() => setConfiguringNode(null)} /> : null}
    </PageCtx.Provider>
  );
}

function MetricCell({ label, value, sub }: { label: string; value: string; sub: string }) {
  return (
    <div className="px-3.5 py-2.5">
      <span className="text-2xs font-medium tracking-wide text-faint uppercase">{label}</span>
      <p className="mt-0.5 text-base font-semibold tabular-nums text-fg">{value}</p>
      <p className="truncate text-2xs text-muted">{sub}</p>
    </div>
  );
}

function Section({ title, description, action, children }: { title: string; description: string; action?: ReactNode; children: ReactNode }) {
  return (
    <section aria-label={title} className="mb-10 last:mb-0">
      <div className="flex flex-col items-start gap-x-4 gap-y-2 md:flex-row md:items-end md:justify-between">
        <div className="min-w-0">
          <h2 className="text-base font-semibold text-fg">{title}</h2>
          <p className="mt-0.5 max-w-prose text-xs leading-relaxed text-pretty text-muted">{description}</p>
        </div>
        {action ? <div className="shrink-0">{action}</div> : null}
      </div>
      <div className="mt-3.5">{children}</div>
    </section>
  );
}

function Jump({ to, children }: { to: string; children: ReactNode }) {
  return (
    <button
      type="button"
      onClick={() => {
        const el = document.getElementById(to);
        el?.scrollIntoView?.({ block: "center", behavior: "smooth" });
        el?.focus({ preventScroll: true });
      }}
      className="rounded-sm text-left text-fg underline decoration-line-strong underline-offset-2 hover:decoration-fg pointer-coarse:min-h-11"
    >
      {children}
    </button>
  );
}

const rowId = (kind: "node" | "backend", id: string) => `${kind}-${id.replace(/[^\w-]/g, "_")}`;
const isDim = (n: Node) => n.status === "offline" || n.status === "destroying";
const providerIcon = (kind: string, size = 15) =>
  kind === "firecracker" || kind === "tart" ? <IconCpu size={size} /> : kind === "oci" ? <IconContainer size={size} /> : <IconServer size={size} />;

function Badge({ children, tone = "neutral", mono }: { children: ReactNode; tone?: "neutral" | "ok" | "warn" | "err" | "ink"; mono?: boolean }) {
  return (
    <span
      className={cx(
        "inline-flex items-center rounded-md px-1.5 py-0.5 text-2xs font-medium whitespace-nowrap",
        mono && "font-mono",
        tone === "neutral" && "bg-fg/[0.06] text-muted",
        tone === "ink" && "bg-fg text-bg",
        tone === "ok" && "bg-ok/12 text-ok",
        tone === "warn" && "bg-warn/12 text-warn",
        tone === "err" && "bg-err/12 text-err",
      )}
    >
      {children}
    </span>
  );
}

function ConfigStrip({ items }: { items: { label: string; value: string; mono?: boolean }[] }) {
  if (!items.length) return null;
  return (
    <dl className="flex flex-wrap items-center gap-x-4 gap-y-1 text-xs">
      {items.map((item) => (
        <div key={item.label} className="inline-flex items-baseline gap-1.5">
          <dt className="text-2xs text-faint">{item.label}</dt>
          <dd className={cx("text-xs text-fg", item.mono && "font-mono text-2xs")}>{item.value}</dd>
        </div>
      ))}
    </dl>
  );
}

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

function NodeState({ node }: { node: Node }) {
  const s = nodeState(node);
  return (
    <span
      className={cx(
        "inline-flex items-center gap-1.5 text-xs font-medium whitespace-nowrap",
        s.warn ? "text-warn" : node.status === "online" ? "text-ok" : "text-faint",
      )}
      title={new Date(node.last_seen_at).toLocaleString()}
    >
      {s.busy ? <Spinner /> : null}
      {s.text}
    </span>
  );
}

function NodeFacts({ node, extra = [], className }: { node: Node; extra?: ReactNode[]; className?: string }) {
  const { links, odd } = usePage();
  const r = node.capabilities.runner;
  const link = node.status !== "offline" ? links.get(node.id) : undefined;
  const words = link ? linkWords(link) : null;
  const build = node.capabilities.build;
  return (
    <Facts
      className={className}
      items={[
        ...extra,
        r ? `${osName(r.os)} ${r.arch}` : null,
        r?.gui ? <span title="Has a virtual screen agents can open apps on">Virtual screen</span> : null,
        words ? <span title={words.title}>{words.text}</span> : null,
        build ? (
          odd.has(node.id) ? (
            <span className="text-warn" title={`Built from ${build}, unlike most nodes: restart it with the same build as the Hub`}>
              Build {shortBuild(build)} (mismatch)
            </span>
          ) : (
            <span title={build} className="font-mono text-2xs">
              {shortBuild(build)}
            </span>
          )
        ) : null,
      ]}
    />
  );
}

const osName = (os: string) => ({ linux: "Linux", macos: "macOS", windows: "Windows", freebsd: "FreeBSD" })[os] ?? os;

function Agents({ node }: { node: Node }) {
  const r = node.capabilities.runner;
  if (!r) return null;
  const dim = isDim(node);
  if (!r.harnesses.length) return <p className="mt-1.5 text-xs text-warn">Runs chats, but no agents are installed</p>;
  return (
    <ul aria-label="Agents" className={cx("mt-2 flex flex-wrap items-center gap-x-3.5 gap-y-1 text-xs", dim ? "text-faint" : "text-muted")}>
      {r.harnesses.map((h) => (
        <li key={h} className="inline-flex items-center gap-1.5">
          <AgentLogo agent={h} size={13} mono />
          {harnessLabel(h)}
        </li>
      ))}
    </ul>
  );
}

function Chats({ node }: { node: Node }) {
  const chats = usePage().active.get(node.id) ?? [];
  if (!chats.length) return null;
  return (
    <ul className="mt-2 rounded-lg border border-line/70 bg-bg/70 px-2 py-1" aria-label={`Running chats on ${node.name}`}>
      {chats.map((b) => (
        <li key={b.id}>
          <a href={href({ name: "block", blockId: b.id, tab: "session" })} className="flex h-7 items-center gap-2 rounded-md px-1.5 text-xs hover:bg-fg/[0.05]">
            <StatusMark status={b.status} />
            <span className="min-w-0 truncate text-fg">{b.title}</span>
            <BranchName name={b.branch} className="ml-auto hidden max-w-[40%] text-2xs text-faint sm:inline-flex" />
          </a>
        </li>
      ))}
    </ul>
  );
}

function NodeMenu({ node, sandbox }: { node: Node; sandbox?: boolean }) {
  const { offline, drain, destroy, startSandbox, stopSandbox, configureNode } = usePage();
  const items: MenuItem[] = [];
  if (node.status === "online" || node.status === "draining") {
    items.push({
      label: "Configure node.toml…",
      icon: <IconSettings size={14} />,
      onSelect: () => configureNode(node),
      disabled: offline,
    });
  }
  if (sandbox && node.provider_instance) {
    if (node.status === "offline") {
      items.push({ label: "Start sandbox", icon: <IconPlay size={14} />, onSelect: () => startSandbox(node), disabled: offline });
    } else if (node.status === "online") {
      items.push({ label: "Stop sandbox", icon: <IconStop size={14} />, onSelect: () => stopSandbox(node), disabled: offline });
    }
  }
  if (node.capabilities.runner && node.status === "online") {
    items.push({ label: "Drain…", icon: <IconPause size={14} />, onSelect: () => drain(node), disabled: offline });
  }
  items.push({ label: "Copy node ID", icon: <IconCopy size={14} />, onSelect: () => void copyText(node.id) });
  if (node.status !== "destroying" && (sandbox || node.status === "offline")) {
    items.push("separator", {
      label: sandbox ? "Destroy sandbox…" : "Remove…",
      icon: <IconTrash size={14} />,
      danger: true,
      disabled: offline,
      onSelect: () => destroy(node),
    });
  }
  return <Menu label={`Actions for ${node.name}`} items={items} />;
}

// --- Connected Sandbox Providers (Incus, Docker / Podman) --------------------------------

const STATUS_TONE: Record<SandboxBackend["status"], "ok" | "err" | "warn" | "neutral"> = {
  ok: "ok",
  unreachable: "err",
  misconfigured: "warn",
  route_offline: "neutral",
};

function ConnectedProviderCard({ group }: { group: BackendGroup }) {
  const { backend: b, sandboxes } = group;
  const { nodes, offline, provision, edit } = usePage();
  const [test, setTest] = useState<BackendTestResult | "busy" | null>(null);
  const route = b.route?.kind === "via_node" ? b.route : null;
  const via = route ? nodes.find((n) => n.id === route.node_id) : undefined;
  const ready = b.status === "ok";
  const cfg = configSummary(b);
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
    <article
      id={rowId("backend", b.id)}
      tabIndex={-1}
      aria-label={`Backend ${b.name}`}
      data-testid="backend-row"
      className="overflow-hidden rounded-xl border border-line bg-surface/35 outline-none focus-visible:border-fg/40"
    >
      {/* Header */}
      <div className="flex flex-wrap items-start justify-between gap-3 px-4 py-3.5">
        <div className="flex min-w-0 items-start gap-3">
          <span className="mt-0.5 flex h-8 w-8 shrink-0 items-center justify-center rounded-lg border border-line bg-bg text-muted">
            {providerIcon(b.kind, 16)}
          </span>
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-2">
              <h3 className={cx("truncate text-sm font-semibold", b.status === "route_offline" ? "text-muted" : "text-fg")}>{b.name}</h3>
              <Badge>{backendLabel(b.kind)}</Badge>
              <Badge tone={STATUS_TONE[b.status]}>{statusWords(b, nodes)}</Badge>
              {ready ? <Badge>{abilities(b.capabilities)}</Badge> : null}
            </div>
            <Facts
              className="mt-1"
              items={[
                b.route?.kind === "via_node" ? (
                  <span className="inline-flex items-baseline gap-1">
                    Via {via ? <Jump to={rowId("node", via.id)}>{via.name}</Jump> : "unknown computer"}{" "}
                    <span className="font-mono text-2xs break-all text-muted">{b.route.target}</span>
                  </span>
                ) : (
                  "Direct from Hub"
                ),
                <span>
                  {sandboxes.length} {sandboxes.length === 1 ? "sandbox" : "sandboxes"}
                </span>,
              ]}
            />
          </div>
        </div>
        <div className="flex shrink-0 flex-wrap items-center gap-1.5">
          <Button size="sm" variant="ghost" busy={test === "busy"} disabled={offline} title={hub} onClick={() => void runTest()}>
            Test
          </Button>
          <Button size="sm" variant="ghost" disabled={offline} title={hub} onClick={() => edit(b)}>
            <IconSettings size={13} className="mr-1" />
            Configure
          </Button>
          <Button size="sm" disabled={!ready || offline} title={hub ?? (ready ? undefined : statusWords(b, nodes))} onClick={() => provision(b)}>
            New sandbox
          </Button>
        </div>
      </div>

      {/* Configuration Strip */}
      <div className="border-t border-line/70 bg-bg/50 px-4 py-2">
        <ConfigStrip items={cfg} />
        {b.reason ? <p className="mt-1 text-xs leading-relaxed text-warn">{b.reason}</p> : null}
        {test && test !== "busy" ? (
          <p role="status" className={cx("mt-1 text-xs", test.ok ? "text-ok" : "text-err")}>
            {test.ok ? `Connection OK · ${abilities(test.capabilities)}` : `Connection failed: ${test.reason ?? "no reason given"}`}
          </p>
        ) : null}
      </div>

      {/* Nested Project Sandboxes */}
      {sandboxes.length ? (
        <div className="border-t border-line bg-bg px-4 py-2">
          <div className="border-l-2 border-line-strong/40 pl-3.5 divide-y divide-line/70">
            {sandboxes.map((n) => (
              <SandboxRow key={n.id} node={n} />
            ))}
          </div>
        </div>
      ) : null}
    </article>
  );
}

// --- Standalone Computers (+ Nested Built-in Providers -> Sandboxes) ---------------------

function ComputerCard({ computer, local }: { computer: Computer; local: boolean }) {
  const { node, builtins, routes } = computer;
  const dim = isDim(node);
  const roles = computerRoles(computer);

  return (
    <article
      id={rowId("node", node.id)}
      tabIndex={-1}
      aria-label={`Computer ${node.name}`}
      data-testid="computer-row"
      className="overflow-hidden rounded-xl border border-line bg-surface/35 outline-none focus-visible:border-fg/40"
    >
      <div className="px-4 py-3.5">
        <div className="flex items-start justify-between gap-3">
          <div className="flex min-w-0 items-start gap-3">
            <span className="mt-0.5 flex h-8 w-8 shrink-0 items-center justify-center rounded-lg border border-line bg-bg text-muted">
              <IconMonitor size={16} />
            </span>
            <div className="min-w-0">
              <div className="flex flex-wrap items-center gap-2">
                <h3 className={cx("truncate text-sm font-semibold", dim ? "text-muted" : "text-fg")}>{node.name}</h3>
                {local ? <Badge tone="ink">This computer</Badge> : null}
                {roles.map((r) => (
                  <Badge key={r}>{r}</Badge>
                ))}
              </div>
              <NodeFacts node={node} className="mt-1" />
            </div>
          </div>
          <div className="flex shrink-0 items-center gap-2">
            <NodeState node={node} />
            <NodeMenu node={node} />
          </div>
        </div>

        <div className="pl-11">
          <Agents node={node} />
          {routes.length ? (
            <p className="mt-2 flex items-center gap-1.5 text-xs text-muted">
              <IconRoute size={13} className="shrink-0 text-faint" />
              <span>
                Routes API traffic for{" "}
                {routes.map((b, i) => (
                  <span key={b.id}>
                    {i ? ", " : null}
                    <Jump to={rowId("backend", b.id)}>{b.name}</Jump>
                  </span>
                ))}
              </span>
            </p>
          ) : null}
          {!roles.length ? <p className="mt-2 text-xs text-muted">Runs no chats, hosts no sandboxes, and forwards no APIs.</p> : null}
          <Chats node={node} />
        </div>
      </div>

      {/* Tree-indented Built-in Sandbox Providers */}
      {builtins.length ? (
        <div className="border-t border-line bg-bg px-4 py-3">
          <p className="mb-2 text-2xs font-medium tracking-wide text-faint uppercase">Built-in sandbox runtimes on {node.name}</p>
          <div className="flex flex-col gap-2.5 border-l-2 border-line-strong/40 pl-3.5">
            {builtins.map((b) => (
              <BuiltinRow key={b.kind} builtin={b} host={node} />
            ))}
          </div>
        </div>
      ) : null}
    </article>
  );
}

function BuiltinRow({ builtin, host }: { builtin: Builtin; host: Node }) {
  const { offline, provision, edit } = usePage();
  const { backend: b, capability: c, sandboxes } = builtin;
  const label = builtinLabel(builtin.kind);
  const ready = b?.status === "ok";
  const cfg = b ? configSummary(b) : [];

  return (
    <div
      data-testid="builtin"
      aria-label={`Built-in ${label} on ${host.name}`}
      role="group"
      className="rounded-lg border border-line/80 bg-surface/25 px-3 py-2.5"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          <span className="text-faint">{providerIcon(builtin.kind, 14)}</span>
          <span className={cx("text-xs font-semibold", b ? "text-fg" : "text-muted")}>{label}</span>
          {b ? (
            <Badge tone={STATUS_TONE[b.status]}>{ready ? abilities(b.capabilities) : statusWords(b, [host])}</Badge>
          ) : (
            <Badge>Unavailable</Badge>
          )}
        </div>
        {b ? (
          <div className="flex items-center gap-1">
            <Button size="sm" variant="ghost" disabled={offline} title={offline ? NEEDS_HUB : undefined} onClick={() => edit(b)}>
              Configure
            </Button>
            <Button
              size="sm"
              disabled={!ready || offline}
              title={offline ? NEEDS_HUB : ready ? undefined : statusWords(b, [host])}
              onClick={() => provision(b)}
            >
              New sandbox
            </Button>
          </div>
        ) : null}
      </div>

      <div className="mt-1.5 flex flex-col gap-1">
        {c?.detail ? (
          <p className="text-xs text-muted break-all">
            {b ? c.detail : `Not ready: ${c.detail}${c.hint ? `. ${c.hint}` : ""}`}
          </p>
        ) : null}
        {b && cfg.length ? <ConfigStrip items={cfg} /> : null}
        {b?.reason && !ready ? <p className="text-xs text-warn">{b.reason}</p> : null}
      </div>

      {sandboxes.length ? (
        <div className="mt-2.5 border-l-2 border-line pl-3 divide-y divide-line/70">
          {sandboxes.map((n) => (
            <SandboxRow key={n.id} node={n} />
          ))}
        </div>
      ) : null}
    </div>
  );
}

// --- Sandbox Leaf Row --------------------------------------------------------------------

function SandboxRow({ node }: { node: Node }) {
  const { projects } = usePage();
  const dim = isDim(node);
  const starting = node.status === "provisioning";
  const project = node.project_id ? projects.get(node.project_id) : undefined;

  return (
    <article
      id={rowId("node", node.id)}
      tabIndex={-1}
      aria-label={`Sandbox ${node.name}`}
      data-testid="sandbox-row"
      className="py-2.5 first:pt-1.5 last:pb-1.5 outline-none focus-visible:bg-fg/[0.04]"
    >
      <div className="flex items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          <IconSandbox size={14} className="shrink-0 text-faint" />
          <h4 className={cx("truncate text-xs font-semibold", dim ? "text-muted" : "text-fg")}>{node.name}</h4>
          {project ? <Badge tone="ink">{project.name}</Badge> : <Badge>Shared</Badge>}
          {node.provider_instance && node.provider_instance !== node.name ? (
            <span className="hidden truncate font-mono text-2xs text-faint sm:inline">{node.provider_instance}</span>
          ) : null}
        </div>
        <div className="flex shrink-0 items-center gap-2">
          <NodeState node={node} />
          <NodeMenu node={node} sandbox />
        </div>
      </div>

      <div className="mt-1 pl-5.5">
        {starting ? (
          <p className="text-xs text-faint">
            {nodeState(node).warn
              ? "Its runner never connected. Check the sandbox's console or Hub URL, or destroy and recreate it."
              : "Bootstrapping turnoutd — connects automatically once ready."}
          </p>
        ) : (
          <>
            <NodeFacts node={node} />
            <Agents node={node} />
            <Chats node={node} />
          </>
        )}
      </div>
    </article>
  );
}

// --- Confirmations -----------------------------------------------------------------------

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
