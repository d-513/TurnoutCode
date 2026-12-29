// How the agent works on a message: which agent, model, how hard it thinks, how far it may go,
// and (for a new chat) where it runs.
// Effort always has its own quiet picker right beside the agent button ("High", "Default"), direct
// in the message bar and not duplicated inside the panel; only an agent without effort steps has none.
// Shared by both message bars (`Composer`, `ChatComposer`). Choices apply at once; the panel stays open for the next.
import { useEffect, useId, useMemo, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import type { AgentModel, Effort, HarnessKind, NodeId } from "../../bindings";
import { api } from "../../api/client";
import { AgentLogo } from "../../components/AgentLogo";
import { Picker, Popover, type PickerOption } from "../../components/Popover";
import { IconChevronDown, IconServer } from "../../components/icons";
import { Spinner, cx } from "../../components/ui";
import { EFFORTS, EFFORT_LABEL, HARNESSES, harnessLabel } from "../../lib/format";
import {
  capabilitiesButtonLabel,
  capabilitiesDiffer,
  type CapabilityContext,
  type CapabilityKey,
  type CapabilityValues,
} from "../../lib/capabilities";
import { CapabilityList } from "./Capabilities";

export type CapabilitiesConfig = {
  values: CapabilityValues;
  onChange: <K extends CapabilityKey>(key: K, value: CapabilityValues[K]) => void;
  defaults?: CapabilityValues;
  onReset?: () => void;
  context?: CapabilityContext;
  busy?: CapabilityKey | null;
  disabled?: boolean;
  scopeNote?: string;
};

export type AccessChoice = { value: string; label: string; hint: string };

/** What an agent may do without asking, strictest first. */
export const ACCESS: AccessChoice[] = [
  { value: "ask", label: "Ask first", hint: "Asks before edits and commands." },
  { value: "auto", label: "Auto", hint: "Edits freely, asks before risky commands." },
  { value: "bypass", label: "Full access", hint: "Never asks." },
];

/** Whether a model id or display name is a synthetic "default" placeholder rather than a concrete model. */
export function isDefaultModelId(value: string | null | undefined): boolean {
  const t = value?.trim().toLowerCase();
  return !t || t === "default";
}

/** Drop synthetic "Default" / "Default (...)" placeholder entries reported by some harnesses. */
export function concreteAgentModels(models: readonly AgentModel[]): AgentModel[] {
  return models.filter((m) => {
    const id = m.id.trim().toLowerCase();
    const name = m.name.trim().toLowerCase();
    if (!id || id === "default" || name === "default") return false;
    if (name.startsWith("default (") || name.startsWith("default(")) return false;
    return true;
  });
}

/** Cached models reported per `(harness, nodeId)` so opening the picker feels instant. */
const modelCache = new Map<string, AgentModel[]>();

function useAgentModels(harness: HarnessKind, nodeId: NodeId | null | undefined, active: boolean, override?: AgentModel[]): AgentModel[] {
  const key = `${harness}:${nodeId ?? ""}`;
  const [models, setModels] = useState<AgentModel[]>(() => override ?? modelCache.get(key) ?? []);
  useEffect(() => {
    if (override) {
      setModels(override);
      return;
    }
    const cached = modelCache.get(key);
    setModels(cached ?? []);
    if (!active) return;
    let live = true;
    api
      .agentModels(harness, nodeId)
      .then((res) => {
        if (!live) return;
        modelCache.set(key, res.models);
        setModels(res.models);
      })
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [key, harness, nodeId, active, override]);
  return override ?? models;
}

/** The words on the button: the agent, then whatever differs from what it would do anyway. */
export function runSummary(o: {
  harness: HarnessKind;
  model?: string | null;
  effort?: Effort | null;
  access?: string;
  usualAccess?: string;
  accessOptions: AccessChoice[];
  node?: string | null;
  capabilities?: string | null;
}): { agent: string; facts: string } {
  const facts = [
    o.model?.trim() || null,
    o.effort ? EFFORT_LABEL[o.effort] : null,
    o.access && o.access !== (o.usualAccess ?? "") ? o.accessOptions.find((a) => a.value === o.access)?.label : null,
    o.node,
    o.capabilities,
  ].filter(Boolean);
  return { agent: harnessLabel(o.harness), facts: facts.join(", ") };
}

export function RunSettings({
  harness,
  onHarness,
  agentNote,
  model = null,
  onModel,
  models: providedModels,
  autoSelectModel = false,
  nodeId,
  effort,
  onEffort,
  access,
  accessOptions,
  usualAccess,
  onAccess,
  node,
  capabilities,
  busy,
  disabled,
}: {
  harness: HarnessKind;
  onHarness: (h: HarnessKind) => void;
  /** Why an agent can't be used right now, if it can't: shown under the list when it is the chosen one. */
  agentNote?: (h: HarnessKind) => string | undefined;
  /** Concrete model id; `null` while none is chosen yet. */
  model?: string | null;
  onModel?: (m: string | null) => void;
  /** Optional explicit model list (tests); otherwise loaded from `GET /agent-models`. */
  models?: AgentModel[];
  /** Auto-select the first concrete model eagerly (e.g. when creating a new chat). */
  autoSelectModel?: boolean;
  /** Node whose reported models are preferred for this chat. */
  nodeId?: NodeId | null;
  /** `null`: the agent's own default. */
  effort: Effort | null;
  onEffort: (e: Effort | null) => void;
  access: string;
  accessOptions: AccessChoice[];
  /** The access nobody needs to be told about; the button names any other. */
  usualAccess?: string;
  onAccess: (v: string) => void;
  /** Only where the chat has not started: where it runs. `named` says so on the button when it is not the usual place. */
  node?: { value?: string; options?: PickerOption<string>[]; onChange?: (v: string) => void; control?: ReactNode; named?: string | null };
  /** Infrequently changed per-chat capabilities stowed inside the agent panel. */
  capabilities?: CapabilitiesConfig;
  busy?: "harness" | "model" | "effort" | "access" | null;
  disabled?: boolean;
}) {
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLButtonElement>(null);
  const effectiveModel = isDefaultModelId(model) ? null : model!.trim();
  const rawModels = useAgentModels(harness, nodeId, open || !!effectiveModel || autoSelectModel, providedModels);
  const models = useMemo(() => concreteAgentModels(rawModels), [rawModels]);
  // Always select a real concrete model when creating a chat or opening the picker if none is chosen yet.
  const autoPicked = useRef<string | null>(null);
  useEffect(() => {
    if (!onModel || disabled || busy === "model") return;
    if (effectiveModel) {
      autoPicked.current = null;
      return;
    }
    if (!autoSelectModel && !open) return;
    const first = models[0]?.id;
    if (!first) return;
    const sig = `${harness}:${nodeId ?? ""}:${first}`;
    if (autoPicked.current === sig) return;
    autoPicked.current = sig;
    onModel(first);
  }, [autoSelectModel, open, effectiveModel, models, harness, nodeId, onModel, disabled, busy]);
  const modelLabel = useMemo(() => {
    if (!effectiveModel) return null;
    return models.find((m) => m.id === effectiveModel)?.name ?? effectiveModel;
  }, [effectiveModel, models]);
  const capSummary =
    capabilities && capabilities.defaults && capabilitiesDiffer(capabilities.values, capabilities.defaults)
      ? capabilitiesButtonLabel(capabilities.values)
      : null;
  const { agent, facts } = runSummary({ harness, model: modelLabel, effort, access, usualAccess, accessOptions, node: node?.named, capabilities: capSummary });
  // Effort has its own picker right beside the button, so the button doesn't say it again.
  const efforts = EFFORTS[harness];
  const own = efforts.length > 0;
  const rest = own ? runSummary({ harness, model: modelLabel, access, usualAccess, accessOptions, node: node?.named, capabilities: capSummary }).facts : facts;
  const panelBusy = (busy && busy !== "effort") || !!capabilities?.busy;
  return (
    // Takes the room the other controls leave and says the facts only if they fit.
    <div className="@container flex min-w-0 flex-1 items-center justify-end gap-0.5">
      {own ? (
        <span className="contents">
          <Picker<Effort | "">
            label="Effort"
            value={effort ?? ""}
            options={[
              { value: "", label: "Default effort", hint: `What ${harnessLabel(harness)} is set to` },
              ...efforts.map((e) => ({ value: e as Effort | "", label: EFFORT_LABEL[e] })),
            ]}
            display={effort ? EFFORT_LABEL[effort] : "Default"}
            onChange={(v) => onEffort(v || null)}
            busy={busy === "effort"}
            disabled={disabled}
          />
        </span>
      ) : null}
      <button
        ref={anchor}
        type="button"
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-label={`Agent and how it works: ${agent}${facts ? `, ${facts}` : ""}`}
        title="Agent, model and access"
        aria-busy={!!busy || undefined}
        disabled={disabled}
        onClick={() => setOpen((o) => !o)}
        className={cx(
          "inline-flex h-7 max-w-full min-w-0 shrink items-center gap-1.5 rounded-lg px-2 text-left text-xs text-muted hover:bg-fg/[0.06] hover:text-fg disabled:cursor-not-allowed disabled:opacity-50 pointer-coarse:h-11",
          open && "bg-fg/[0.06] text-fg",
        )}
      >
        <span className="shrink-0 text-faint">
          <AgentLogo agent={harness} size={13} />
        </span>
        <span className="min-w-0 truncate">
          {/* Too narrow for both: the logo says which agent, and what differs is worth more than its name. */}
          {/* Alone it goes too when cut short: "C…" says less than the logo. */}
          <span className={rest ? "@max-[11rem]:hidden" : "@max-[8rem]:hidden"}>{agent}</span>
          {rest ? (
            <span className="text-faint">
              <span className="@max-[11rem]:hidden">, </span>
              {rest}
            </span>
          ) : null}
        </span>
        {panelBusy ? <Spinner className="text-faint" /> : <IconChevronDown size={12} className="shrink-0 text-faint" />}
      </button>
      {open ? (
        <Popover anchor={anchor} align="end" onClose={() => setOpen(false)} className="w-88 max-w-[calc(100vw-1rem)]">
          <Panel
            harness={harness}
            onHarness={onHarness}
            agentNote={agentNote}
            model={effectiveModel}
            onModel={onModel}
            models={models}
            access={access}
            accessOptions={accessOptions}
            onAccess={onAccess}
            node={node}
            capabilities={capabilities}
            busy={busy}
            disabled={disabled}
          />
        </Popover>
      ) : null}
    </div>
  );
}

function Panel({
  harness,
  onHarness,
  agentNote,
  model,
  onModel,
  models,
  access,
  accessOptions,
  onAccess,
  node,
  capabilities,
  busy,
  disabled,
}: Pick<
  Parameters<typeof RunSettings>[0],
  "harness" | "onHarness" | "agentNote" | "model" | "onModel" | "access" | "accessOptions" | "onAccess" | "node" | "capabilities" | "busy" | "disabled"
> & {
  models: AgentModel[];
}) {
  const root = useRef<HTMLDivElement>(null);
  useEffect(() => {
    root.current?.querySelector<HTMLElement>('[role="radio"][aria-checked="true"]')?.focus();
  }, []);
  // Tab stays in the panel (it is drawn outside the message bar, at the end of the page).
  const onKeyDown = (e: KeyboardEvent) => {
    if (e.key !== "Tab") return;
    const stops = [...(root.current?.querySelectorAll<HTMLElement>('button:not(:disabled):not([tabindex="-1"]),input:not(:disabled):not([tabindex="-1"])') ?? [])];
    if (!stops.length) return;
    const at = stops.indexOf(document.activeElement as HTMLElement);
    const next = stops[(at + (e.shiftKey ? -1 : 1) + stops.length) % stops.length];
    e.preventDefault();
    next.focus();
  };
  const note = agentNote?.(harness);
  const current = accessOptions.find((a) => a.value === access);

  const modelOptions = useMemo<PickerOption<string>[]>(() => {
    const out: PickerOption<string>[] = [];
    const known = new Set<string>();
    for (const m of models) {
      known.add(m.id);
      out.push({ value: m.id, label: m.name, hint: m.description ?? (m.name !== m.id ? m.id : undefined) });
    }
    if (model && !known.has(model)) {
      out.push({ value: model, label: model, hint: "Custom model" });
    }
    return out;
  }, [models, model]);

  return (
    <div ref={root} role="dialog" aria-label="Agent and how it works" onKeyDown={onKeyDown} className="flex flex-col gap-3 p-2.5">
      <Group label="Agent" className="grid grid-cols-2" help={note}>
        {HARNESSES.map((h) => (
          <Choice key={h.kind} on={h.kind === harness} dim={!!agentNote?.(h.kind)} busy={busy === "harness" && h.kind === harness} onPick={() => onHarness(h.kind)}>
            <AgentLogo agent={h.kind} size={14} />
            <span className="min-w-0 truncate">{h.label}</span>
          </Choice>
        ))}
      </Group>
      {onModel ? (
        <div>
          <p className="mb-1 text-xs font-medium text-muted">Model</p>
          <Picker
            variant="field"
            label="Model"
            searchable
            placeholder={models.length ? "Search or type a model" : "Type a model name"}
            value={model ?? ""}
            display={model ? undefined : <span className="text-placeholder">Select a model</span>}
            options={modelOptions}
            onChange={(v) => {
              if (v) onModel(v);
            }}
            busy={busy === "model"}
            disabled={disabled}
            create={{
              empty: "Type a model name",
              normalize: (raw) => {
                const t = raw.trim();
                return isDefaultModelId(t) ? "" : t;
              },
              label: (name) => (
                <>
                  Use <span className="font-mono text-xs">{name}</span>
                </>
              ),
              onCreate: (name) => onModel(name),
            }}
          />
        </div>
      ) : null}
      <Group label="Access" className="flex" help={current?.hint}>
        {accessOptions.map((o) => (
          <Choice key={o.value} on={o.value === access} busy={busy === "access" && o.value === access} onPick={() => onAccess(o.value)} center>
            {o.label}
          </Choice>
        ))}
      </Group>
      {node ? (
        <div>
          <p className="mb-1 text-xs font-medium text-muted">Node</p>
          {node.control ?? (
            <Picker
              variant="field"
              label="Node"
              icon={<IconServer size={13} />}
              value={node.value ?? ""}
              options={node.options ?? []}
              onChange={node.onChange ?? (() => {})}
            />
          )}
        </div>
      ) : null}
      {capabilities ? (
        <div className="border-t border-line-soft pt-2.5">
          <div className="mb-1 flex items-baseline justify-between gap-2">
            <div>
              <p className="text-xs font-medium text-muted">Capabilities</p>
              {capabilities.scopeNote ? <p className="text-xs text-faint">{capabilities.scopeNote}</p> : null}
            </div>
            {capabilities.defaults && capabilities.onReset && capabilitiesDiffer(capabilities.values, capabilities.defaults) ? (
              <button
                type="button"
                onClick={capabilities.onReset}
                className="shrink-0 text-xs text-muted underline-offset-2 hover:text-fg hover:underline"
              >
                Use project defaults
              </button>
            ) : null}
          </div>
          <CapabilityList
            values={capabilities.values}
            onChange={capabilities.onChange}
            context={capabilities.context}
            busy={capabilities.busy}
            disabled={disabled || capabilities.disabled}
            compact
          />
        </div>
      ) : null}
    </div>
  );
}

/** A labelled set of choices on one grey track; arrow keys move between them. */
function Group({ label, className, help, children }: { label: string; className?: string; help?: ReactNode; children: ReactNode }) {
  const id = useId();
  const ref = useRef<HTMLDivElement>(null);
  const onKeyDown = (e: KeyboardEvent) => {
    const k = e.key;
    if (k !== "ArrowLeft" && k !== "ArrowRight" && k !== "ArrowUp" && k !== "ArrowDown") return;
    const all = [...(ref.current?.querySelectorAll<HTMLElement>('[role="radio"]:not(:disabled)') ?? [])];
    const i = all.indexOf(document.activeElement as HTMLElement);
    if (i < 0) return;
    e.preventDefault();
    const step = k === "ArrowLeft" || k === "ArrowUp" ? -1 : 1;
    const to = all[(i + step + all.length) % all.length];
    all.forEach((el) => el.setAttribute("tabindex", el === to ? "0" : "-1"));
    to.focus();
  };
  return (
    <div>
      <p id={id} className="mb-1 text-xs font-medium text-muted">
        {label}
      </p>
      <div ref={ref} role="radiogroup" aria-labelledby={id} onKeyDown={onKeyDown} className={cx("gap-0.5 rounded-xl bg-fg/[0.05] p-[3px]", className)}>
        {children}
      </div>
      {help ? <p className="mt-1 text-xs text-pretty text-faint">{help}</p> : null}
    </div>
  );
}

function Choice({ on, dim, busy, center, onPick, children }: { on: boolean; dim?: boolean; busy?: boolean; center?: boolean; onPick: () => void; children: ReactNode }) {
  return (
    <button
      type="button"
      role="radio"
      aria-checked={on}
      aria-busy={busy || undefined}
      tabIndex={on ? 0 : -1}
      onClick={onPick}
      className={cx(
        "flex h-8 min-w-0 items-center gap-2 rounded-lg px-2 text-sm whitespace-nowrap pointer-coarse:h-11",
        center ? "flex-1 justify-center px-1 text-xs" : "",
        on ? "bg-overlay text-fg shadow-[0_1px_2px_oklch(0_0_0/0.08)] outline outline-fg/35 -outline-offset-1" : dim ? "text-faint hover:bg-fg/[0.06]" : "text-muted hover:bg-fg/[0.06] hover:text-fg",
      )}
    >
      {children}
    </button>
  );
}
