// Shared UI primitives — the Turnout design system in React. OWNER: W5 (Stage 1 design system).
//
// Conventions for feature code:
//  * Compose these instead of re-styling raw elements; reach for tokens (`bg-surface`,
//    `border-line`, `text-muted`, …) from index.css when you do need custom markup.
//  * Status color comes from a `Tone` (lib/format.ts) via `toneText` / `toneBg` / `toneSoft`.
//  * `Button variant="primary"` is the single white CTA per view; `accent` (cobalt) is for
//    in-context confirmations (Send, Run); everything else is `secondary` / `ghost`.
//  * Never put the word "Block" in user-facing copy — say chat / session / branch / node.
import {
  Children,
  cloneElement,
  isValidElement,
  useCallback,
  useEffect,
  useId,
  useRef,
  useState,
  type AnchorHTMLAttributes,
  type ButtonHTMLAttributes,
  type ComponentProps,
  type CSSProperties,
  type HTMLAttributes,
  type ReactElement,
  type ReactNode,
} from "react";
import type { Tone } from "../lib/format";
import { IconAlert, IconCheck, IconCopy, IconX } from "./icons";

export function cx(...c: (string | false | null | undefined)[]): string {
  return c.filter(Boolean).join(" ");
}

// --- tones ------------------------------------------------------------------------------

const TONE_TEXT: Record<Tone, string> = {
  muted: "text-muted",
  info: "text-info",
  ok: "text-ok",
  warn: "text-warn",
  err: "text-err",
  merge: "text-merge",
  accent: "text-accent-soft",
};
const TONE_BG: Record<Tone, string> = {
  muted: "bg-faint",
  info: "bg-info",
  ok: "bg-ok",
  warn: "bg-warn",
  err: "bg-err",
  merge: "bg-merge",
  accent: "bg-accent",
};
/** Low-intensity tinted chip: 10% fill + 20% inset ring + tone text. */
const TONE_SOFT: Record<Tone, string> = {
  muted: "bg-white/[0.04] text-muted ring-white/[0.08]",
  info: "bg-info/10 text-info ring-info/20",
  ok: "bg-ok/10 text-ok ring-ok/20",
  warn: "bg-warn/10 text-warn ring-warn/20",
  err: "bg-err/10 text-err ring-err/20",
  merge: "bg-merge/10 text-merge ring-merge/20",
  accent: "bg-accent/12 text-accent-soft ring-accent/25",
};
export const toneText = (t: Tone) => TONE_TEXT[t];
export const toneBg = (t: Tone) => TONE_BG[t];
/** Tinted background + ring + text classes (use with `ring-1 ring-inset`). */
export const toneSoft = (t: Tone) => TONE_SOFT[t];

/** CSS color for branch rail `i` (wraps over the 6-color `--rail-N` palette). */
export const railVar = (i: number) => `var(--rail-${((i % 6) + 6) % 6})`;

/** Stable rail index for an arbitrary string (branch / project name). */
export function railIndex(key: string): number {
  let h = 0;
  for (let i = 0; i < key.length; i++) h = (h * 31 + key.charCodeAt(i)) | 0;
  return Math.abs(h) % 6;
}

// --- buttons ----------------------------------------------------------------------------

export type ButtonVariant = "primary" | "accent" | "secondary" | "ghost" | "danger";
export type ButtonSize = "xs" | "sm" | "md" | "lg";

const VARIANT: Record<ButtonVariant, string> = {
  primary:
    "bg-primary text-primary-ink font-medium hover:bg-primary-hover active:bg-[#d4d4d8] shadow-[inset_0_-1px_0_rgb(0_0_0/0.12),0_1px_2px_rgb(0_0_0/0.4)] disabled:bg-white/[0.07] disabled:text-faint disabled:shadow-none disabled:opacity-100",
  accent:
    "bg-accent text-accent-ink font-medium hover:bg-accent-hover shadow-[inset_0_1px_0_rgb(255_255_255/0.15),0_1px_2px_rgb(0_0_0/0.4)]",
  secondary:
    "bg-raised text-fg ring-1 ring-inset ring-line-strong hover:bg-hover hover:ring-white/20 shadow-hairline",
  ghost: "text-muted hover:text-fg hover:bg-white/[0.05] active:bg-white/[0.08]",
  danger: "text-err ring-1 ring-inset ring-err/30 hover:bg-err/10 hover:ring-err/45",
};
const SIZE: Record<ButtonSize, string> = {
  xs: "h-6 px-2 text-2xs gap-1 rounded-[5px]",
  sm: "h-7 px-2.5 text-xs gap-1.5 rounded-md",
  md: "h-8 px-3 text-sm gap-1.5 rounded-md",
  lg: "h-10 px-4 text-base gap-2 rounded-lg",
};
const ICON_SIZE: Record<ButtonSize, string> = {
  xs: "size-6 rounded-[5px]",
  sm: "size-7 rounded-md",
  md: "size-8 rounded-md",
  lg: "size-10 rounded-lg",
};
const buttonBase =
  "relative inline-flex shrink-0 items-center justify-center whitespace-nowrap select-none transition-[background-color,color,box-shadow,opacity] duration-150 disabled:pointer-events-none disabled:opacity-45";

export type ButtonProps = ButtonHTMLAttributes<HTMLButtonElement> & {
  variant?: ButtonVariant;
  size?: ButtonSize;
  busy?: boolean;
  /** Icon rendered before the label (replaced by a spinner while `busy`). */
  icon?: ReactNode;
  /** Keyboard hint rendered after the label, e.g. `⌘↵`. */
  shortcut?: string;
};

export function Button({
  variant = "secondary",
  size = "md",
  busy,
  icon,
  shortcut,
  className,
  children,
  disabled,
  ...rest
}: ButtonProps) {
  return (
    <button
      type="button"
      {...rest}
      disabled={disabled || busy}
      aria-busy={busy || undefined}
      className={cx(buttonBase, SIZE[size], VARIANT[variant], className)}
    >
      {busy ? <Spinner /> : icon}
      {children}
      {shortcut ? (
        <kbd
          aria-hidden
          className={cx(
            "ml-0.5 font-sans text-2xs",
            variant === "primary" ? "text-primary-ink/50" : variant === "accent" ? "text-white/60" : "text-faint",
          )}
        >
          {shortcut}
        </kbd>
      ) : null}
    </button>
  );
}

/** Square icon-only button. `label` is required: it becomes aria-label and the tooltip. */
export function IconButton({
  label,
  variant = "ghost",
  size = "sm",
  className,
  children,
  tooltip = true,
  ...rest
}: Omit<ButtonHTMLAttributes<HTMLButtonElement>, "aria-label"> & {
  label: string;
  variant?: ButtonVariant;
  size?: ButtonSize;
  tooltip?: boolean;
}) {
  const btn = (
    <button
      type="button"
      aria-label={label}
      {...rest}
      className={cx(buttonBase, ICON_SIZE[size], VARIANT[variant], className)}
    >
      {children}
    </button>
  );
  return tooltip ? <Tooltip content={label}>{btn}</Tooltip> : btn;
}

/** Text link styled as a button (navigation CTAs). */
export function ButtonLink({
  variant = "secondary",
  size = "md",
  icon,
  className,
  children,
  ...rest
}: AnchorHTMLAttributes<HTMLAnchorElement> & { variant?: ButtonVariant; size?: ButtonSize; icon?: ReactNode }) {
  return (
    <a {...rest} className={cx(buttonBase, SIZE[size], VARIANT[variant], className)}>
      {icon}
      {children}
    </a>
  );
}

// --- badges, dots, spinners --------------------------------------------------------------

export function Badge({
  tone = "muted",
  children,
  className,
  title,
  size = "sm",
}: {
  tone?: Tone;
  children: ReactNode;
  className?: string;
  title?: string;
  size?: "xs" | "sm";
}) {
  return (
    <span
      title={title}
      className={cx(
        "inline-flex shrink-0 items-center gap-1 rounded-[5px] font-medium leading-none whitespace-nowrap ring-1 ring-inset tabular-nums",
        size === "xs" ? "h-4 px-1 text-[10px]" : "h-5 px-1.5 text-2xs",
        TONE_SOFT[tone],
        className,
      )}
    >
      {children}
    </span>
  );
}

/** Status dot. `pulse` = a soft breathing halo (running, connecting) — never a strobe. */
export function Dot({ tone, pulse, className, label }: { tone: Tone; pulse?: boolean; className?: string; label?: string }) {
  return (
    <span
      role={label ? "img" : undefined}
      aria-label={label}
      title={label}
      className={cx(
        "relative inline-block size-2 shrink-0 rounded-full",
        TONE_BG[tone],
        TONE_TEXT[tone],
        pulse && "animate-pulse-soft",
        className,
      )}
    />
  );
}

export function Spinner({ className, size = 12 }: { className?: string; size?: number }) {
  return (
    <svg
      aria-hidden
      width={size}
      height={size}
      viewBox="0 0 16 16"
      fill="none"
      className={cx("shrink-0 animate-spin", className)}
    >
      <circle cx="8" cy="8" r="6.25" stroke="currentColor" strokeOpacity="0.2" strokeWidth="1.75" />
      <path d="M14.25 8A6.25 6.25 0 0 0 8 1.75" stroke="currentColor" strokeWidth="1.75" strokeLinecap="round" />
    </svg>
  );
}

export function Kbd({ children, className }: { children: ReactNode; className?: string }) {
  return (
    <kbd
      className={cx(
        "inline-flex h-[18px] min-w-[18px] items-center justify-center rounded-[4px] bg-white/[0.06] px-1 font-sans text-[10.5px] font-medium text-muted ring-1 ring-inset ring-white/[0.08]",
        className,
      )}
    >
      {children}
    </kbd>
  );
}

export function Skeleton({ className, style }: { className?: string; style?: CSSProperties }) {
  return <div aria-hidden className={cx("skeleton rounded-md", className)} style={style} />;
}

export function Divider({ className, vertical }: { className?: string; vertical?: boolean }) {
  return (
    <span
      role="separator"
      aria-orientation={vertical ? "vertical" : "horizontal"}
      className={cx(vertical ? "mx-1 h-4 w-px self-center" : "my-2 block h-px w-full", "bg-line", className)}
    />
  );
}

/** Letter tile for projects / nodes, tinted from the rail palette. */
export function Monogram({ name, size = 20, className }: { name: string; size?: number; className?: string }) {
  const color = railVar(railIndex(name) || 1);
  return (
    <span
      aria-hidden
      className={cx("inline-flex shrink-0 items-center justify-center font-semibold uppercase", className)}
      style={{
        width: size,
        height: size,
        borderRadius: Math.max(4, Math.round(size * 0.26)),
        fontSize: Math.round(size * 0.5),
        color,
        background: `color-mix(in oklab, ${color} 14%, transparent)`,
        boxShadow: `inset 0 0 0 1px color-mix(in oklab, ${color} 24%, transparent)`,
      }}
    >
      {name.trim().charAt(0) || "?"}
    </span>
  );
}

// --- surfaces ---------------------------------------------------------------------------

const cardBase = "block rounded-xl border border-line bg-surface shadow-card";
const cardInteractive =
  "transition-[border-color,background-color] duration-150 hover:border-line-strong hover:bg-raised";

export function Card({
  interactive,
  padded = true,
  className,
  children,
  ...rest
}: HTMLAttributes<HTMLDivElement> & { interactive?: boolean; padded?: boolean }) {
  return (
    <div {...rest} className={cx(cardBase, padded && "p-4", interactive && cardInteractive, className)}>
      {children}
    </div>
  );
}

/** Whole-card navigation link (project tiles, node rows). */
export function CardLink({ padded = true, className, children, ...rest }: AnchorHTMLAttributes<HTMLAnchorElement> & { padded?: boolean }) {
  return (
    <a {...rest} className={cx(cardBase, cardInteractive, padded && "p-4", className)}>
      {children}
    </a>
  );
}

export function CardHeader({ title, description, actions, className }: { title: ReactNode; description?: ReactNode; actions?: ReactNode; className?: string }) {
  return (
    <div className={cx("flex items-start justify-between gap-3", className)}>
      <div className="min-w-0">
        <h3 className="truncate text-sm font-medium text-fg">{title}</h3>
        {description ? <p className="mt-0.5 text-xs text-muted">{description}</p> : null}
      </div>
      {actions ? <div className="flex shrink-0 items-center gap-1.5">{actions}</div> : null}
    </div>
  );
}

/** Small section heading for lists and sidebars (sentence case, not shouty caps). */
export function SectionLabel({ children, actions, className }: { children: ReactNode; actions?: ReactNode; className?: string }) {
  return (
    <div className={cx("flex h-7 items-center justify-between gap-2 px-2 text-2xs font-medium text-faint", className)}>
      <span className="truncate">{children}</span>
      {actions}
    </div>
  );
}

// --- overlays ---------------------------------------------------------------------------

type ModalSize = "sm" | "md" | "lg" | "xl";
const MODAL_W: Record<ModalSize, string> = {
  sm: "sm:max-w-sm",
  md: "sm:max-w-md",
  lg: "sm:max-w-2xl",
  xl: "sm:max-w-4xl",
};

export function Modal({
  title,
  description,
  onClose,
  children,
  footer,
  wide,
  size,
}: {
  title: string;
  description?: ReactNode;
  onClose: () => void;
  children: ReactNode;
  footer?: ReactNode;
  /** Legacy alias for `size="lg"`. */
  wide?: boolean;
  size?: ModalSize;
}) {
  const id = useId();
  const ref = useRef<HTMLDivElement>(null);
  const close = useRef(onClose);
  useEffect(() => {
    close.current = onClose;
  }, [onClose]);

  useEffect(() => {
    const prevFocus = document.activeElement as HTMLElement | null;
    const prevOverflow = document.body.style.overflow;
    document.body.style.overflow = "hidden";
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") close.current();
      if (e.key === "Tab" && ref.current) {
        // Minimal focus trap.
        const f = ref.current.querySelectorAll<HTMLElement>(
          'a[href],button:not(:disabled),input:not(:disabled),textarea:not(:disabled),select:not(:disabled),[tabindex]:not([tabindex="-1"])',
        );
        if (!f.length) return;
        const first = f[0];
        const last = f[f.length - 1];
        if (e.shiftKey && document.activeElement === first) {
          e.preventDefault();
          last.focus();
        } else if (!e.shiftKey && document.activeElement === last) {
          e.preventDefault();
          first.focus();
        }
      }
    };
    window.addEventListener("keydown", onKey);
    (ref.current?.querySelector<HTMLElement>("[autofocus],input,textarea,select") ?? ref.current)?.focus();
    return () => {
      window.removeEventListener("keydown", onKey);
      document.body.style.overflow = prevOverflow;
      prevFocus?.focus?.();
    };
  }, []);

  return (
    <div
      className="fixed inset-0 z-50 flex animate-fade-in items-end justify-center bg-black/60 backdrop-blur-[2px] sm:items-center sm:p-6"
      onMouseDown={onClose}
    >
      <div
        ref={ref}
        role="dialog"
        aria-modal="true"
        aria-labelledby={id}
        tabIndex={-1}
        onMouseDown={(e) => e.stopPropagation()}
        className={cx(
          "pb-safe flex max-h-[92dvh] w-full animate-slide-up flex-col rounded-t-2xl bg-surface shadow-modal sm:animate-pop-in sm:rounded-xl",
          MODAL_W[size ?? (wide ? "lg" : "md")],
        )}
      >
        <header className="flex items-start justify-between gap-4 px-5 pt-4 pb-3">
          <div className="min-w-0">
            <h2 id={id} className="text-base font-semibold text-fg">
              {title}
            </h2>
            {description ? <p className="mt-0.5 text-xs text-muted">{description}</p> : null}
          </div>
          <IconButton label="Close" size="xs" tooltip={false} onClick={onClose} className="-mr-1.5">
            <IconX size={14} />
          </IconButton>
        </header>
        <div className="overflow-y-auto px-5 pb-4">{children}</div>
        {footer ? (
          <footer className="flex items-center justify-end gap-2 rounded-b-xl border-t border-line bg-bg/40 px-5 py-3">
            {footer}
          </footer>
        ) : null}
      </div>
    </div>
  );
}

type Side = "top" | "bottom" | "left" | "right";
const TIP_POS: Record<Side, string> = {
  top: "bottom-full left-1/2 mb-1.5 -translate-x-1/2",
  bottom: "top-full left-1/2 mt-1.5 -translate-x-1/2",
  left: "right-full top-1/2 mr-1.5 -translate-y-1/2",
  right: "left-full top-1/2 ml-1.5 -translate-y-1/2",
};

/**
 * CSS-only tooltip (hover + keyboard focus, 350ms delay). Wraps a single focusable child.
 * Keep content short; use `shortcut` for a key hint.
 */
export function Tooltip({
  content,
  shortcut,
  side = "top",
  children,
  className,
}: {
  content: ReactNode;
  shortcut?: string;
  side?: Side;
  children: ReactNode;
  className?: string;
}) {
  const id = useId();
  const child = Children.only(children);
  const trigger = isValidElement(child)
    ? cloneElement(child as ReactElement<{ "aria-describedby"?: string }>, { "aria-describedby": id })
    : child;
  return (
    <span className={cx("group/tip relative inline-flex", className)}>
      {trigger}
      <span
        role="tooltip"
        id={id}
        className={cx(
          "pointer-events-none absolute z-[70] flex items-center gap-1.5 rounded-md bg-overlay px-2 py-1 text-2xs font-medium whitespace-nowrap text-fg opacity-0 shadow-pop transition-opacity duration-100",
          "group-hover/tip:opacity-100 group-hover/tip:delay-[350ms] group-has-[:focus-visible]/tip:opacity-100",
          TIP_POS[side],
        )}
      >
        {content}
        {shortcut ? <Kbd className="h-4 min-w-4 text-[10px]">{shortcut}</Kbd> : null}
      </span>
    </span>
  );
}

export type MenuItem =
  | { label: ReactNode; onSelect: () => void; icon?: ReactNode; danger?: boolean; disabled?: boolean; shortcut?: string }
  | "separator";

/** Dropdown menu: click the trigger, pick an item; closes on Esc / outside click / select. */
export function Menu({
  trigger,
  items,
  align = "end",
  label = "More actions",
}: {
  trigger?: ReactNode;
  items: MenuItem[];
  align?: "start" | "end";
  label?: string;
}) {
  const [open, setOpen] = useState(false);
  const root = useRef<HTMLDivElement>(null);
  const hide = useCallback(() => setOpen(false), []);
  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => !root.current?.contains(e.target as Node) && hide();
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") hide();
      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        const els = [...(root.current?.querySelectorAll<HTMLElement>('[role="menuitem"]:not(:disabled)') ?? [])];
        const i = els.indexOf(document.activeElement as HTMLElement);
        els[(i + (e.key === "ArrowDown" ? 1 : -1) + els.length) % els.length]?.focus();
      }
    };
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    root.current?.querySelector<HTMLElement>('[role="menuitem"]')?.focus();
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [open, hide]);
  return (
    <div ref={root} className="relative inline-flex">
      <button
        type="button"
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={trigger ? undefined : label}
        onClick={() => setOpen((o) => !o)}
        className={cx(buttonBase, trigger ? "" : ICON_SIZE.sm, VARIANT.ghost, open && "bg-white/[0.06] text-fg")}
      >
        {trigger ?? <MoreGlyph />}
      </button>
      {open ? (
        <div
          role="menu"
          className={cx(
            "absolute top-full z-[65] mt-1 min-w-44 animate-pop-in rounded-lg bg-overlay p-1 shadow-pop",
            align === "end" ? "right-0" : "left-0",
          )}
        >
          {items.map((it, i) =>
            it === "separator" ? (
              <div key={i} className="my-1 h-px bg-line" />
            ) : (
              <button
                key={i}
                type="button"
                role="menuitem"
                disabled={it.disabled}
                onClick={() => {
                  hide();
                  it.onSelect();
                }}
                className={cx(
                  "flex h-8 w-full items-center gap-2 rounded-md px-2 text-left text-sm outline-none disabled:opacity-40",
                  it.danger ? "text-err hover:bg-err/10 focus:bg-err/10" : "text-fg hover:bg-white/[0.06] focus:bg-white/[0.06]",
                )}
              >
                {it.icon ? <span className={it.danger ? "" : "text-muted"}>{it.icon}</span> : null}
                <span className="flex-1 truncate">{it.label}</span>
                {it.shortcut ? <span className="text-2xs text-faint">{it.shortcut}</span> : null}
              </button>
            ),
          )}
        </div>
      ) : null}
    </div>
  );
}

function MoreGlyph() {
  return (
    <svg width="16" height="16" viewBox="0 0 24 24" aria-hidden fill="currentColor">
      <circle cx="6" cy="12" r="1.6" />
      <circle cx="12" cy="12" r="1.6" />
      <circle cx="18" cy="12" r="1.6" />
    </svg>
  );
}

// --- segmented control / tabs --------------------------------------------------------------

export type SegmentOption<T extends string> = { value: T; label: ReactNode; icon?: ReactNode; title?: string };

/** Pill-style segmented control (role=tablist). Use for view modes and small tab sets. */
export function Segmented<T extends string>({
  value,
  onChange,
  options,
  size = "sm",
  className,
  label,
}: {
  value: T;
  onChange: (v: T) => void;
  options: SegmentOption<T>[];
  size?: "sm" | "md";
  className?: string;
  label?: string;
}) {
  return (
    <div
      role="tablist"
      aria-label={label}
      className={cx("inline-flex items-center gap-0.5 rounded-lg bg-white/[0.035] p-0.5 ring-1 ring-inset ring-line", className)}
    >
      {options.map((o) => {
        const on = o.value === value;
        return (
          <button
            key={o.value}
            type="button"
            role="tab"
            aria-selected={on}
            title={o.title}
            onClick={() => onChange(o.value)}
            className={cx(
              "inline-flex flex-1 items-center justify-center gap-1.5 rounded-md font-medium whitespace-nowrap transition-[background-color,color,box-shadow] duration-150",
              size === "sm" ? "h-6 px-2.5 text-xs" : "h-7 px-3 text-sm",
              on ? "bg-active text-fg shadow-[0_1px_2px_rgb(0_0_0/0.4),inset_0_1px_0_rgb(255_255_255/0.06)]" : "text-muted hover:text-fg",
            )}
          >
            {o.icon}
            {o.label}
          </button>
        );
      })}
    </div>
  );
}

/** Underline tabs for page-level navigation (links). */
export function TabBar({
  tabs,
  className,
}: {
  tabs: { href: string; label: ReactNode; icon?: ReactNode; active: boolean; badge?: ReactNode }[];
  className?: string;
}) {
  return (
    <nav className={cx("scrollbar-none flex items-center gap-1 overflow-x-auto border-b border-line", className)}>
      {tabs.map((t) => (
        <a
          key={t.href}
          href={t.href}
          aria-current={t.active ? "page" : undefined}
          className={cx(
            "relative inline-flex h-9 shrink-0 items-center gap-1.5 px-2.5 text-sm font-medium transition-colors",
            t.active ? "text-fg" : "text-muted hover:text-fg",
          )}
        >
          {t.icon}
          {t.label}
          {t.badge}
          {t.active ? <span className="absolute inset-x-2 -bottom-px h-px bg-fg" /> : null}
        </a>
      ))}
    </nav>
  );
}

// --- forms ------------------------------------------------------------------------------

export function Field({
  label,
  hint,
  error,
  children,
  className,
}: {
  label: string;
  hint?: ReactNode;
  error?: string | null;
  children: (id: string) => ReactNode;
  className?: string;
}) {
  const id = useId();
  return (
    <div className={cx("mb-3.5", className)}>
      <label htmlFor={id} className="mb-1.5 block text-xs font-medium text-muted">
        {label}
      </label>
      {children(id)}
      {error ? (
        <p className="mt-1.5 text-2xs text-err">{error}</p>
      ) : hint ? (
        <p className="mt-1.5 text-2xs text-faint">{hint}</p>
      ) : null}
    </div>
  );
}

export const inputCls = cx(
  "w-full rounded-md bg-black/25 text-sm text-fg ring-1 ring-inset ring-line-strong placeholder:text-ghost",
  "transition-[box-shadow,background-color] duration-150",
  "hover:ring-white/20 focus:bg-black/35 focus:ring-accent/70 focus:outline-none focus:shadow-[0_0_0_3px_rgb(59_130_246/0.18)]",
  "disabled:cursor-not-allowed disabled:opacity-50 aria-[invalid=true]:ring-err/60",
);

export function Input({ className, ...props }: ComponentProps<"input">) {
  return <input {...props} className={cx(inputCls, "h-8 px-2.5", className)} />;
}

export function Textarea({ className, ...props }: ComponentProps<"textarea">) {
  return <textarea {...props} className={cx(inputCls, "min-h-20 resize-y px-2.5 py-2 leading-relaxed", className)} />;
}

const CHEVRON =
  "url(\"data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='16' height='16' viewBox='0 0 24 24' fill='none' stroke='%2371717a' stroke-width='2' stroke-linecap='round' stroke-linejoin='round'%3E%3Cpath d='m8 10 4 4 4-4'/%3E%3C/svg%3E\")";

export function Select({ children, className, style, ...props }: ComponentProps<"select">) {
  return (
    <select
      {...props}
      style={{ backgroundImage: CHEVRON, backgroundRepeat: "no-repeat", backgroundPosition: "right 6px center", ...style }}
      className={cx(inputCls, "h-8 appearance-none pr-7 pl-2.5", className)}
    >
      {children}
    </select>
  );
}

/** Accessible on/off toggle. */
export function Switch({
  checked,
  onChange,
  label,
  disabled,
  id,
}: {
  checked: boolean;
  onChange: (v: boolean) => void;
  label?: string;
  disabled?: boolean;
  id?: string;
}) {
  return (
    <button
      type="button"
      role="switch"
      id={id}
      aria-checked={checked}
      aria-label={label}
      disabled={disabled}
      onClick={() => onChange(!checked)}
      className={cx(
        "relative inline-flex h-[18px] w-8 shrink-0 items-center rounded-full transition-colors duration-150 disabled:opacity-45",
        checked ? "bg-accent" : "bg-white/[0.12]",
      )}
    >
      <span
        className={cx(
          "inline-block size-3.5 rounded-full bg-white shadow-[0_1px_2px_rgb(0_0_0/0.4)] transition-transform duration-150 ease-snappy",
          checked ? "translate-x-4" : "translate-x-0.5",
        )}
      />
    </button>
  );
}

// --- feedback ---------------------------------------------------------------------------

export function EmptyState({
  title,
  description,
  icon,
  action,
  children,
  compact,
  className,
}: {
  title: string;
  description?: ReactNode;
  icon?: ReactNode;
  action?: ReactNode;
  children?: ReactNode;
  compact?: boolean;
  className?: string;
}) {
  const body = description ?? children;
  return (
    <div
      className={cx(
        "flex flex-col items-center justify-center rounded-xl border border-dashed border-line-strong/70 text-center",
        compact ? "px-4 py-8" : "px-6 py-14",
        className,
      )}
    >
      {icon ? (
        <div className="mb-4 flex size-10 items-center justify-center rounded-xl bg-raised text-muted shadow-card ring-1 ring-line">
          {icon}
        </div>
      ) : null}
      <p className="text-sm font-medium text-fg">{title}</p>
      {body ? <div className="mt-1 max-w-sm text-xs leading-relaxed text-muted">{body}</div> : null}
      {action ? <div className="mt-5 flex items-center gap-2">{action}</div> : null}
    </div>
  );
}

/** Legacy name kept for existing views — prefer `EmptyState`. */
export function Empty({ title, children, action }: { title: string; children?: ReactNode; action?: ReactNode }) {
  return <EmptyState title={title} action={action}>{children}</EmptyState>;
}

export function ErrorLine({ error, className }: { error: string | null; className?: string }) {
  if (!error) return null;
  return (
    <p
      role="alert"
      className={cx(
        "mb-3 flex items-start gap-2 rounded-md bg-err/[0.08] px-2.5 py-2 text-xs text-err ring-1 ring-inset ring-err/20",
        className,
      )}
    >
      <IconAlert size={14} className="mt-px shrink-0" />
      <span className="min-w-0 break-words">{error}</span>
    </p>
  );
}

export function CopyButton({ text, label = "Copy" }: { text: string; label?: string }) {
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!copied) return;
    const t = setTimeout(() => setCopied(false), 1400);
    return () => clearTimeout(t);
  }, [copied]);
  return (
    <Button
      size="sm"
      variant="ghost"
      onClick={() => {
        void navigator.clipboard?.writeText(text);
        setCopied(true);
      }}
      aria-label={label}
      title={label}
      icon={copied ? <IconCheck size={13} className="text-ok" /> : <IconCopy size={13} />}
    >
      {copied ? "Copied" : label}
    </Button>
  );
}
