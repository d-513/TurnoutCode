// Project-aware Node & Sandbox Selector used in the chat composer and chat move bar.
//
// Shows two distinct sections:
//  1. Standalone Nodes (your computers + optional "Any node")
//  2. Sandboxes (sandbox providers: Incus, Docker / Podman, Tart). Clicking a provider selects
//     it directly — automatically resolving to (or auto-provisioning) this project's sandbox VM.
//     Each provider also has a quiet, inconspicuous dropdown toggle that expands inline to list
//     ONLY this project's sandboxes on that provider, plus "+ New sandbox" to create a second one.
import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { HarnessKind, Node, Project, SandboxBackend } from "../../bindings";
import { api, errorMessage } from "../../api/client";
import { handleServerEvent, loadSandboxBackends, notify, useApp } from "../../store/app";
import { Popover } from "../../components/Popover";
import { Spinner, cx } from "../../components/ui";
import {
  IconCheck,
  IconChevron,
  IconChevronDown,
  IconContainer,
  IconCpu,
  IconMonitor,
  IconPlus,
  IconSandbox,
  IconServer,
} from "../../components/icons";
import { chatPlaces, nodeState, projectSandboxes, selectableProviders } from "./nodeTree";
import { backendLabel, statusWords } from "./backendForm";

/** What the selector holds: any node, a specific node (computer or sandbox VM), or a sandbox provider. */
export type NodeTarget =
  | { kind: "any" }
  | { kind: "node"; nodeId: string }
  | { kind: "provider"; backendId: string };

export function encodeTarget(t: NodeTarget): string {
  if (t.kind === "any") return "any";
  if (t.kind === "provider") return `backend:${t.backendId}`;
  return `node:${t.nodeId}`;
}

export function decodeTarget(raw: string): NodeTarget | null {
  if (!raw) return null;
  if (raw === "any") return { kind: "any" };
  if (raw.startsWith("backend:")) return { kind: "provider", backendId: raw.slice("backend:".length) };
  if (raw.startsWith("node:")) return { kind: "node", nodeId: raw.slice("node:".length) };
  return { kind: "node", nodeId: raw };
}

const isUp = (n: Node) => n.status === "online";

const providerIcon = (kind: SandboxBackend["kind"], size = 13) =>
  kind === "tart" ? <IconCpu size={size} /> : kind === "oci" ? <IconContainer size={size} /> : <IconSandbox size={size} />;

/** Human-readable label for the trigger button / summary. */
export function describeTarget(
  target: NodeTarget,
  nodes: Node[],
  backends: SandboxBackend[],
  projectId: string,
): { label: string; icon: ReactNode; isSandbox: boolean } {
  if (target.kind === "any") {
    return { label: "Any node", icon: <IconServer size={13} />, isSandbox: false };
  }
  if (target.kind === "provider") {
    const b = backends.find((x) => x.id === target.backendId);
    const vms = projectSandboxes(nodes, target.backendId, projectId);
    const primary = vms[0];
    return {
      label: b ? (primary ? `${b.name} (${primary.name})` : b.name) : "Sandbox",
      icon: b ? providerIcon(b.kind, 13) : <IconSandbox size={13} />,
      isSandbox: true,
    };
  }
  const n = nodes.find((x) => x.id === target.nodeId);
  if (!n) return { label: "Any node", icon: <IconServer size={13} />, isSandbox: false };
  return {
    label: n.name,
    icon: n.isolation_tier === "sandboxed" ? <IconSandbox size={13} /> : <IconMonitor size={13} />,
    isSandbox: n.isolation_tier === "sandboxed",
  };
}

export function NodeSelector({
  project,
  nodes,
  backends: providedBackends,
  value,
  onChange,
  localNodeId,
  allowAny = false,
  requiredHarness,
  variant = "field",
  display,
  disabled,
  busy,
}: {
  project: Project;
  nodes: Node[];
  /** Optional explicit backend list (tests); otherwise loaded from app store. */
  backends?: SandboxBackend[];
  value: NodeTarget;
  onChange: (next: NodeTarget) => void;
  localNodeId?: string | null;
  allowAny?: boolean;
  /** When moving an existing chat, disable nodes that don't have this harness installed. */
  requiredHarness?: HarnessKind;
  variant?: "field" | "pill";
  display?: ReactNode;
  disabled?: boolean;
  busy?: boolean;
}) {
  const storeBackends = useApp((s) => s.sandboxBackends);
  const [open, setOpen] = useState(false);
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});
  const [creatingFor, setCreatingFor] = useState<string | null>(null);
  const anchor = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    if (providedBackends !== undefined) return;
    if (storeBackends === null) {
      void loadSandboxBackends().catch(() => {});
    }
  }, [providedBackends, storeBackends]);

  const allBackends = providedBackends ?? storeBackends ?? [];
  const selectedBackendId = value.kind === "provider" ? value.backendId : null;
  const backends = useMemo(
    () => selectableProviders(allBackends, nodes, project.id, selectedBackendId),
    [allBackends, nodes, project.id, selectedBackendId],
  );
  const { computers } = useMemo(() => chatPlaces(nodes), [nodes]);
  const summary = useMemo(() => describeTarget(value, nodes, allBackends, project.id), [value, nodes, allBackends, project.id]);

  // Unscoped sandboxes (no project_id) that belong to a known provider or no provider.
  const unscopedSandboxes = useMemo(
    () =>
      nodes.filter(
        (n) =>
          n.isolation_tier === "sandboxed" &&
          !n.project_id &&
          n.status !== "destroying" &&
          n.capabilities.runner,
      ),
    [nodes],
  );

  const harnessOk = (n: Node) => {
    if (!requiredHarness) return true;
    const hs = n.capabilities.runner?.harnesses;
    return !hs?.length || hs.includes(requiredHarness);
  };

  const pick = (next: NodeTarget) => {
    onChange(next);
    setOpen(false);
    anchor.current?.focus();
  };

  async function createSecondSandbox(b: SandboxBackend) {
    setCreatingFor(b.id);
    try {
      const child = await api.provisionSandbox(b.id, {
        name: null,
        project_id: project.id,
        template: null,
        vm: null,
      });
      handleServerEvent({ type: "node_upserted", node: child });
      notify("info", `Creating sandbox ${child.name} on ${b.name}…`);
      onChange({ kind: "node", nodeId: child.id });
      setOpen(false);
    } catch (e) {
      notify("error", `Couldn't create sandbox: ${errorMessage(e)}`);
    } finally {
      setCreatingFor(null);
    }
  }

  return (
    <>
      <button
        ref={anchor}
        type="button"
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-label={`Node: ${summary.label}`}
        disabled={disabled || busy}
        onClick={() => setOpen((o) => !o)}
        className={cx(
          "inline-flex items-center gap-1.5 text-left transition-none disabled:cursor-not-allowed disabled:opacity-50",
          variant === "field"
            ? "h-8 w-full rounded-lg border border-line bg-field px-2.5 text-xs text-fg hover:border-line-strong"
            : "h-7 max-w-full min-w-0 rounded-lg px-2 text-xs text-muted hover:bg-fg/[0.06] hover:text-fg pointer-coarse:h-11",
          open && (variant === "field" ? "border-fg/40" : "bg-fg/[0.06] text-fg"),
        )}
      >
        <span className="shrink-0 text-faint">{summary.icon}</span>
        <span className="min-w-0 flex-1 truncate">{display ?? summary.label}</span>
        {busy ? <Spinner className="text-faint" /> : <IconChevronDown size={12} className="shrink-0 text-faint" />}
      </button>

      {open ? (
        <Popover anchor={anchor} align="start" onClose={() => setOpen(false)} className="w-84 max-w-[calc(100vw-1rem)] p-1.5">
          <div role="listbox" aria-label="Node" className="flex flex-col gap-1">
            {/* Section 1: Standalone Nodes */}
            <div className="px-2 pt-1 pb-0.5 text-2xs font-medium tracking-wide text-faint uppercase">Standalone nodes</div>
            {allowAny ? (
              <OptionButton
                selected={value.kind === "any"}
                icon={<IconServer size={13} />}
                label="Any node"
                hint="Stays where the branch already is, else picks a free one"
                onClick={() => pick({ kind: "any" })}
              />
            ) : null}
            {computers.length ? (
              computers.map((n) => {
                const up = isUp(n);
                const ok = up && harnessOk(n);
                const hint = !up
                  ? `${n.status}`
                  : !harnessOk(n)
                    ? "This chat's agent is not installed there"
                    : n.id === localNodeId
                      ? "This computer, no isolation"
                      : "Standalone computer, no isolation";
                return (
                  <OptionButton
                    key={n.id}
                    selected={value.kind === "node" && value.nodeId === n.id}
                    disabled={!ok}
                    icon={<IconMonitor size={13} />}
                    label={n.name}
                    badge={n.id === localNodeId ? "Local" : undefined}
                    hint={hint}
                    onClick={() => pick({ kind: "node", nodeId: n.id })}
                  />
                );
              })
            ) : (
              <p className="px-2 py-1 text-xs text-faint">No standalone computers connected.</p>
            )}

            {/* Section 2: Sandboxes (only shown when at least one configured provider or sandbox exists) */}
            {backends.length || unscopedSandboxes.length ? (
              <div className="mt-1 border-t border-line pt-1.5">
                <div className="flex items-center justify-between px-2 pb-0.5">
                  <span className="text-2xs font-medium tracking-wide text-faint uppercase">Sandboxes</span>
                  <span className="text-2xs text-faint">{project.name}</span>
                </div>
                {backends.length ? (
                  <div className="flex flex-col gap-0.5">
                    {backends.map((b) => {
                      const vms = projectSandboxes(nodes, b.id, project.id);
                      const primary = vms[0];
                      const ready = b.status === "ok";
                      const providerSelected = value.kind === "provider" && value.backendId === b.id;
                      const childSelected = value.kind === "node" && vms.some((v) => v.id === value.nodeId);
                      const isOpen = !!expanded[b.id] || childSelected;
                      const settings = b.settings as Record<string, unknown> | undefined;
                      const defaultKind =
                        b.kind === "tart" ||
                        (b.kind === "incus" && b.capabilities.vms && settings?.default_vm !== false) ||
                        (b.kind === "oci" && b.capabilities.vms && (settings?.default_vm === true || !b.capabilities.containers))
                          ? "VM"
                          : "container";
                      const hint = !ready
                        ? statusWords(b, nodes)
                        : primary
                          ? `${primary.name} · ${nodeState(primary).text}${vms.length > 1 ? ` (+${vms.length - 1})` : ""}`
                          : `Auto-creates ${defaultKind} for ${project.name}`;

                      return (
                        <div key={b.id} className="rounded-lg">
                          <div className="group flex items-stretch gap-0.5">
                            <button
                              type="button"
                              role="option"
                              aria-selected={providerSelected}
                              disabled={!ready}
                              onClick={() => pick({ kind: "provider", backendId: b.id })}
                              className={cx(
                                "flex min-w-0 flex-1 items-start gap-2 rounded-lg px-2 py-1.5 text-left text-xs disabled:cursor-not-allowed disabled:opacity-45",
                                providerSelected ? "bg-fg/[0.08] text-fg" : "text-fg hover:bg-fg/[0.05]",
                              )}
                            >
                              <span className="mt-0.5 shrink-0 text-faint">{providerIcon(b.kind, 13)}</span>
                              <span className="min-w-0 flex-1">
                                <span className="flex items-center gap-1.5">
                                  <span className="truncate font-medium">{b.name}</span>
                                  <span className="shrink-0 text-2xs text-faint">{backendLabel(b.kind)}</span>
                                </span>
                                <span className="block truncate text-2xs text-muted">{hint}</span>
                              </span>
                              {providerSelected ? <IconCheck size={13} className="mt-0.5 shrink-0 text-fg" /> : null}
                            </button>
                            {/* Inconspicuous nested dropdown trigger to view/pick/create VMs within this project */}
                            <button
                              type="button"
                              aria-expanded={isOpen}
                              aria-label={`Choose sandbox VM on ${b.name} for ${project.name}`}
                              title={vms.length ? `${vms.length} sandbox${vms.length === 1 ? "" : "es"} for ${project.name}` : `Manage sandboxes for ${project.name}`}
                              disabled={!ready && !vms.length}
                              onClick={(e) => {
                                e.stopPropagation();
                                setExpanded((prev) => ({ ...prev, [b.id]: !isOpen }));
                              }}
                              className={cx(
                                "flex shrink-0 items-center gap-0.5 rounded-lg px-1.5 text-2xs text-faint hover:bg-fg/[0.07] hover:text-fg disabled:opacity-30",
                                vms.length <= 1 && !isOpen ? "opacity-50 group-hover:opacity-100 focus-visible:opacity-100" : "opacity-100",
                                isOpen && "bg-fg/[0.05] text-fg",
                              )}
                            >
                              {vms.length > 1 ? <span className="tabular-nums">{vms.length}</span> : null}
                              {isOpen ? <IconChevronDown size={12} /> : <IconChevron size={12} />}
                            </button>
                          </div>

                          {isOpen ? (
                            <div
                              data-testid={`nested-vms-${b.id}`}
                              className="mt-0.5 ml-4 flex flex-col gap-0.5 border-l border-line pl-2"
                            >
                              {vms.length ? (
                                vms.map((vm) => {
                                  const st = nodeState(vm);
                                  const selected = value.kind === "node" && value.nodeId === vm.id;
                                  const canUse = vm.status === "online" ? harnessOk(vm) : vm.status === "provisioning";
                                  return (
                                    <button
                                      key={vm.id}
                                      type="button"
                                      role="option"
                                      aria-label={`${vm.name} (${st.text})`}
                                      aria-selected={selected}
                                      disabled={!canUse}
                                      onClick={() => pick({ kind: "node", nodeId: vm.id })}
                                      className={cx(
                                        "flex items-center gap-1.5 rounded-md px-2 py-1 text-left text-xs disabled:cursor-not-allowed disabled:opacity-45",
                                        selected ? "bg-fg/[0.08] font-medium text-fg" : "text-muted hover:bg-fg/[0.05] hover:text-fg",
                                      )}
                                    >
                                      <IconSandbox size={12} className="shrink-0 text-faint" />
                                      <span className="min-w-0 flex-1 truncate">{vm.name}</span>
                                      <span className={cx("shrink-0 text-2xs", st.warn ? "text-warn" : vm.status === "online" ? "text-ok" : "text-faint")}>
                                        {st.text}
                                      </span>
                                      {selected ? <IconCheck size={12} className="shrink-0 text-fg" /> : null}
                                    </button>
                                  );
                                })
                              ) : (
                                <p className="px-2 py-1 text-2xs text-faint">No {defaultKind} for {project.name} yet.</p>
                              )}
                              {ready ? (
                                <button
                                  type="button"
                                  disabled={creatingFor === b.id}
                                  onClick={() => void createSecondSandbox(b)}
                                  className="flex items-center gap-1.5 rounded-md px-2 py-1 text-left text-2xs font-medium text-muted hover:bg-fg/[0.05] hover:text-fg disabled:opacity-50"
                                >
                                  {creatingFor === b.id ? <Spinner className="text-faint" /> : <IconPlus size={11} className="shrink-0" />}
                                  <span>{vms.length ? `New ${defaultKind} for ${project.name}` : `Create ${defaultKind} now`}</span>
                                </button>
                              ) : null}
                            </div>
                          ) : null}
                        </div>
                      );
                    })}
                  </div>
                ) : null}

                {unscopedSandboxes.length ? (
                  <div className={cx(backends.length > 0 && "mt-1 border-t border-line/60 pt-1")}>
                    <div className="px-2 pb-0.5 text-2xs text-faint">Shared sandboxes</div>
                    {unscopedSandboxes.map((n) => (
                      <OptionButton
                        key={n.id}
                        selected={value.kind === "node" && value.nodeId === n.id}
                        disabled={!isUp(n) || !harnessOk(n)}
                        icon={<IconSandbox size={13} />}
                        label={n.name}
                        hint={isUp(n) ? "Shared sandbox" : n.status}
                        onClick={() => pick({ kind: "node", nodeId: n.id })}
                      />
                    ))}
                  </div>
                ) : null}
              </div>
            ) : null}
          </div>
        </Popover>
      ) : null}
    </>
  );
}

function OptionButton({
  selected,
  disabled,
  icon,
  label,
  badge,
  hint,
  onClick,
}: {
  selected: boolean;
  disabled?: boolean;
  icon: ReactNode;
  label: string;
  badge?: string;
  hint?: string;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      role="option"
      aria-selected={selected}
      disabled={disabled}
      onClick={onClick}
      className={cx(
        "flex w-full items-start gap-2 rounded-lg px-2 py-1.5 text-left text-xs disabled:cursor-not-allowed disabled:opacity-45",
        selected ? "bg-fg/[0.08] text-fg" : "text-fg hover:bg-fg/[0.05]",
      )}
    >
      <span className="mt-0.5 shrink-0 text-faint">{icon}</span>
      <span className="min-w-0 flex-1">
        <span className="flex items-center gap-1.5">
          <span className="truncate font-medium">{label}</span>
          {badge ? <span className="rounded bg-fg/[0.07] px-1 py-0.5 text-2xs text-muted">{badge}</span> : null}
        </span>
        {hint ? <span className="block truncate text-2xs text-muted">{hint}</span> : null}
      </span>
      {selected ? <IconCheck size={13} className="mt-0.5 shrink-0 text-fg" /> : null}
    </button>
  );
}
