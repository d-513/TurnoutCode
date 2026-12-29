// Shared UI primitives — the Turnout design system in React. OWNER: W5 (Stage 1 design system).
//
// Conventions for feature code:
//  * Compose these instead of re-styling raw elements; reach for tokens (`bg-surface`,
//    `border-line`, `text-muted`, …) from index.css when you do need custom markup.
//  * Colour comes from a `Tone` (lib/format.ts) via `toneText`, and only where it tells something.
//  * `Button variant="primary"` is the single ink CTA per view; everything else is `secondary` / `ghost`.
//  * Text buttons, tabs and headings carry no icon. Icons are for icon-only controls, menus and file rows.
//  * Never put the word "Block" in user-facing copy — say chat / session / branch / node.
import {
  Children,
  cloneElement,
  createContext,
  isValidElement,
  useContext,
  useCallback,
  useEffect,
  useId,
  useRef,
  useState,
  type AnchorHTMLAttributes,
  type ButtonHTMLAttributes,
  type CSSProperties,
  type KeyboardEvent as ReactKeyboardEvent,
  type ReactElement,
  type ReactNode,
} from "react";
import type { Tone } from "../lib/format";
import { IconAlert, IconX } from "./icons";
import { Popover } from "./Popover";
import { copyText } from "../lib/clipboard";
import { cx } from "../lib/cx";

export { cx };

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
export const toneText = (t: Tone) => TONE_TEXT[t];
/** CSS color for branch rail `i` (wraps over the 6-color `--rail-N` palette). */
export const railVar = (i: number) => `var(--rail-${((i % 6) + 6) % 6})`;

/** Stable rail index for a project's name. */
function railIndex(key: string): number {
  let h = 0;
  for (let i = 0; i < key.length; i++) h = (h * 31 + key.charCodeAt(i)) | 0;
  return Math.abs(h) % 6;
}

// --- buttons ----------------------------------------------------------------------------

export type ButtonVariant = "primary" | "secondary" | "ghost" | "danger";
export type ButtonSize = "xs" | "sm" | "md" | "lg";

const VARIANT: Record<ButtonVariant, string> = {
  primary:
    "bg-primary text-primary-ink font-medium hover:bg-primary-hover disabled:bg-fg/[0.08] disabled:text-faint disabled:opacity-100",
  secondary:
    "text-fg outline -outline-offset-1 outline-line-strong hover:bg-fg/[0.05] hover:outline-fg/30",
  ghost: "text-muted hover:text-fg hover:bg-fg/[0.05] active:bg-fg/[0.08]",
  danger: "text-err outline -outline-offset-1 outline-err/30 hover:bg-err/10 hover:outline-err/45",
};
// On touch screens everything can be hit at 40px: sm and md grow, xs only grows its target (it sits in dense rows).
const XS_TARGET = "pointer-coarse:after:absolute pointer-coarse:after:-inset-2.5";
const TALL_TARGET = "pointer-coarse:after:absolute pointer-coarse:after:inset-x-0 pointer-coarse:after:-inset-y-0.5";
const SIZE: Record<ButtonSize, string> = {
  xs: `h-6 px-2 text-2xs gap-1 rounded-md ${XS_TARGET}`,
  // Touch: 40px to see, 44px to hit (the top bar is 44px high).
  sm: `h-7 px-2.5 text-xs gap-1.5 rounded-lg pointer-coarse:h-10 pointer-coarse:px-3.5 ${TALL_TARGET}`,
  md: `h-8 px-3 text-sm gap-1.5 rounded-lg pointer-coarse:h-10 ${TALL_TARGET}`,
  lg: "h-10 px-4 text-base gap-2 rounded-xl",
};
const ICON_SIZE: Record<ButtonSize, string> = {
  xs: `size-6 rounded-md ${XS_TARGET}`,
  sm: "size-7 rounded-lg pointer-coarse:size-11",
  md: "size-8 rounded-lg pointer-coarse:size-11",
  lg: "size-10 rounded-xl",
};
const buttonBase =
  "relative inline-flex shrink-0 items-center justify-center whitespace-nowrap select-none disabled:pointer-events-none disabled:opacity-45";

export type ButtonProps = ButtonHTMLAttributes<HTMLButtonElement> & {
  variant?: ButtonVariant;
  size?: ButtonSize;
  busy?: boolean;
  /** Icon rendered before the label (replaced by the busy mark while `busy`). */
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
            "ml-0.5 font-sans text-2xs pointer-coarse:hidden",
            variant === "primary" && !disabled ? "text-primary-ink/70" : "text-faint",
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

// --- badges, spinners --------------------------------------------------------------

/** Inside the timeline what a thing is shows in its own read-out (`data-peek`), never in the browser's tooltip. */
export const PeekHints = createContext(false);

/** The attribute that says what an element is: `title`, or `data-peek` inside `PeekHints`. */
export function useHint(): (text: string | undefined) => { title?: string; "data-peek"?: string } {
  const peek = useContext(PeekHints);
  return (text) => (text === undefined ? {} : peek ? { "data-peek": text } : { title: text });
}

/** A word about state, set next to what it describes. No box: the colour appears only when it means something. */
export function Badge({ tone = "muted", children, className, title }: { tone?: Tone; children: ReactNode; className?: string; title?: string }) {
  const hint = useHint();
  return (
    <span {...hint(title)} className={cx("inline-flex shrink-0 items-center gap-1 text-2xs whitespace-nowrap tabular-nums", TONE_TEXT[tone], className)}>
      {children}
    </span>
  );
}

/** Busy mark: a carriage shunting on a short piece of track. Nothing in this UI spins. */
export function Spinner({ className, size = 12 }: { className?: string; size?: number }) {
  return (
    <svg
      aria-hidden
      width={size}
      height={size}
      viewBox="0 0 12 12"
      fill="currentColor"
      className={cx("shrink-0", className)}
    >
      <rect y="5.5" width="12" height="1" opacity="0.3" />
      <rect y="4.5" width="5" height="3" className="animate-shunt" />
    </svg>
  );
}

export function Kbd({ children, className }: { children: ReactNode; className?: string }) {
  return (
    <kbd
      className={cx(
        "inline-flex h-[18px] min-w-[18px] items-center justify-center rounded-md bg-fg/[0.06] px-1.5 font-sans text-2xs font-medium text-muted",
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
  // Track presses starting inside the dialog so dragging text out onto the scrim never closes it,
  // while tapping the scrim on iOS Safari (which may skip mousedown on a non-interactive div) still closes once.
  const startedInside = useRef(false);
  // Capture before commit: a child with `autoFocus` has already stolen focus by the time `useEffect` runs.
  const opener = useRef<HTMLElement | null | undefined>(undefined);
  if (opener.current === undefined) {
    opener.current = typeof document !== "undefined" ? (document.activeElement as HTMLElement | null) : null;
  }
  const close = useRef(onClose);
  useEffect(() => {
    close.current = onClose;
  }, [onClose]);

  useEffect(() => {
    const prevFocus = opener.current ?? null;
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
    // `autoFocus` inside the dialog has already run; otherwise start in the first field.
    if (!ref.current?.contains(document.activeElement))
      (ref.current?.querySelector<HTMLElement>(":is(input, textarea):not(:disabled, [readonly])") ?? ref.current)?.focus();
    return () => {
      window.removeEventListener("keydown", onKey);
      document.body.style.overflow = prevOverflow;
      if (prevFocus && prevFocus.isConnected && !ref.current?.contains(prevFocus)) prevFocus.focus();
    };
  }, []);

  return (
    <div
      // On a phone a sheet from the bottom, above the keyboard (`inset-view`), clear of a notch on the side.
      className="inset-view px-safe z-50 flex animate-fade-in items-end justify-center bg-scrim sm:items-center sm:p-6"
      onPointerDown={(e) => {
        if (e.target === e.currentTarget) startedInside.current = false;
      }}
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) startedInside.current = false;
      }}
      onClick={(e) => {
        if (e.target !== e.currentTarget) return;
        const inside = startedInside.current;
        startedInside.current = false;
        if (!inside) onClose();
      }}
    >
      <div
        ref={ref}
        role="dialog"
        aria-modal="true"
        aria-labelledby={id}
        tabIndex={-1}
        onPointerDown={(e) => {
          startedInside.current = true;
          e.stopPropagation();
        }}
        onMouseDown={(e) => {
          startedInside.current = true;
          e.stopPropagation();
        }}
        onClick={(e) => {
          startedInside.current = false;
          e.stopPropagation();
        }}
        className={cx(
          "pb-safe flex max-h-[92%] w-full animate-slide-up flex-col rounded-t-2xl bg-overlay shadow-modal sm:max-h-full sm:animate-pop-in sm:rounded-2xl",
          MODAL_W[size ?? (wide ? "lg" : "md")],
        )}
      >
        <header className="flex items-start justify-between gap-4 px-6 pt-5 pb-3.5">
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
        <div className="@container min-h-0 overflow-y-auto overscroll-contain px-6 pb-5">{children}</div>
        {footer ? (
          <footer className="form-actions rounded-b-2xl border-t border-line-soft px-6 py-3.5">
            {footer}
          </footer>
        ) : null}
      </div>
    </div>
  );
}

type Side = "top" | "bottom" | "left" | "right";
/** Centred on the trigger by layout, not by a transform, so that the tip lands on whole screen pixels. */
const TIP_POS: Record<Side, string> = {
  top: "bottom-full inset-x-0 mb-1.5 justify-center",
  bottom: "top-full inset-x-0 mt-1.5 justify-center",
  left: "right-full inset-y-0 mr-1.5 items-center",
  right: "left-full inset-y-0 ml-1.5 items-center",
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
      {/* Not laid out until shown: a hidden tip near an edge would still widen the page (a phone then scrolls
          sideways). Tailwind's hover only applies where there is a pointer that hovers, so a tap shows none. */}
      <span className={cx("pointer-events-none absolute z-[70] hidden group-hover/tip:flex group-has-[:focus-visible]/tip:flex", TIP_POS[side])}>
        <span
          role="tooltip"
          id={id}
          className={cx(
            "flex h-max animate-fade-in items-center gap-1.5 rounded-md bg-overlay px-2 py-1 text-2xs font-medium whitespace-nowrap text-fg shadow-pop",
            "group-hover/tip:[animation-delay:350ms] group-has-[:focus-visible]/tip:[animation-delay:0ms]",
          )}
        >
          {content}
          {shortcut ? <Kbd className="h-4 min-w-4 text-2xs">{shortcut}</Kbd> : null}
        </span>
      </span>
    </span>
  );
}

/** A project's logo, made from its name: the first letter, in a colour the name picks. */
export function ProjectLogo({ name, size = 20, className }: { name: string; size?: number; className?: string }) {
  const color = railVar(railIndex(name) || 1);
  return (
    <span
      aria-hidden
      className={cx("inline-flex shrink-0 items-center justify-center font-semibold uppercase", className)}
      style={{
        width: size,
        height: size,
        borderRadius: "var(--radius-md)",
        fontSize: Math.round(size * 0.5),
        color,
        background: `color-mix(in oklab, ${color} 14%, transparent)`,
        outline: `1px solid color-mix(in oklab, ${color} 24%, transparent)`,
        outlineOffset: -1,
      }}
    >
      {name.trim().charAt(0) || "?"}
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
  size = "sm",
}: {
  trigger?: ReactNode;
  items: MenuItem[];
  align?: "start" | "end";
  label?: string;
  size?: ButtonSize;
}) {
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  const hide = useCallback(() => setOpen(false), []);
  useEffect(() => {
    if (open) menu.current?.querySelector<HTMLElement>('[role="menuitem"]:not(:disabled)')?.focus();
  }, [open]);
  const onKey = (e: ReactKeyboardEvent) => {
    if (e.key === "Tab") hide();
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
    e.preventDefault();
    const els = [...(menu.current?.querySelectorAll<HTMLElement>('[role="menuitem"]:not(:disabled)') ?? [])];
    const i = els.indexOf(document.activeElement as HTMLElement);
    els[(i + (e.key === "ArrowDown" ? 1 : -1) + els.length) % els.length]?.focus();
  };
  return (
    <>
      <button
        ref={anchor}
        type="button"
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={label}
        onClick={() => setOpen((o) => !o)}
        className={cx(buttonBase, trigger ? "" : ICON_SIZE[size], VARIANT.ghost, open && "bg-fg/[0.06] text-fg")}
      >
        {trigger ?? <MoreGlyph />}
      </button>
      {open ? (
        <Popover anchor={anchor} align={align} onClose={hide} className="min-w-44">
          <div ref={menu} role="menu" aria-label={label} onKeyDown={onKey}>
            {items.map((it, i) =>
              it === "separator" ? (
                <div key={i} className="my-1 border-t border-line" />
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
                    "flex h-8 w-full items-center gap-2 rounded-lg px-2.5 text-left text-sm outline-none focus-visible:shadow-none disabled:opacity-40 pointer-coarse:h-11",
                    it.danger ? "text-err hover:bg-err/10 focus-visible:bg-err/10" : "text-fg hover:bg-fg/[0.06] focus-visible:bg-fg/[0.06]",
                  )}
                >
                  {it.icon ? <span className={it.danger ? "" : "text-muted"}>{it.icon}</span> : null}
                  <span className="flex-1 truncate">{it.label}</span>
                  {it.shortcut ? <span className="text-2xs text-faint pointer-coarse:hidden">{it.shortcut}</span> : null}
                </button>
              ),
            )}
          </div>
        </Popover>
      ) : null}
    </>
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

export type SegmentOption<T extends string> = { value: T; label: ReactNode; icon?: ReactNode; title?: string; disabled?: boolean };

/** Segmented control (role=tablist). Use for view modes and small tab sets. */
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
      // Too many for a phone: it scrolls sideways on its own, the page doesn't.
      className={cx("scrollbar-none inline-flex max-w-full items-center gap-0.5 overflow-x-auto overscroll-x-contain rounded-xl bg-fg/[0.05] p-[3px]", className)}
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
            disabled={o.disabled}
            onClick={() => onChange(o.value)}
            className={cx(
              "inline-flex flex-1 items-center justify-center gap-1.5 rounded-lg font-medium whitespace-nowrap",
              size === "sm" ? "h-6 px-2.5 text-xs pointer-coarse:h-11" : "h-7 px-3 text-sm pointer-coarse:h-11 max-sm:px-2.5",
              on ? "bg-overlay text-fg shadow-[0_1px_2px_oklch(0_0_0/0.08)]" : o.disabled ? "cursor-not-allowed text-faint" : "text-muted hover:text-fg",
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
            "relative inline-flex h-9 pointer-coarse:h-11 shrink-0 items-center gap-1.5 px-2.5 text-sm font-medium",
            t.active ? "text-fg" : "text-muted hover:text-fg",
          )}
        >
          {t.icon}
          {t.label}
          {t.badge}
          {t.active ? <span className="absolute inset-x-2 bottom-0 h-0.5 bg-fg" /> : null}
        </a>
      ))}
    </nav>
  );
}

// --- forms ------------------------------------------------------------------------------
// The controls live in ./form. These names stay for existing views.

export { Field, Select, Switch, TextArea as Textarea, TextField as Input } from "./form";

// --- feedback ---------------------------------------------------------------------------

/** Nothing here yet: says so where the content would be, and what to do about it. */
export function EmptyState({ title, description, action, children, className }: { title: string; description?: ReactNode; action?: ReactNode; children?: ReactNode; className?: string }) {
  const body = description ?? children;
  return (
    <div className={cx("max-w-prose py-2 text-left", className)}>
      <p className="text-sm font-medium text-fg">{title}</p>
      {body ? <div className="mt-1 text-sm text-pretty text-muted">{body}</div> : null}
      {action ? <div className="mt-4 flex items-center gap-2">{action}</div> : null}
    </div>
  );
}

export function ErrorLine({ error, className }: { error: string | null; className?: string }) {
  if (!error) return null;
  return (
    <p
      role="alert"
      className={cx(
        "mb-3 flex items-start gap-2 rounded-lg bg-err/10 px-3 py-2 text-sm text-err",
        className,
      )}
    >
      <IconAlert size={15} className="mt-0.5 shrink-0" />
      <span className="min-w-0 break-words">{error}</span>
    </p>
  );
}

/** True for a moment after `copy()` worked. */
export function useCopied(): [boolean, (text: string) => void] {
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!copied) return;
    const t = setTimeout(() => setCopied(false), 1400);
    return () => clearTimeout(t);
  }, [copied]);
  return [copied, (text) => void copyText(text).then(setCopied)];
}

export function CopyButton({ text, label = "Copy", className, children = label }: { text: string; label?: string; className?: string; children?: ReactNode }) {
  const [copied, copy] = useCopied();
  return (
    <Button size="sm" variant="ghost" onClick={() => copy(text)} aria-label={label} title={label} className={className}>
      {copied ? "Copied" : children}
    </Button>
  );
}
