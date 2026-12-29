// Dedicated, extensible Permissions / Capabilities UI (`lib/capabilities.ts`):
// - Headless browser toggle
// - Mutually exclusive Desktop CUA selector (`off` | `isolated` | `host`) with platform
//   availability diagnostics and honest safety notice for Host session mode.
import { useId, useRef, type KeyboardEvent } from "react";
import type { DesktopMode } from "../../bindings";
import { Switch } from "../../components/form";
import { IconGlobe, IconMonitor } from "../../components/icons";
import { cx } from "../../components/ui";
import {
  DESKTOP_MODE_OPTIONS,
  desktopModeAvailability,
  type CapabilityContext,
  type CapabilityKey,
  type CapabilityValues,
} from "../../lib/capabilities";

export function CapabilityList({
  values,
  onChange,
  context,
  busy,
  disabled,
  compact = false,
}: {
  values: CapabilityValues;
  onChange: <K extends CapabilityKey>(key: K, value: CapabilityValues[K]) => void;
  context?: CapabilityContext;
  busy?: CapabilityKey | null;
  disabled?: boolean;
  compact?: boolean;
}) {
  const groupId = useId();
  const groupRef = useRef<HTMLDivElement>(null);
  const activeOption = DESKTOP_MODE_OPTIONS.find((o) => o.value === values.desktop) ?? DESKTOP_MODE_OPTIONS[0];
  const desktopStatus = desktopModeAvailability(values.desktop, context);
  const isolatedAvail = desktopModeAvailability("isolated", context);
  const hostAvail = desktopModeAvailability("host", context);

  const onRadioKeyDown = (e: KeyboardEvent) => {
    if (e.key !== "ArrowLeft" && e.key !== "ArrowRight") return;
    const all = [...(groupRef.current?.querySelectorAll<HTMLElement>('[role="radio"]:not(:disabled)') ?? [])];
    const i = all.indexOf(document.activeElement as HTMLElement);
    if (i < 0) return;
    e.preventDefault();
    const step = e.key === "ArrowLeft" ? -1 : 1;
    const next = all[(i + step + all.length) % all.length];
    next.focus();
  };

  return (
    <div className="divide-y divide-line-soft">
      {/* Headless browser */}
      <div className={cx("flex items-start gap-3", compact ? "py-2.5 first:pt-1" : "py-3 first:pt-1")}>
        <span className="mt-0.5 shrink-0">
          <IconGlobe size={14} className="shrink-0 text-faint" />
        </span>
        <div className="min-w-0 flex-1">
          <span className="text-[13px] font-medium text-fg">Headless browser</span>
          <p className="mt-0.5 text-xs leading-4.5 text-pretty text-muted">
            Open pages, inspect accessibility trees, and test local dev servers in an isolated browser.
          </p>
        </div>
        <div className="shrink-0 pt-0.5">
          <Switch
            checked={values.browser}
            onChange={(next) => onChange("browser", next)}
            busy={busy === "browser"}
            disabled={disabled}
            label="Headless browser"
          />
        </div>
      </div>

      {/* Mutually exclusive Computer Use / Desktop screen mode */}
      <div className={cx("flex items-start gap-3", compact ? "py-2.5 last:pb-1" : "py-3 last:pb-1")}>
        <span className="mt-0.5 shrink-0">
          <IconMonitor size={14} className="shrink-0 text-faint" />
        </span>
        <div className="min-w-0 flex-1">
          <div className="flex items-center justify-between gap-2">
            <span id={groupId} className="text-[13px] font-medium text-fg">
              Desktop screen
            </span>
            {values.desktop !== "off" && !desktopStatus.available ? (
              <span className="text-xs text-warn">Unavailable here</span>
            ) : null}
          </div>
          <div
            ref={groupRef}
            role="radiogroup"
            aria-labelledby={groupId}
            onKeyDown={onRadioKeyDown}
            className="mt-1.5 flex gap-0.5 rounded-xl bg-fg/[0.05] p-[3px]"
          >
            {DESKTOP_MODE_OPTIONS.map((opt) => {
              const selected = values.desktop === opt.value;
              const optAvail =
                opt.value === "isolated"
                  ? isolatedAvail.available
                  : opt.value === "host"
                    ? hostAvail.available
                    : true;
              return (
                <button
                  key={opt.value}
                  type="button"
                  role="radio"
                  aria-checked={selected}
                  aria-busy={(busy === "desktop" && selected) || undefined}
                  tabIndex={selected ? 0 : -1}
                  disabled={disabled}
                  onClick={() => onChange("desktop", opt.value as DesktopMode)}
                  className={cx(
                    "flex h-7 flex-1 items-center justify-center rounded-lg px-2 text-xs whitespace-nowrap transition-colors disabled:cursor-not-allowed disabled:opacity-50 pointer-coarse:h-10",
                    selected
                      ? "bg-overlay font-medium text-fg shadow-[0_1px_2px_oklch(0_0_0/0.08)] outline outline-fg/35 -outline-offset-1"
                      : optAvail
                        ? "text-muted hover:bg-fg/[0.06] hover:text-fg"
                        : "text-faint hover:bg-fg/[0.05]",
                  )}
                >
                  {opt.label}
                </button>
              );
            })}
          </div>
          <p className="mt-1.5 text-xs leading-4.5 text-pretty text-muted">{activeOption.description}</p>
          {desktopStatus.note ? (
            <p className={cx("mt-1 text-xs leading-4.5 text-pretty", desktopStatus.available ? "text-faint" : "text-warn")}>
              {desktopStatus.note}
            </p>
          ) : null}
          {values.desktop === "host" ? (
            <p
              role="note"
              className="mt-1.5 rounded-lg border border-warn/30 bg-warn/5 px-2.5 py-1.5 text-xs leading-4.5 text-pretty text-fg"
            >
              Host session shares your real cursor, keyboard, clipboard, and open apps (one chat at a time). You can
              click <span className="font-medium">Pause agent</span> in the Screen panel at any moment to stop input.
            </p>
          ) : null}
        </div>
      </div>
    </div>
  );
}
