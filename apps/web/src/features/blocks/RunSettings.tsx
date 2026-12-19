// How the agent works on a message: which agent, how hard it thinks, how far it may go, and (for a new chat) where it
// runs. One quiet button in the message bar says it in a few words and opens one panel with all of it, so the bar
// stays short at every width and nothing in it appears or disappears as you work. Where the bar has room, effort also
// has its own quiet picker next to it (a container query on the room the bar leaves: it depends on width only).
// Shared by both message bars (`Composer`, `ChatComposer`). Choices apply at once; the panel stays open for the next.
import { useEffect, useId, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import type { Effort, HarnessKind } from "../../bindings";
import { AgentLogo } from "../../components/AgentLogo";
import { Picker, Popover, type PickerOption } from "../../components/Popover";
import { IconChevronDown, IconServer } from "../../components/icons";
import { Spinner, cx } from "../../components/ui";
import { EFFORTS, EFFORT_LABEL, HARNESSES, harnessLabel } from "../../lib/format";

/** Room the bar leaves for these controls at which effort gets a picker of its own (`@min-[22rem]`). */
const ROOMY = "@min-[22rem]";

export type AccessChoice = { value: string; label: string; hint: string };

/** What an agent may do without asking, strictest first. */
export const ACCESS: AccessChoice[] = [
  { value: "ask", label: "Ask first", hint: "Asks before edits and commands." },
  { value: "auto", label: "Auto", hint: "Edits freely, asks before risky commands." },
  { value: "bypass", label: "Full access", hint: "Never asks." },
];

/** The words on the button: the agent, then whatever differs from what it would do anyway. */
export function runSummary(o: { harness: HarnessKind; effort?: Effort | null; access?: string; usualAccess?: string; accessOptions: AccessChoice[]; node?: string | null }): { agent: string; facts: string } {
  const facts = [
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
  effort,
  onEffort,
  access,
  accessOptions,
  usualAccess,
  onAccess,
  node,
  busy,
  disabled,
}: {
  harness: HarnessKind;
  onHarness: (h: HarnessKind) => void;
  /** Why an agent can't be used right now, if it can't: shown under the list when it is the chosen one. */
  agentNote?: (h: HarnessKind) => string | undefined;
  /** `null`: the agent's own default. */
  effort: Effort | null;
  onEffort: (e: Effort | null) => void;
  access: string;
  accessOptions: AccessChoice[];
  /** The access nobody needs to be told about; the button names any other. */
  usualAccess?: string;
  onAccess: (v: string) => void;
  /** Only where the chat has not started: where it runs. `named` says so on the button when it is not the usual place. */
  node?: { value: string; options: PickerOption<string>[]; onChange: (v: string) => void; named?: string | null };
  busy?: "harness" | "effort" | "access" | null;
  disabled?: boolean;
}) {
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLButtonElement>(null);
  const { agent, facts } = runSummary({ harness, effort, access, usualAccess, accessOptions, node: node?.named });
  // With effort's own picker in view, the button doesn't say it again.
  const efforts = EFFORTS[harness];
  const own = efforts.length > 0;
  const rest = own ? runSummary({ harness, access, usualAccess, accessOptions, node: node?.named }).facts : facts;
  return (
    // Takes the room the other controls leave and says the facts only if they fit.
    <div className="@container flex min-w-0 flex-1 items-center justify-end gap-0.5">
      {own ? (
        <span className={`hidden ${ROOMY}:contents`}>
          <Picker<Effort | "">
            label="Effort"
            value={effort ?? ""}
            options={[
              { value: "", label: "Default effort", hint: `What ${harnessLabel(harness)} is set to` },
              ...efforts.map((e) => ({ value: e as Effort | "", label: EFFORT_LABEL[e] })),
            ]}
            display={effort ? EFFORT_LABEL[effort] : "Default effort"}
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
        title="Agent, effort and access"
        aria-busy={!!busy || undefined}
        disabled={disabled}
        onClick={() => setOpen((o) => !o)}
        className={cx(
          "inline-flex h-7 max-w-full min-w-0 shrink items-center gap-1.5 rounded-md px-2 text-left text-xs text-muted transition-colors hover:bg-fg/[0.06] hover:text-fg disabled:cursor-not-allowed disabled:opacity-50 pointer-coarse:h-11",
          open && "bg-fg/[0.06] text-fg",
        )}
      >
        <span className="shrink-0 text-faint">
          <AgentLogo agent={harness} size={13} />
        </span>
        <span className="min-w-0 truncate">
          {/* Too narrow for both: the logo says which agent, and what differs is worth more than its name. */}
          {/* Alone it goes too when cut short: "C…" says less than the logo. */}
          <span className={facts ? "@max-[11rem]:hidden" : "@max-[8rem]:hidden"}>{agent}</span>
          {facts !== rest ? (
            // Effort is in the button only while its own picker is out of view.
            <>
              <span className={`text-faint ${ROOMY}:hidden`}>
                <span className="@max-[11rem]:hidden">, </span>
                {facts}
              </span>
              {rest ? (
                <span className={`hidden text-faint ${ROOMY}:inline`}>
                  , {rest}
                </span>
              ) : null}
            </>
          ) : facts ? (
            <span className="text-faint">
              <span className="@max-[11rem]:hidden">, </span>
              {facts}
            </span>
          ) : null}
        </span>
        {busy ? <Spinner className="text-faint" /> : <IconChevronDown size={12} className="shrink-0 text-faint" />}
      </button>
      {open ? (
        <Popover anchor={anchor} align="end" onClose={() => setOpen(false)} className="w-88 max-w-[calc(100vw-1rem)]">
          <Panel
            harness={harness}
            onHarness={onHarness}
            agentNote={agentNote}
            effort={effort}
            onEffort={onEffort}
            access={access}
            accessOptions={accessOptions}
            onAccess={onAccess}
            node={node}
            busy={busy}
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
  effort,
  onEffort,
  access,
  accessOptions,
  onAccess,
  node,
  busy,
}: Pick<Parameters<typeof RunSettings>[0], "harness" | "onHarness" | "agentNote" | "effort" | "onEffort" | "access" | "accessOptions" | "onAccess" | "node" | "busy">) {
  const root = useRef<HTMLDivElement>(null);
  useEffect(() => {
    root.current?.querySelector<HTMLElement>('[role="radio"][aria-checked="true"]')?.focus();
  }, []);
  // Tab stays in the panel (it is drawn outside the message bar, at the end of the page).
  const onKeyDown = (e: KeyboardEvent) => {
    if (e.key !== "Tab") return;
    const stops = [...(root.current?.querySelectorAll<HTMLElement>('button:not(:disabled):not([tabindex="-1"])') ?? [])];
    if (!stops.length) return;
    const at = stops.indexOf(document.activeElement as HTMLElement);
    const next = stops[(at + (e.shiftKey ? -1 : 1) + stops.length) % stops.length];
    e.preventDefault();
    next.focus();
  };
  const efforts = EFFORTS[harness];
  const note = agentNote?.(harness);
  const current = accessOptions.find((a) => a.value === access);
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
      {efforts.length ? (
        <Group label="Effort" className="flex">
          {[{ value: "", label: "Default" }, ...efforts.map((e) => ({ value: e as string, label: EFFORT_LABEL[e] }))].map((o) => (
            <Choice key={o.value} on={(effort ?? "") === o.value} busy={busy === "effort" && (effort ?? "") === o.value} onPick={() => onEffort((o.value || null) as Effort | null)} center>
              {o.label}
            </Choice>
          ))}
        </Group>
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
          <p className="mb-1 text-xs font-medium text-muted">
            Node
          </p>
          <Picker variant="field" label="Node" icon={<IconServer size={13} />} value={node.value} options={node.options} onChange={node.onChange} />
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
      <div ref={ref} role="radiogroup" aria-labelledby={id} onKeyDown={onKeyDown} className={cx("gap-0.5 rounded-lg bg-fg/[0.06] p-0.5", className)}>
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
        "flex h-8 min-w-0 items-center gap-2 rounded-md px-2 text-sm whitespace-nowrap transition-colors pointer-coarse:h-11",
        center ? "flex-1 justify-center px-1 text-xs" : "",
        on ? "bg-overlay text-fg outline outline-fg -outline-offset-1" : dim ? "text-faint hover:bg-fg/[0.06]" : "text-muted hover:bg-fg/[0.06] hover:text-fg",
      )}
    >
      {children}
    </button>
  );
}
