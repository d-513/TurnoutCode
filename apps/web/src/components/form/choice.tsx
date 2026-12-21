// Checkboxes, radio cards and switches. The native input is always there and does the work
// (keyboard, forms, screen readers); CSS in index.css only changes how it looks.
import { useEffect, useId, useRef, type ComponentProps, type ReactNode } from "react";
import { cx } from "../../lib/cx";
import { Spinner } from "../ui";
import { useControl } from "./field";

type ToggleProps = Omit<ComponentProps<"input">, "type" | "onChange" | "checked"> & {
  checked: boolean;
  onValue: (checked: boolean) => void;
  invalid?: boolean;
};

function Box({ indeterminate, checked, onValue, className, invalid, ...rest }: ToggleProps & { indeterminate?: boolean }) {
  const ref = useRef<HTMLInputElement>(null);
  useEffect(() => {
    if (ref.current) ref.current.indeterminate = !!indeterminate;
  }, [indeterminate, checked]);
  return (
    <input
      {...rest}
      ref={ref}
      type="checkbox"
      checked={checked}
      aria-invalid={invalid || undefined}
      onChange={(e) => onValue(e.target.checked)}
      className={cx("check", className)}
    />
  );
}

/** Without `label`, pass `aria-label` (tables, or rows that bring their own <label>). */
export function Checkbox({
  label,
  description,
  className,
  ...rest
}: ToggleProps & { label?: ReactNode; description?: ReactNode; indeterminate?: boolean }) {
  const id = useId();
  if (!label) return <Box {...rest} className={className} />;
  return (
    <label className={cx("choice", className)}>
      <Box {...rest} aria-labelledby={`${id}-l`} aria-describedby={description ? `${id}-d` : undefined} />
      <span className="min-w-0">
        <span id={`${id}-l`} className="block text-sm text-fg">
          {label}
        </span>
        {description ? (
          <span id={`${id}-d`} className="mt-0.5 block text-2xs leading-relaxed text-pretty text-faint">
            {description}
          </span>
        ) : null}
      </span>
    </label>
  );
}

type CardContent = { title: ReactNode; description?: ReactNode; icon?: ReactNode; badge?: ReactNode };

function CardBody({ id, title, description, icon, badge }: CardContent & { id: string }) {
  return (
    <>
      {icon ? <span className="mt-0.5 shrink-0 text-faint">{icon}</span> : null}
      <span className="min-w-0 flex-1">
        <span className="flex items-center gap-2">
          <span id={`${id}-l`} className="text-sm font-medium text-fg">
            {title}
          </span>
          {badge}
        </span>
        {description ? (
          <span id={`${id}-d`} className="mt-0.5 block text-xs text-pretty text-muted">
            {description}
          </span>
        ) : null}
      </span>
    </>
  );
}

/** A checkbox whose whole card is the hit area. */
export function CheckboxCard({ title, description, icon, badge, className, ...rest }: Omit<ToggleProps, "title"> & CardContent & { indeterminate?: boolean }) {
  const id = useId();
  return (
    <label className={cx("choice-card", className)}>
      <Box {...rest} aria-labelledby={`${id}-l`} aria-describedby={description ? `${id}-d` : undefined} />
      <CardBody id={id} title={title} description={description} icon={icon} badge={badge} />
    </label>
  );
}

export type RadioOption<T extends string> = { value: T; title: ReactNode; description?: ReactNode; icon?: ReactNode; badge?: ReactNode; disabled?: boolean };

/** Pick one of a few options that each need a sentence. Arrow keys move, like any radio group. */
export function RadioCards<T extends string>({
  label,
  value,
  onChange,
  options,
  columns = 1,
  disabled,
  invalid,
  className,
}: {
  /** Accessible name. Use `Field group` for a visible one. */
  label: string;
  value: T | null;
  onChange: (value: T) => void;
  options: RadioOption<T>[];
  columns?: 1 | 2 | 3;
  disabled?: boolean;
  invalid?: boolean;
  className?: string;
}) {
  const name = useId();
  return (
    <div
      role="radiogroup"
      aria-label={label}
      aria-invalid={invalid || undefined}
      className={cx("grid gap-2", columns === 2 && "sm:grid-cols-2", columns === 3 && "sm:grid-cols-3", className)}
    >
      {options.map((o) => (
        <label key={o.value} className="choice-card">
          <input
            type="radio"
            name={name}
            value={o.value}
            checked={o.value === value}
            disabled={disabled || o.disabled}
            aria-labelledby={`${name}-${o.value}-l`}
            aria-describedby={o.description ? `${name}-${o.value}-d` : undefined}
            onChange={() => onChange(o.value)}
            className="check check-radio"
          />
          <CardBody id={`${name}-${o.value}`} title={o.title} description={o.description} icon={o.icon} badge={o.badge} />
        </label>
      ))}
    </div>
  );
}

/** On/off that takes effect at once. Use `Checkbox` when it waits for a Save button. */
export function Switch({
  checked,
  onChange,
  label,
  disabled,
  busy,
  id,
  className,
  ...rest
}: {
  checked: boolean;
  onChange: (v: boolean) => void;
  label?: string;
  disabled?: boolean;
  /** Being applied: locked, with a spinner in the knob. */
  busy?: boolean;
  id?: string;
  className?: string;
  "aria-labelledby"?: string;
  "aria-describedby"?: string;
}) {
  const control = useControl({ id, "aria-describedby": rest["aria-describedby"] });
  return (
    <span className={cx("switch", className)}>
      <input
        id={control.id}
        type="checkbox"
        role="switch"
        checked={checked}
        // Implied by the checkbox; spelled out for tools that only look at the role.
        aria-checked={checked}
        aria-label={label}
        aria-labelledby={rest["aria-labelledby"]}
        aria-describedby={control["aria-describedby"]}
        aria-busy={busy || undefined}
        disabled={disabled || busy}
        onChange={(e) => onChange(e.target.checked)}
      />
      <span aria-hidden className="switch-knob">
        {busy ? <Spinner size={10} /> : null}
      </span>
    </span>
  );
}

/** A setting: title and description on the left, switch on the right. The whole row toggles it. */
export function SwitchRow({
  title,
  description,
  icon,
  className,
  ...rest
}: {
  title: ReactNode;
  description?: ReactNode;
  icon?: ReactNode;
  checked: boolean;
  onChange: (v: boolean) => void;
  disabled?: boolean;
  busy?: boolean;
  className?: string;
}) {
  const id = useId();
  return (
    <label className={cx("switch-row", className)}>
      {icon ? <span className="mt-0.5 shrink-0 text-faint">{icon}</span> : null}
      <span className="min-w-0 flex-1">
        <span id={`${id}-l`} className="block text-sm font-medium text-fg">
          {title}
        </span>
        {description ? (
          <span id={`${id}-d`} className="mt-0.5 block text-2xs leading-relaxed text-pretty text-faint">
            {description}
          </span>
        ) : null}
      </span>
      <Switch {...rest} aria-labelledby={`${id}-l`} aria-describedby={description ? `${id}-d` : undefined} />
    </label>
  );
}
