// Dedicated, extensible Permissions / Capabilities UI (`lib/capabilities.ts`):
// - `CapabilityList`: clean list of toggles with plain descriptions and node availability notes
//   (used in the composer popover and in Project Settings / Create Project).
// - `CapabilitiesButton`: quiet toolbar button + Popover for `Composer` and `ChatComposer`.
import { useRef, useState } from "react";
import { Popover } from "../../components/Popover";
import { Switch } from "../../components/form";
import { IconGlobe, IconMonitor, IconSettings } from "../../components/icons";
import { cx } from "../../components/ui";
import {
  CAPABILITIES,
  capabilitiesButtonLabel,
  capabilitiesDiffer,
  type CapabilityContext,
  type CapabilityKey,
  type CapabilityValues,
} from "../../lib/capabilities";

function CapabilityIcon({ which }: { which: CapabilityKey }) {
  switch (which) {
    case "browser":
      return <IconGlobe size={14} className="shrink-0 text-faint" />;
    case "desktop":
      return <IconMonitor size={14} className="shrink-0 text-faint" />;
  }
}

export function CapabilityList({
  values,
  onChange,
  context,
  busy,
  disabled,
  compact = false,
}: {
  values: CapabilityValues;
  onChange: (key: CapabilityKey, enabled: boolean) => void;
  context?: CapabilityContext;
  busy?: CapabilityKey | null;
  disabled?: boolean;
  compact?: boolean;
}) {
  return (
    <div className="divide-y divide-line-soft">
      {CAPABILITIES.map((cap) => {
        const status = context ? cap.availability(context) : { available: true };
        const checked = values[cap.key];
        return (
          <div
            key={cap.key}
            className={cx("flex items-start gap-3", compact ? "py-2.5 first:pt-1 last:pb-1" : "py-3 first:pt-1 last:pb-1")}
          >
            <span className="mt-0.5 shrink-0">
              <CapabilityIcon which={cap.key} />
            </span>
            <div className="min-w-0 flex-1">
              <div className="flex items-center gap-2">
                <span className="text-[13px] font-medium text-fg">{cap.label}</span>
                {!status.available ? <span className="text-xs text-faint">Unavailable here</span> : null}
              </div>
              <p className="mt-0.5 text-xs leading-4.5 text-pretty text-muted">{cap.description}</p>
              {status.note ? (
                <p className={cx("mt-1 text-xs leading-4.5 text-pretty", status.available ? "text-faint" : "text-warn")}>
                  {status.note}
                </p>
              ) : null}
            </div>
            <div className="shrink-0 pt-0.5">
              <Switch
                checked={checked}
                onChange={(next) => onChange(cap.key, next)}
                busy={busy === cap.key}
                disabled={disabled}
                label={cap.switchLabel}
              />
            </div>
          </div>
        );
      })}
    </div>
  );
}

/** Quiet composer toolbar trigger opening the Capabilities / Permissions popover. */
export function CapabilitiesButton({
  values,
  onChange,
  defaults,
  onReset,
  context,
  busy,
  disabled,
  scopeNote,
}: {
  values: CapabilityValues;
  onChange: (key: CapabilityKey, enabled: boolean) => void;
  /** Project defaults (when shown on a new chat) to allow one-click reset when overridden. */
  defaults?: CapabilityValues;
  onReset?: () => void;
  context?: CapabilityContext;
  busy?: CapabilityKey | null;
  disabled?: boolean;
  /** Quiet note shown in the popover header. */
  scopeNote?: string;
}) {
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLButtonElement>(null);
  const summary = capabilitiesButtonLabel(values);
  const overridden = defaults ? capabilitiesDiffer(values, defaults) : false;

  return (
    <>
      <button
        ref={anchor}
        type="button"
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-label={`Capabilities: ${summary}`}
        title={`Agent capabilities: ${summary}`}
        disabled={disabled}
        onClick={() => setOpen((o) => !o)}
        className={cx(
          "inline-flex h-7 max-w-full min-w-0 shrink-0 items-center gap-1.5 rounded-lg px-2 text-xs text-muted hover:bg-fg/[0.06] hover:text-fg disabled:cursor-not-allowed disabled:opacity-50 pointer-coarse:h-11",
          (open || values.desktop) && "text-fg",
          open && "bg-fg/[0.06]",
        )}
      >
        <IconSettings size={13} className="shrink-0 text-faint" />
        <span className="truncate max-sm:hidden">{summary}</span>
      </button>
      {open ? (
        <Popover anchor={anchor} align="start" onClose={() => setOpen(false)} className="w-84 max-w-[calc(100vw-1rem)]">
          <div role="dialog" aria-label="Agent capabilities" className="p-3">
            <div className="mb-2 flex items-baseline justify-between gap-2">
              <div>
                <p className="text-xs font-medium text-fg">Capabilities</p>
                {scopeNote ? <p className="text-xs text-faint">{scopeNote}</p> : null}
              </div>
              {overridden && onReset ? (
                <button
                  type="button"
                  onClick={onReset}
                  className="shrink-0 text-xs text-muted underline-offset-2 hover:text-fg hover:underline"
                >
                  Use project defaults
                </button>
              ) : null}
            </div>
            <CapabilityList values={values} onChange={onChange} context={context} busy={busy} disabled={disabled} compact />
          </div>
        </Popover>
      ) : null}
    </>
  );
}
