// Dedicated, extensible Permissions / Capabilities UI (`lib/capabilities.ts`):
// `CapabilityList`: clean list of toggles with plain descriptions and node availability notes
// (used inside `RunSettings` and in Project Settings).
import { Switch } from "../../components/form";
import { IconGlobe, IconMonitor } from "../../components/icons";
import { cx } from "../../components/ui";
import {
  CAPABILITIES,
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
