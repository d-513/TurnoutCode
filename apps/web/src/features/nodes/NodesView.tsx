// Nodes page, split by role: runners (where chats run) and sandbox providers with their
// sandboxes inside. A computer doing both is listed in both, each time for that role only.
import { useEffect, useMemo, useState, type ReactNode } from "react";
import type { Block, HarnessKind, Node } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { handleServerEvent, loadGraph, loadNodes, loadProjects, notify, useApp } from "../../store/app";
import { harnessLabel, KIND_LABEL, relativeTime } from "../../lib/format";
import { href } from "../../lib/router";
import { PageHeader } from "../../components/Layout";
import { AgentLogo } from "../../components/AgentLogo";
import { Badge, Button, cx, EmptyState, ErrorLine, IconButton, Modal, Skeleton } from "../../components/ui";
import { NodeStatusBadge, StatusDot } from "../../components/status";
import { IconChevron, IconCpu, IconMonitor, IconPause, IconPlus, IconRefresh, IconServer, IconTrash } from "../../components/icons";
import { activeSessionsByNode, groupNodes } from "./nodeTree";
import { JoinTokenModal, PROVIDER_LABEL, ProvisionModal } from "./NodeModals";

/** Harness → the CLI binary people know it by. */
const AGENT_CLI: Record<HarnessKind, string> = {
  claude_code: "claude",
  codex: "codex",
  gemini: "gemini",
  ollama: "ollama",
  llama_cpp: "llama.cpp",
  lm_studio: "lms",
  antigravity: "agy",
};

type Roles = { chats: boolean; sandboxes: boolean };

export function NodesView() {
  const nodes = useApp((s) => s.nodes);
  const graphs = useApp((s) => s.graphs);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [adding, setAdding] = useState<Roles | null>(null);
  const [provisionOn, setProvisionOn] = useState<Node | null>(null);
  const [destroying, setDestroying] = useState<Node | null>(null);

  const refresh = () => {
    setBusy(true);
    setError(null);
    loadNodes()
      .catch((e) => setError(errorMessage(e)))
      .finally(() => setBusy(false));
    // Running chats are derived from branch graphs (lease holders).
    loadProjects()
      .then((ps) => ps.forEach((p) => void loadGraph(p.id).catch(() => {})))
      .catch(() => {});
  };
  useEffect(refresh, []);

  const { runners, providers, orphans } = useMemo(() => groupNodes(nodes ?? []), [nodes]);
  const active = useMemo(() => activeSessionsByNode(Object.values(graphs)), [graphs]);
  const online = nodes?.filter((n) => n.status === "online").length ?? 0;
  const isProvider = (n: Node) => providers.some((p) => p.node.id === n.id);
  const couldProvide = runners.filter((n) => n.status === "online" && !isProvider(n));

  const sandbox = (n: Node) => <RunnerCard key={n.id} node={n} sandbox chats={active.get(n.id) ?? []} onDestroy={() => setDestroying(n)} />;

  return (
    <>
      <PageHeader
        title="Nodes"
        subtitle={nodes?.length ? `${online} of ${nodes.length} online` : undefined}
        actions={
          <>
            <IconButton label="Refresh" tooltip={false} title="Refresh" onClick={refresh} disabled={busy}>
              <IconRefresh size={15} className={busy ? "animate-spin" : undefined} />
            </IconButton>
            <Button size="sm" variant="primary" icon={<IconPlus size={13} />} onClick={() => setAdding({ chats: true, sandboxes: false })}>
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
                <div className="flex flex-col gap-3">
                  {runners.map((n) => (
                    <RunnerCard
                      key={n.id}
                      node={n}
                      alsoProvider={isProvider(n)}
                      chats={active.get(n.id) ?? []}
                      onDestroy={n.status === "offline" ? () => setDestroying(n) : undefined}
                    />
                  ))}
                </div>
              ) : (
                <EmptyState
                  compact
                  icon={<IconMonitor size={18} />}
                  title="No runners"
                  description={
                    providers.some((p) => p.sandboxes.length) || orphans.length
                      ? "Chats run only in the sandboxes below. Add a runner to also run them directly on a computer."
                      : "Chats need somewhere to run. The Turnout desktop app makes its own computer a runner; on any other, run one command."
                  }
                  action={
                    <Button size="sm" onClick={() => setAdding({ chats: true, sandboxes: false })}>
                      Add runner
                    </Button>
                  }
                />
              )}
            </Section>

            <Section
              title="Sandbox providers"
              description="Computers that launch sandboxes: containers and VMs with a runner inside, kept apart from your own files."
            >
              {providers.length ? (
                <div className="flex flex-col gap-3">
                  {providers.map((p) => (
                    <ProviderCard
                      key={p.node.id}
                      node={p.node}
                      count={p.sandboxes.length}
                      alsoRunner={runners.includes(p.node)}
                      onProvision={() => setProvisionOn(p.node)}
                      onRemove={p.node.status === "offline" && !runners.includes(p.node) ? () => setDestroying(p.node) : undefined}
                    >
                      {p.sandboxes.map(sandbox)}
                    </ProviderCard>
                  ))}
                </div>
              ) : (
                <EmptyState
                  compact
                  icon={<IconServer size={18} />}
                  title="No sandbox providers"
                  description="Optional. With one, agents can work in a sandbox and do anything there without touching your files. The computer needs Incus (the easiest), Proxmox or Firecracker."
                  action={
                    <Button size="sm" onClick={() => setAdding({ chats: false, sandboxes: true })}>
                      Add provider
                    </Button>
                  }
                />
              )}
              {couldProvide.length ? (
                <p className="mt-3 flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-faint">
                  Already connected, but not a provider:
                  {couldProvide.map((n) => (
                    <TextButton key={n.id} onClick={() => setProvisionOn(n)}>
                      What is missing on {n.name}?
                    </TextButton>
                  ))}
                </p>
              ) : null}
            </Section>

            {orphans.length ? (
              <Section title="Sandboxes without a provider" description="The computer that launched them is no longer connected to this Hub.">
                <div className="flex flex-col gap-3">{orphans.map(sandbox)}</div>
              </Section>
            ) : null}
          </>
        )}
      </div>

      {adding ? <JoinTokenModal roles={adding} onClose={() => setAdding(null)} /> : null}
      {provisionOn ? <ProvisionModal host={provisionOn} onClose={() => setProvisionOn(null)} /> : null}
      {destroying ? <DestroyModal node={destroying} onClose={() => setDestroying(null)} /> : null}
    </>
  );
}

function Section({ title, description, children }: { title: string; description: string; children: ReactNode }) {
  return (
    <section aria-label={title} className="mb-10 last:mb-0">
      <h2 className="text-base font-semibold text-fg">{title}</h2>
      <p className="mt-0.5 mb-3.5 max-w-2xl text-sm text-pretty text-muted">{description}</p>
      {children}
    </section>
  );
}

function TextButton({ onClick, children }: { onClick: () => void; children: ReactNode }) {
  return (
    <button type="button" onClick={onClick} className="rounded-sm text-left text-muted underline decoration-line-strong underline-offset-2 hover:text-fg">
      {children}
    </button>
  );
}

// --- cards --------------------------------------------------------------------------------

type Role = "runner" | "provider";
const cardId = (role: Role, n: Node) => `${role}-${n.id}`;

/** Moves to the card of the same computer in the other section. */
function jump(role: Role, n: Node) {
  const el = document.getElementById(cardId(role, n));
  el?.scrollIntoView?.({ block: "center", behavior: "smooth" });
  el?.focus({ preventScroll: true });
}

const isDim = (n: Node) => n.status === "offline" || n.status === "destroying";

function CardHeader({ node, icon, tags, meta, title }: { node: Node; icon: ReactNode; tags?: ReactNode; meta: ReactNode; title?: string }) {
  const live = node.status === "online" || node.status === "draining";
  return (
    <header className="flex flex-wrap items-center gap-x-3 gap-y-2 px-4 py-3">
      <span className="inline-flex size-7 shrink-0 items-center justify-center rounded-md bg-raised text-muted ring-1 ring-inset ring-line">
        {icon}
      </span>
      <div className={cx("min-w-0 flex-1", isDim(node) && "opacity-70")}>
        <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
          <h3 className="truncate text-sm font-semibold text-fg">{node.name}</h3>
          {tags}
        </div>
        <p className="mt-0.5 flex flex-wrap items-center gap-x-3 text-xs text-faint" title={title}>
          {meta}
        </p>
      </div>
      <div className="flex shrink-0 items-center gap-2">
        {node.status === "provisioning" ? null : (
          <span className="hidden text-2xs text-faint sm:inline" title={new Date(node.last_seen_at).toLocaleString()}>
            {live ? "Seen" : "Last seen"} {relativeTime(node.last_seen_at)}
          </span>
        )}
        <NodeStatusBadge status={node.status} />
      </div>
    </header>
  );
}

const cardCls = (dim: boolean) =>
  cx("overflow-hidden rounded-xl border shadow-card outline-none transition-colors focus-visible:border-line-strong", dim ? "border-line-soft bg-surface/60" : "border-line bg-surface");

/** A place where chats run: a computer itself, or a sandbox. */
function RunnerCard({ node, chats, sandbox, alsoProvider, onDestroy }: { node: Node; chats: Block[]; sandbox?: boolean; alsoProvider?: boolean; onDestroy?: () => void }) {
  const r = node.capabilities.runner;
  const tech = [node.endpoint_id ? `Endpoint ${node.endpoint_id}` : null, r?.git_version ? `git ${r.git_version}` : null].filter(Boolean).join(", ");
  const canDestroy = !!onDestroy && node.status !== "destroying";
  return (
    <article id={cardId("runner", node)} tabIndex={-1} data-testid="runner-card" aria-label={`Runner ${node.name}`} className={cardCls(isDim(node))}>
      <CardHeader
        node={node}
        icon={sandbox ? <IconCpu size={15} /> : <IconMonitor size={15} />}
        tags={sandbox ? <Badge size="xs" tone="merge">Sandbox</Badge> : null}
        title={tech || undefined}
        meta={
          <>
            <span>{r ? `${r.os} ${r.arch}` : node.status === "provisioning" ? "Starting; it connects by itself when ready" : "No runner has connected from it"}</span>
            {sandbox && node.provider_instance ? (
              <span className="min-w-0 truncate font-mono text-2xs">{node.provider_instance}</span>
            ) : null}
            {alsoProvider ? (
              <TextButton onClick={() => jump("provider", node)}>Also launches sandboxes</TextButton>
            ) : null}
          </>
        }
      />
      {r ? (
        <div className={cx("flex flex-wrap items-center gap-1.5 border-t border-line px-4 py-2.5 text-xs", isDim(node) && "opacity-70")}>
          <span className="mr-1 text-faint">Agents</span>
          {r.harnesses.length ? (
            r.harnesses.map((h) => (
              <Pill key={h} title={harnessLabel(h)}>
                <AgentLogo agent={h} size={11} className="mr-1.5" />
                {AGENT_CLI[h] ?? h}
              </Pill>
            ))
          ) : (
            <span className="text-warn">None installed</span>
          )}
          {r.gui ? (
            <Badge size="xs" tone="info" title="Has a virtual screen agents can open apps on">
              <IconMonitor size={10} />
              GUI
            </Badge>
          ) : null}
        </div>
      ) : null}

      {chats.length ? (
        <ul className="border-t border-line py-1" aria-label={`Running chats on ${node.name}`}>
          {chats.map((b) => (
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
      ) : null}

      {r || canDestroy ? (
        <footer className="flex min-h-11 flex-wrap items-center gap-1.5 border-t border-line bg-bg/30 py-2 pr-3 pl-4">
          <span className="mr-auto text-xs text-faint tabular-nums">
            {r ? (chats.length ? `${chats.length} running chat${chats.length === 1 ? "" : "s"}` : "No running chats") : null}
          </span>
          {r && node.status === "online" ? <DrainButton node={node} /> : null}
          {canDestroy ? (
            <Button size="sm" variant="ghost" className="text-err hover:bg-err/10 hover:text-err" icon={<IconTrash size={13} />} onClick={onDestroy}>
              {node.parent_node_id ? "Destroy" : "Remove"}
            </Button>
          ) : null}
        </footer>
      ) : null}
    </article>
  );
}

/** A computer that launches sandboxes, with its sandboxes inside. */
function ProviderCard({ node, count, alsoRunner, onProvision, onRemove, children }: { node: Node; count: number; alsoRunner: boolean; onProvision: () => void; onRemove?: () => void; children: ReactNode }) {
  const kinds = node.capabilities.providers;
  const online = node.status === "online";
  return (
    <article id={cardId("provider", node)} tabIndex={-1} data-testid="provider-card" aria-label={`Provider ${node.name}`} className={cardCls(isDim(node))}>
      <CardHeader
        node={node}
        icon={<IconServer size={15} />}
        tags={kinds.map((p) => (
          <Badge key={p.kind} size="xs" tone="accent" title={p.detail ?? undefined}>
            {PROVIDER_LABEL[p.kind]}
          </Badge>
        ))}
        meta={
          alsoRunner ? (
            <TextButton onClick={() => jump("runner", node)}>Also runs chats directly</TextButton>
          ) : (
            <span>Runs no chats itself, only in its sandboxes</span>
          )
        }
      />
      <div className="border-t border-line bg-bg/40 p-3">
        {kinds.length ? (
          <div className="flex min-h-7 items-center justify-between gap-2 pl-1">
            <span className="text-xs text-faint tabular-nums">{count ? `${count} sandbox${count === 1 ? "" : "es"}` : "No sandboxes yet"}</span>
            {isDim(node) ? null : (
              <Button
                size="sm"
                icon={<IconPlus size={13} />}
                disabled={!online}
                title={online ? undefined : "Draining: no new sandboxes until this node reconnects"}
                onClick={onProvision}
              >
                New sandbox
              </Button>
            )}
          </div>
        ) : online ? (
          <p className="px-1 text-xs leading-relaxed text-warn">
            Can't launch sandboxes: no usable Incus, Proxmox or Firecracker was found. <TextButton onClick={onProvision}>What is missing?</TextButton>
          </p>
        ) : (
          <p className="px-1 text-xs text-faint">Nothing to launch sandboxes with was found when it last connected.</p>
        )}
        {count ? <div className="mt-2.5 flex flex-col gap-2.5">{children}</div> : null}
      </div>
      {onRemove ? (
        <footer className="flex min-h-11 items-center justify-end border-t border-line bg-bg/30 py-2 pr-3 pl-4">
          <Button size="sm" variant="ghost" className="text-err hover:bg-err/10 hover:text-err" icon={<IconTrash size={13} />} onClick={onRemove}>
            Remove
          </Button>
        </footer>
      ) : null}
    </article>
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

/** Destroys a sandbox, or forgets a computer that is gone. */
function DestroyModal({ node, onClose }: { node: Node; onClose: () => void }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const sandbox = !!node.parent_node_id;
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
            {sandbox ? "Destroy sandbox" : "Remove node"}
          </Button>
        </>
      }
    >
      <ErrorLine error={error} />
      {sandbox ? (
        <p className="text-sm leading-relaxed text-muted">
          This deletes{" "}
          {node.provider_instance ? <code className="rounded bg-white/[0.06] px-1 font-mono text-xs text-fg">{node.provider_instance}</code> : "the sandbox"}.
          Commits and synced changes are safe in the Hub. Anything the sandbox hasn't synced yet is lost.
        </p>
      ) : (
        <p className="text-sm leading-relaxed text-muted">
          The Hub forgets this computer; nothing on it is deleted. Chats that were waiting for it run on another node. If it starts Turnout again, it
          joins as a new node.
          {node.isolation_tier === "sandboxed" ? " If this sandbox still exists, delete it on the computer that launched it." : null}
        </p>
      )}
    </Modal>
  );
}
