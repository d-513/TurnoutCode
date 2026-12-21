// `Field`: label, control, hint and error as one unit. Controls inside pick up the id, the
// description and the invalid state from context, so a form only writes its label once.
import { createContext, useContext, useId, type ReactNode } from "react";
import { cx } from "../../lib/cx";
import { IconAlert } from "../icons";

type FieldState = { id: string; describedBy?: string; invalid: boolean };
const FieldContext = createContext<FieldState | null>(null);

/** Props a control takes over from the `Field` around it. Explicit props win. */
export function useControl(p: { id?: string; invalid?: boolean; "aria-describedby"?: string; "aria-invalid"?: unknown }) {
  const field = useContext(FieldContext);
  const mine = field && (p.id === undefined || p.id === field.id) ? field : null;
  const invalid = p.invalid ?? (p["aria-invalid"] === true || p["aria-invalid"] === "true" || (mine?.invalid ?? false));
  return {
    id: p.id ?? mine?.id,
    "aria-describedby": cx(p["aria-describedby"], mine?.describedBy) || undefined,
    "aria-invalid": invalid || undefined,
  };
}

/** Cuts controls off from the Field above, for composites with several inputs of their own. */
export function FieldBoundary({ children }: { children: ReactNode }) {
  return <FieldContext value={null}>{children}</FieldContext>;
}

export function Message({ id, error, hint }: { id?: string; error?: ReactNode; hint?: ReactNode }) {
  return (
    <div id={id} aria-live="polite">
      {error ? (
        <p className="mt-1.5 flex items-start gap-1.5 text-2xs text-err">
          <IconAlert size={12} className="mt-0.5 shrink-0" />
          <span className="min-w-0 break-words">{error}</span>
        </p>
      ) : hint ? (
        <p className="mt-1.5 text-2xs text-pretty text-faint">{hint}</p>
      ) : null}
    </div>
  );
}

/**
 * One labelled control. `children` is the control, or a function that gets the control's id.
 * `group` = several controls share the label (cards, key/value rows): it becomes a labelled group.
 */
export function Field({
  label,
  hint,
  error,
  optional,
  group,
  action,
  children,
  className,
}: {
  label: ReactNode;
  hint?: ReactNode;
  error?: ReactNode;
  optional?: boolean;
  group?: boolean;
  /** Small control at the end of the label row (a link, a reset button). */
  action?: ReactNode;
  children: ReactNode | ((id: string) => ReactNode);
  className?: string;
}) {
  const id = useId();
  const labelId = `${id}-label`;
  const messageId = `${id}-message`;
  const describedBy = error || hint ? messageId : undefined;
  const body = typeof children === "function" ? children(id) : children;
  return (
    <div
      className={cx("field", className)}
      {...(group ? { role: "group", "aria-labelledby": labelId, "aria-describedby": describedBy } : {})}
    >
      <div className="mb-1.5 flex items-baseline gap-2 text-xs">
        {group ? (
          <span id={labelId} className="font-medium text-muted">
            {label}
          </span>
        ) : (
          <label id={labelId} htmlFor={id} className="font-medium text-muted">
            {label}
          </label>
        )}
        {optional ? <span className="text-2xs text-faint">Optional</span> : null}
        {action ? <span className="ml-auto">{action}</span> : null}
      </div>
      <FieldContext value={group ? null : { id, describedBy, invalid: !!error }}>{body}</FieldContext>
      <Message id={messageId} error={error} hint={hint} />
    </div>
  );
}

/** `Field` for settings pages: label and hint on the left, control on the right, stacked on phones. */
export function FieldRow({
  label,
  hint,
  error,
  action,
  wide,
  group,
  children,
}: {
  label: ReactNode;
  hint?: ReactNode;
  error?: ReactNode;
  /** Sits next to the control, e.g. a Reset button. */
  action?: ReactNode;
  /** Keep a wider control column (paths, URLs, tokens, radio cards). */
  wide?: boolean;
  /** Several controls share the label (radio cards, checkboxes, lists): becomes a labelled group. */
  group?: boolean;
  children: ReactNode | ((id: string) => ReactNode);
}) {
  const id = useId();
  const labelId = `${id}-label`;
  const describedBy = cx(!!hint && `${id}-hint`, !!error && `${id}-message`) || undefined;
  return (
    <div
      className={cx("flex flex-col gap-2 py-3.5 md:flex-row md:items-start md:gap-6", !wide && "@min-[44rem]:justify-between")}
      {...(group ? { role: "group", "aria-labelledby": labelId, "aria-describedby": describedBy } : {})}
    >
      <div className={cx("min-w-0 md:w-52 md:shrink-0 md:pt-1.5", !wide && "@min-[44rem]:w-auto @min-[44rem]:flex-1 @min-[44rem]:max-w-[26rem]")}>
        {group ? (
          <span id={labelId} className="block text-sm font-medium text-fg">
            {label}
          </span>
        ) : (
          <label id={labelId} htmlFor={id} className="block text-sm font-medium text-fg">
            {label}
          </label>
        )}
        {hint ? (
          <p id={`${id}-hint`} className="mt-0.5 text-2xs leading-relaxed text-pretty text-faint">
            {hint}
          </p>
        ) : null}
      </div>
      <div className={cx("min-w-0 flex-1", !wide && "@min-[44rem]:w-80 @min-[44rem]:flex-none @min-[44rem]:shrink-0")}>
        <div className="flex items-center gap-2">
          <div className="min-w-0 flex-1">
            <FieldContext value={group ? null : { id, describedBy, invalid: !!error }}>{typeof children === "function" ? children(id) : children}</FieldContext>
          </div>
          {action}
        </div>
        <Message id={`${id}-message`} error={error} />
      </div>
    </div>
  );
}
