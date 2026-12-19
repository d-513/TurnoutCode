// Single- and multi-line text controls. All of them are a `.field-box` (index.css) around a bare
// native input: the box draws border, hover, focus, invalid, read-only and disabled.
import {
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type ClipboardEvent,
  type ComponentProps,
  type KeyboardEvent,
  type MouseEvent,
  type ReactNode,
  type Ref,
  type RefObject,
} from "react";
import { cx } from "../../lib/cx";
import { IconEye, IconEyeOff, IconFolder, IconSearch, IconX } from "../icons";
import { Kbd, Spinner } from "../ui";
import { useControl } from "./field";

function assignRef<T>(ref: Ref<T> | undefined, el: T | null) {
  if (typeof ref === "function") ref(el);
  else if (ref) (ref as RefObject<T | null>).current = el;
}

/** Button that lives inside the box (clear, reveal, steppers, browse). */
export function BoxButton({ className, ...rest }: ComponentProps<"button">) {
  return <button type="button" {...rest} className={cx("field-button", className)} />;
}

/** Clicking the padding or an icon focuses the input, as it does in a native field. */
function focusInner(e: MouseEvent<HTMLElement>) {
  if ((e.target as HTMLElement).closest("input,textarea,button,a")) return;
  e.preventDefault();
  e.currentTarget.querySelector<HTMLElement>("input,textarea")?.focus();
}

export type TextFieldProps = Omit<ComponentProps<"input">, "prefix" | "size"> & {
  /** Called with the text on every change (next to the native `onChange`). */
  onValue?: (value: string) => void;
  icon?: ReactNode;
  /** Fixed text before the value, e.g. `https://`. */
  prefix?: ReactNode;
  /** Anything after the value: a unit, a `BoxButton`, a hint. */
  suffix?: ReactNode;
  mono?: boolean;
  /** Checking or loading: shows a spinner at the end. */
  busy?: boolean;
  invalid?: boolean;
  /** Classes for the input itself; `className` goes on the box. */
  inputClassName?: string;
  /** Values the browser offers while typing; any other text is still fine. `label` is shown next to the value. */
  suggestions?: { value: string; label?: string }[];
};

export function TextField({
  onValue,
  onChange,
  icon,
  prefix,
  suffix,
  mono,
  busy,
  invalid,
  className,
  inputClassName,
  suggestions,
  id,
  "aria-describedby": describedBy,
  "aria-invalid": ariaInvalid,
  ...rest
}: TextFieldProps) {
  const control = useControl({ id, invalid, "aria-describedby": describedBy, "aria-invalid": ariaInvalid });
  const listId = `${useId()}-suggestions`;
  return (
    <div className={cx("field-box", mono && "font-mono text-xs", className)} onMouseDown={focusInner}>
      {icon ? <span className="pointer-events-none shrink-0 pl-2.5 text-faint">{icon}</span> : null}
      {prefix ? <span className="max-w-3/5 shrink-0 truncate pl-2.5 text-faint select-none">{prefix}</span> : null}
      <input
        {...(mono ? { spellCheck: false, autoCapitalize: "off", autoCorrect: "off", autoComplete: "off" } : {})}
        {...rest}
        {...control}
        list={suggestions?.length ? listId : undefined}
        aria-busy={busy || undefined}
        onChange={(e) => {
          onChange?.(e);
          onValue?.(e.target.value);
        }}
        className={cx("field-input", prefix ? "pl-0!" : !!icon && "pl-2!", inputClassName)}
      />
      {suggestions?.length ? (
        <datalist id={listId}>
          {suggestions.map((s) => (
            <option key={s.value} value={s.value} label={s.label} />
          ))}
        </datalist>
      ) : null}
      {busy ? <Spinner className="mr-2.5 text-faint" /> : null}
      {suffix}
    </div>
  );
}

/**
 * How tall a textarea is for text that needs `content` pixels (its `scrollHeight`), and whether it scrolls: only
 * once the text is taller than `max`. `scrollHeight` is a whole number, so a line's fraction (22.75px lines) can
 * make the text look a pixel taller than the room; that never earns a scrollbar.
 */
export function fitHeight(content: number, max: number): { height: number; scroll: boolean } {
  return { height: Math.min(max, content), scroll: content - max > 1 };
}

/**
 * Keeps a textarea as tall as its text, up to `max` pixels, and fits it again when its width changes (a narrower
 * window wraps more lines). Its own `height` only works if nothing else sizes it: not as a `flex-1` item.
 */
export function useAutoGrow(ref: RefObject<HTMLTextAreaElement | null>, value: unknown, max = 320, on = true) {
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el || !on) return;
    // Its text wraps, so there is never anything to the side: at a fractional zoom the box can still measure a pixel
    // wider than itself, which would be enough for a sideways scrollbar.
    el.style.overflowX = "hidden";
    const fit = () => {
      // Measured without a scrollbar, which would take width from the text and wrap it into more lines.
      el.style.overflowY = "hidden";
      el.style.height = "auto";
      const { height, scroll } = fitHeight(el.scrollHeight, max);
      el.style.height = `${height}px`;
      el.style.overflowY = scroll ? "auto" : "hidden";
    };
    fit();
    if (typeof ResizeObserver === "undefined") return;
    let width = el.offsetWidth;
    const ro = new ResizeObserver(() => {
      if (el.offsetWidth === width) return;
      width = el.offsetWidth;
      fit();
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, [ref, value, max, on]);
}

export function TextArea({
  onValue,
  onChange,
  autoGrow,
  maxHeight = 320,
  mono,
  invalid,
  className,
  id,
  ref,
  rows = 3,
  "aria-describedby": describedBy,
  "aria-invalid": ariaInvalid,
  ...rest
}: ComponentProps<"textarea"> & {
  onValue?: (value: string) => void;
  /** Grow with the text instead of showing a resize handle. */
  autoGrow?: boolean;
  /** Limit for `autoGrow`, in pixels. */
  maxHeight?: number;
  mono?: boolean;
  invalid?: boolean;
}) {
  const control = useControl({ id, invalid, "aria-describedby": describedBy, "aria-invalid": ariaInvalid });
  const el = useRef<HTMLTextAreaElement>(null);
  useAutoGrow(el, rest.value, maxHeight, autoGrow);
  return (
    <div className="field-box">
      <textarea
        {...(mono ? { spellCheck: false, autoCapitalize: "off", autoCorrect: "off" } : {})}
        {...rest}
        {...control}
        ref={(n) => {
          el.current = n;
          assignRef(ref, n);
        }}
        rows={rows}
        onChange={(e) => {
          onChange?.(e);
          onValue?.(e.target.value);
        }}
        className={cx("field-input field-area", autoGrow ? "resize-none" : "resize-y", mono && "font-mono text-xs leading-relaxed", className)}
      />
    </div>
  );
}

/** Filter or search box. Esc clears first; a second Esc goes to whatever is around it. */
export function SearchInput({
  onValue,
  value,
  shortcut,
  onKeyDown,
  suffix,
  ref,
  ...rest
}: Omit<TextFieldProps, "onChange" | "value" | "icon"> & {
  value: string;
  onValue: (value: string) => void;
  /** Key that focuses this box, shown while it is empty. The caller binds it. */
  shortcut?: string;
}) {
  const el = useRef<HTMLInputElement>(null);
  return (
    <TextField
      type="search"
      enterKeyHint="search"
      autoComplete="off"
      autoCapitalize="off"
      autoCorrect="off"
      spellCheck={false}
      placeholder="Search"
      {...rest}
      ref={(n) => {
        el.current = n;
        assignRef(ref, n);
      }}
      icon={<IconSearch size={13} />}
      value={value}
      onValue={onValue}
      onKeyDown={(e: KeyboardEvent<HTMLInputElement>) => {
        onKeyDown?.(e);
        if (e.defaultPrevented || e.key !== "Escape" || !value) return;
        e.preventDefault();
        e.stopPropagation();
        e.nativeEvent.stopImmediatePropagation();
        onValue("");
      }}
      suffix={
        <>
          {suffix}
          {value ? (
            <BoxButton
              aria-label="Clear"
              onClick={() => {
                onValue("");
                el.current?.focus();
              }}
            >
              <IconX size={13} />
            </BoxButton>
          ) : shortcut ? (
            <span aria-hidden className="pr-1.5 pointer-coarse:hidden">
              <Kbd>{shortcut}</Kbd>
            </span>
          ) : null}
        </>
      }
    />
  );
}

/**
 * Password or token with show/hide. Unless `autoComplete` says otherwise, password managers are
 * told to leave it alone and whitespace around a pasted secret is dropped.
 */
export function SecretInput({ autoComplete = "off", what = "value", onPaste, ...rest }: Omit<TextFieldProps, "type" | "suffix"> & { what?: string }) {
  const [shown, setShown] = useState(false);
  const managed = autoComplete !== "off";
  const paste = (e: ClipboardEvent<HTMLInputElement>) => {
    onPaste?.(e);
    if (managed || e.defaultPrevented) return;
    const raw = e.clipboardData.getData("text");
    const text = raw.trim();
    if (!text || text === raw) return;
    e.preventDefault();
    const el = e.currentTarget;
    el.setRangeText(text, el.selectionStart ?? 0, el.selectionEnd ?? el.value.length, "end");
    el.dispatchEvent(new Event("input", { bubbles: true }));
  };
  return (
    <TextField
      spellCheck={false}
      autoCapitalize="off"
      autoCorrect="off"
      {...(managed ? {} : { "data-1p-ignore": true, "data-lpignore": "true", "data-bwignore": true })}
      {...rest}
      type={shown ? "text" : "password"}
      autoComplete={autoComplete}
      onPaste={paste}
      suffix={
        <BoxButton aria-label={shown ? `Hide ${what}` : `Show ${what}`} aria-pressed={shown} disabled={rest.disabled} onClick={() => setShown((s) => !s)}>
          {shown ? <IconEyeOff size={14} /> : <IconEye size={14} />}
        </BoxButton>
      }
    />
  );
}

/** Number with a unit and steppers. `null` = empty. Out-of-range values snap back on blur. */
export function NumberInput({
  value,
  onValue,
  min,
  max,
  step = 1,
  unit,
  label,
  onBlur,
  ...rest
}: Omit<TextFieldProps, "value" | "onValue" | "onChange" | "type" | "suffix" | "min" | "max" | "step" | "prefix"> & {
  value: number | null;
  onValue: (value: number | null) => void;
  min?: number;
  max?: number;
  step?: number;
  unit?: ReactNode;
  /** Used for the stepper names: "Increase poll interval". */
  label?: string;
}) {
  const [text, setText] = useState(value === null ? "" : String(value));
  useEffect(() => {
    // Keep what is being typed ("1.", "") unless the value changed from outside.
    setText((t) => (value === null ? (t.trim() && Number.isFinite(Number(t)) ? "" : t) : Number(t) === value && t.trim() ? t : String(value)));
  }, [value]);
  const clamp = (n: number) => Math.min(max ?? Infinity, Math.max(min ?? -Infinity, n));
  const locked = rest.disabled || rest.readOnly;
  const stepBy = (dir: 1 | -1) => {
    const decimals = String(step).split(".")[1]?.length ?? 0;
    onValue(clamp(Number(((value ?? (dir > 0 ? (min ?? step) - step : (min ?? 0))) + dir * step).toFixed(decimals))));
  };
  const outside = value !== null && clamp(value) !== value;
  const stepper = (dir: 1 | -1) => (
    <BoxButton
      tabIndex={-1}
      className="field-step"
      aria-label={`${dir > 0 ? "Increase" : "Decrease"}${label ? ` ${label}` : ""}`}
      disabled={locked || (value !== null && (dir > 0 ? value >= (max ?? Infinity) : value <= (min ?? -Infinity)))}
      onClick={() => stepBy(dir)}
    >
      <IconChevronSmall up={dir > 0} />
    </BoxButton>
  );
  return (
    <TextField
      inputMode={Number.isInteger(step) ? "numeric" : "decimal"}
      {...rest}
      {...(outside ? { invalid: true } : {})}
      type="number"
      min={min}
      max={max}
      step={step}
      value={text}
      onValue={(t) => {
        setText(t);
        onValue(t.trim() === "" || !Number.isFinite(Number(t)) ? null : Number(t));
      }}
      onBlur={(e) => {
        if (outside) onValue(clamp(value!));
        onBlur?.(e);
      }}
      suffix={
        <>
          {unit ? <span className="shrink-0 pr-2 text-xs text-faint select-none">{unit}</span> : null}
          <span className="field-steps">
            {stepper(1)}
            {stepper(-1)}
          </span>
        </>
      }
    />
  );
}

const IconChevronSmall = ({ up }: { up: boolean }) => (
  <svg aria-hidden width="10" height="10" viewBox="0 0 10 10" fill="none" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" strokeLinejoin="round">
    <path d={up ? "M2.5 6.25 5 3.75l2.5 2.5" : "M2.5 3.75 5 6.25l2.5-2.5"} />
  </svg>
);

/** Folder or file path. `onBrowse` adds a Browse button; `action` replaces it with your own. */
export function PathInput({
  onBrowse,
  browseLabel = "Browse…",
  action,
  ...rest
}: Omit<TextFieldProps, "mono" | "suffix"> & { onBrowse?: () => void; browseLabel?: string; action?: ReactNode }) {
  return (
    <TextField
      {...rest}
      mono
      suffix={
        action ??
        (onBrowse ? (
          <BoxButton className="field-button-text" disabled={rest.disabled} onClick={onBrowse}>
            <IconFolder size={13} />
            {browseLabel}
          </BoxButton>
        ) : null)
      }
    />
  );
}

