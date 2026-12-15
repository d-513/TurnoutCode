// Nodes page, split by role: runners (where chats run) and sandbox providers with their
// sandboxes inside. A computer doing both is listed in both, each time for that role only.
import { useEffect, useMemo, useState, type ReactNode } from "react";
import type { Block, Node } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { handleServerEvent, loadGraph, loadNodes, loadProjects, notify, useApp } from "../../store/app";
import { harnessLabel, KIND_LABEL, relativeTime } from "../../lib/format";
import { href } from "../../lib/router";
import { PageHeader } from "../../components/Layout";
import { AgentLogo } from "../../components/AgentLogo";
import { Button, cx, EmptyState, ErrorLine, IconButton, Modal, Skeleton, Spinner } from "../../components/ui";
import { NodeStatusBadge, StatusMark } from "../../components/status";
import { IconRefresh } from "../../components/icons";
import { activeSessionsByNode, groupNodes } from "./nodeTree";
import { JoinTokenModal, PROVIDER_LABEL, ProvisionModal } from "./NodeModals";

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
              {busy ? <Spinner /> : <IconRefresh size={15} />}
            </IconButton>
            <Button size="sm" variant="primary" onClick={() => setAdding({ chats: true, sandboxes: false })}>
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
                      alsoProvider={isProvider(n)}
                      chats={active.get(n.id) ?? []}
                      onDestroy={n.status === "offline" ? () => setDestroying(n) : undefined}
                    />
                  ))}
                </div>
              ) : (
                <EmptyState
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
                <div className="divide-y divide-line border-y border-line">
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
                <div className="divide-y divide-line border-y border-line">{orphans.map(sandbox)}</div>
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
    <section aria-label={title} className="mb-12 last:mb-0">
      <h2 className="text-lg font-semibold text-fg">{title}</h2>
      <p className="mt-0.5 mb-4 max-w-prose text-sm text-pretty text-muted">{description}</p>
      {children}
    </section>
  );
}

function TextButton({ onClick, children }: { onClick: () => void; children: ReactNode }) {
  return (
    <button type="button" onClick={onClick} className="rounded-sm pointer-coarse:min-h-10 text-left text-muted underline decoration-line-strong underline-offset-2 hover:text-fg">
      {children}
    </button>
  );
}

// --- rows --------------------------------------------------------------------------------

type Role = "runner" | "provider";
const cardId = (role: Role, n: Node) => `${role}-${n.id}`;

/** Moves to the row of the same computer in the other section. */
function jump(role: Role, n: Node) {
  const el = document.getElementById(cardId(role, n));
  el?.scrollIntoView?.({ block: "center", behavior: "smooth" });
  el?.focus({ preventScroll: true });
}

const isDim = (n: Node) => n.status === "offline" || n.status === "destroying";

const ROW = "outline-none focus-visible:bg-fg/[0.05]";
const GRID = "grid grid-cols-[minmax(0,1fr)_auto] gap-x-6 gap-y-3 md:grid-cols-[13rem_minmax(0,1fr)_auto]";

/** Name and what kind of thing it is, in the first column. */
function Identity({ node, meta, title }: { node: Node; meta: ReactNode; title?: string }) {
  return (
    <div className="min-w-0">
      <h3 className={cx("truncate text-base font-semibold", isDim(node) ? "text-muted" : "text-fg")}>{node.name}</h3>
      <p className="mt-0.5 flex flex-col items-start gap-y-0.5 text-xs text-faint" title={title}>
        {meta}
      </p>
    </div>
  );
}

/** Online is the normal case and needs no time; for anything else it matters since when. */
function State({ node }: { node: Node }) {
  return (
    <span className="inline-flex h-7 items-center gap-1 text-2xs text-muted" title={new Date(node.last_seen_at).toLocaleString()}>
      <NodeStatusBadge status={node.status} />
      {node.status === "offline" ? <span>since {relativeTime(node.last_seen_at)}</span> : null}
    </span>
  );
}

/** A place where chats run: a computer itself, or a sandbox. */
function RunnerCard({ node, chats, sandbox, alsoProvider, onDestroy }: { node: Node; chats: Block[]; sandbox?: boolean; alsoProvider?: boolean; onDestroy?: () => void }) {
  const r = node.capabilities.runner;
  const tech = [node.endpoint_id ? `Endpoint ${node.endpoint_id}` : null, r?.git_version ? `git ${r.git_version}` : null].filter(Boolean).join(", ");
  const canDestroy = !!onDestroy && node.status !== "destroying";
  return (
    <article id={cardId("runner", node)} tabIndex={-1} data-testid="runner-card" aria-label={`Runner ${node.name}`} className={cx(ROW, GRID, "py-4")}>
      <Identity
        node={node}
        title={tech || undefined}
        meta={
          <>
            <span>
              {r ? `${r.os} ${r.arch}` : node.status === "provisioning" ? "Starting; it connects by itself when ready" : "No runner has connected from it"}
              {r?.gui ? <span title="Has a virtual screen agents can open apps on">, with a screen</span> : null}
            </span>
            {sandbox && node.provider_instance && node.provider_instance !== node.name ? <span className="max-w-full truncate font-mono text-2xs">{node.provider_instance}</span> : null}
            {alsoProvider ? <TextButton onClick={() => jump("provider", node)}>Also launches sandboxes</TextButton> : null}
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
                <a href={href({ name: "block", blockId: b.id, tab: "session" })} className="-mx-2 flex h-8 items-center gap-2.5 rounded-md px-2 text-sm transition-colors hover:bg-fg/[0.05] pointer-coarse:h-10">
                  <StatusMark status={b.status} />
                  <span className="min-w-0 truncate text-fg">{b.title}</span>
                  {b.kind !== "chat" ? <span className="shrink-0 text-2xs text-faint">{KIND_LABEL[b.kind]}</span> : null}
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
            {node.parent_node_id ? "Destroy" : "Remove"}
          </Button>
        ) : null}
      </div>
    </article>
  );
}

/** A computer that launches sandboxes, followed by its sandboxes. */
function ProviderCard({ node, count, alsoRunner, onProvision, onRemove, children }: { node: Node; count: number; alsoRunner: boolean; onProvision: () => void; onRemove?: () => void; children: ReactNode }) {
  const kinds = node.capabilities.providers;
  const online = node.status === "online";
  return (
    <article id={cardId("provider", node)} tabIndex={-1} data-testid="provider-card" aria-label={`Provider ${node.name}`} className={cx(ROW, "py-4")}>
      <div className={GRID}>
        <Identity
          node={node}
          meta={
            <>
              {kinds.map((p) => (
                <span key={p.kind} title={p.detail ?? undefined}>
                  {PROVIDER_LABEL[p.kind]}
                </span>
              ))}
              {alsoRunner ? <TextButton onClick={() => jump("runner", node)}>Also runs chats directly</TextButton> : <span>Runs no chats itself</span>}
            </>
          }
        />
        <div className="min-w-0 text-sm text-muted max-md:order-last max-md:col-span-2">
          {kinds.length ? (
            count ? null : (
              "No sandboxes yet"
            )
          ) : online ? (
            <p className="text-warn">
              Can't launch sandboxes: no usable Incus, Proxmox or Firecracker was found. <TextButton onClick={onProvision}>What is missing?</TextButton>
            </p>
          ) : (
            "Nothing to launch sandboxes with was found when it last connected."
          )}
        </div>
        <div className="flex flex-wrap items-start justify-end gap-1">
          <State node={node} />
          {kinds.length && !isDim(node) ? (
            <Button size="sm" className="ml-2" disabled={!online} title={online ? undefined : "Draining: no new sandboxes until this node reconnects"} onClick={onProvision}>
              New sandbox
            </Button>
          ) : null}
          {onRemove ? (
            <Button size="sm" variant="ghost" onClick={onRemove}>
              Remove
            </Button>
          ) : null}
        </div>
      </div>
      {count ? <div className="mt-4 -mb-4 ml-4 divide-y divide-line border-t border-line md:ml-8">{children}</div> : null}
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
          {node.isolation_tier === "sandboxed" ? " If this sandbox still exists, delete it on the computer that launched it." : null}
        </p>
      )}
    </Modal>
  );
}
