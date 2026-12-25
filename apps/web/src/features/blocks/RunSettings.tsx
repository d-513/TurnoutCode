// How the agent works on a message: which agent, model, how hard it thinks, how far it may go,
// built-in browser / virtual screen (sway) toggles, and (for a new chat) where it runs.
// Effort always has its own quiet picker right beside the agent button ("High", "Default"), direct
// in the message bar and not duplicated inside the panel; only an agent without effort steps has none.
// Shared by both message bars (`Composer`, `ChatComposer`). Choices apply at once; the panel stays open for the next.
import { useEffect, useId, useMemo, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import type { AgentModel, Effort, HarnessKind, NodeId } from "../../bindings";
import { api } from "../../api/client";
import { AgentLogo } from "../../components/AgentLogo";
import { Switch } from "../../components/form";
import { Picker, Popover, type PickerOption } from "../../components/Popover";
import { IconChevronDown, IconGlobe, IconMonitor, IconServer } from "../../components/icons";
import { Spinner, cx } from "../../components/ui";
import { EFFORTS, EFFORT_LABEL, HARNESSES, harnessLabel } from "../../lib/format";

export type AccessChoice = { value: string; label: string; hint: string };

/** What an agent may do without asking, strictest first. */
export const ACCESS: AccessChoice[] = [
  { value: "ask", label: "Ask first", hint: "Asks before edits and commands." },
  { value: "auto", label: "Auto", hint: "Edits freely, asks before risky commands." },
  { value: "bypass", label: "Full access", hint: "Never asks." },
];

export type ToolToggles = {
  browser: boolean;
  onBrowser: (enabled: boolean) => void;
  desktop: boolean;
  onDesktop: (enabled: boolean) => void;
};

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
}): { agent: string; facts: string } {
  const facts = [
    o.model?.trim() || null,
    o.effort ? EFFORT_LABEL[o.effort] : null,
    o.access && o.access !== (o.usualAccess ?? "") ? o.accessOptions.find((a) => a.value === o.access)?.label : null,
    o.node,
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
  nodeId,
  effort,
  onEffort,
  access,
  accessOptions,
  usualAccess,
  onAccess,
  tools,
  node,
  busy,
  disabled,
}: {
  harness: HarnessKind;
  onHarness: (h: HarnessKind) => void;
  /** Why an agent can't be used right now, if it can't: shown under the list when it is the chosen one. */
  agentNote?: (h: HarnessKind) => string | undefined;
  /** `null`: the agent's own default model. */
  model?: string | null;
  onModel?: (m: string | null) => void;
  /** Optional explicit model list (tests); otherwise loaded from `GET /agent-models`. */
  models?: AgentModel[];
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
  /** Built-in browser and virtual screen (sway) toggles. */
  tools?: ToolToggles;
  /** Only where the chat has not started: where it runs. `named` says so on the button when it is not the usual place. */
  node?: { value?: string; options?: PickerOption<string>[]; onChange?: (v: string) => void; control?: ReactNode; named?: string | null };
  busy?: "harness" | "model" | "effort" | "access" | "browser" | "desktop" | null;
  disabled?: boolean;
}) {
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLButtonElement>(null);
  const models = useAgentModels(harness, nodeId, open || !!model, providedModels);
  const modelLabel = useMemo(() => {
    if (!model) return null;
    return models.find((m) => m.id === model)?.name ?? model;
  }, [model, models]);
  const { agent, facts } = runSummary({ harness, model: modelLabel, effort, access, usualAccess, accessOptions, node: node?.named });
  // Effort has its own picker right beside the button, so the button doesn't say it again.
  const efforts = EFFORTS[harness];
  const own = efforts.length > 0;
  const rest = own ? runSummary({ harness, model: modelLabel, access, usualAccess, accessOptions, node: node?.named }).facts : facts;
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
        title="Agent, model, access and tools"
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
        {busy && busy !== "effort" ? <Spinner className="text-faint" /> : <IconChevronDown size={12} className="shrink-0 text-faint" />}
      </button>
      {open ? (
        <Popover anchor={anchor} align="end" onClose={() => setOpen(false)} className="w-88 max-w-[calc(100vw-1rem)]">
          <Panel
            harness={harness}
            onHarness={onHarness}
            agentNote={agentNote}
            model={model}
            onModel={onModel}
            models={models}
            access={access}
            accessOptions={accessOptions}
            onAccess={onAccess}
            tools={tools}
            node={node}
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
  tools,
  node,
  busy,
  disabled,
}: Pick<
  Parameters<typeof RunSettings>[0],
  "harness" | "onHarness" | "agentNote" | "model" | "onModel" | "access" | "accessOptions" | "onAccess" | "tools" | "node" | "busy" | "disabled"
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
    const out: PickerOption<string>[] = [{ value: "", label: "Default", hint: `What ${harnessLabel(harness)} is set to` }];
    const known = new Set<string>();
    for (const m of models) {
      known.add(m.id);
      out.push({ value: m.id, label: m.name, hint: m.description ?? (m.name !== m.id ? m.id : undefined) });
    }
    if (model && !known.has(model)) {
      out.push({ value: model, label: model, hint: "Custom model" });
    }
    return out;
  }, [harness, models, model]);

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
            options={modelOptions}
            onChange={(v) => onModel(v || null)}
            busy={busy === "model"}
            disabled={disabled}
            create={{
              normalize: (raw) => raw.trim(),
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
      {tools ? (
        <div className="grid grid-cols-2 gap-1.5 border-t border-line-soft pt-2.5">
          <label
            title="Allow the agent to use Turnout's built-in browser"
            className="flex cursor-pointer items-center gap-1.5 rounded-lg bg-fg/[0.04] px-2.5 py-1.5 text-xs hover:bg-fg/[0.065]"
          >
            <IconGlobe size={13} className="shrink-0 text-faint" />
            <span className="min-w-0 flex-1 truncate font-medium text-fg">Browser</span>
            <Switch
              checked={tools.browser}
              onChange={tools.onBrowser}
              busy={busy === "browser"}
              disabled={disabled}
              label="Built-in browser"
            />
          </label>
          <label
            title="Allow the agent to use a virtual Sway screen for GUI apps"
            className="flex cursor-pointer items-center gap-1.5 rounded-lg bg-fg/[0.04] px-2.5 py-1.5 text-xs hover:bg-fg/[0.065]"
          >
            <IconMonitor size={13} className="shrink-0 text-faint" />
            <span className="min-w-0 flex-1 truncate font-medium text-fg">Screen</span>
            <Switch
              checked={tools.desktop}
              onChange={tools.onDesktop}
              busy={busy === "desktop"}
              disabled={disabled}
              label="Virtual screen"
            />
          </label>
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
