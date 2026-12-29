// Floating layer (portal, fixed position, flips and stays on screen) and `Picker`, the
// in-app replacement for <select>. Native select popups are drawn by the OS toolkit, which
// looks out of place in the desktop window. On a phone the layer is a sheet from the bottom over
// a scrim, as phones do it: the whole width, above the keyboard, and a tap beside it only closes it.
import { useEffect, useId, useLayoutEffect, useRef, useState, type KeyboardEvent, type ReactNode, type RefObject } from "react";
import { createPortal } from "react-dom";
import { IconCheck, IconChevronDown, IconPlus } from "./icons";
import { cx } from "../lib/cx";
import { SearchInput } from "./form/text";
import { Spinner } from "./ui";

const GAP = 4;
const EDGE = 8;
/** Open layers, the one on top last: a layer opened from inside another (a picker in a panel) is not "outside" it. */
const layers: HTMLElement[] = [];

/** Narrow, or a phone on its side: menus come up from the bottom edge, as a phone's own do. */
const SHEET_QUERY = "(max-width: 639.98px), (pointer: coarse) and (max-height: 479.98px)";
export const sheetsHere = () => typeof window.matchMedia === "function" && window.matchMedia(SHEET_QUERY).matches;

export function Popover({
  anchor,
  align = "start",
  anchored = false,
  fill = false,
  onClose,
  className,
  children,
}: {
  anchor: RefObject<HTMLElement | null>;
  align?: "start" | "end";
  /** Stays next to its anchor on a phone too: a list that goes with what is being typed (the / menu). */
  anchored?: boolean;
  /** As a sheet (phones), the whole screen rather than a part from the bottom: a search with a long list. */
  fill?: boolean;
  onClose: () => void;
  className?: string;
  children: ReactNode;
}) {
  const ref = useRef<HTMLDivElement>(null);
  /** The layer as a whole: the sheet's scrim, else the panel. */
  const root = useRef<HTMLDivElement>(null);
  const [sheet] = useState(() => !anchored && sheetsHere());
  const [pos, setPos] = useState<{ left: number; top: number; maxHeight: number } | null>(null);
  const close = useRef(onClose);
  useEffect(() => {
    close.current = onClose;
  });

  useLayoutEffect(() => {
    if (sheet) return;
    const place = () => {
      const a = anchor.current?.getBoundingClientRect();
      const el = ref.current;
      if (!a || !el) return;
      const w = el.offsetWidth;
      const h = el.scrollHeight;
      // What can be seen: on an iPhone the keyboard covers the bottom and the page may be panned (lib/viewport.ts).
      const vv = window.visualViewport;
      const top0 = vv && vv.scale <= 1.01 ? vv.offsetTop : 0;
      const bottom0 = vv && vv.scale <= 1.01 ? vv.offsetTop + vv.height : window.innerHeight;
      const below = bottom0 - a.bottom - GAP - EDGE;
      const above = a.top - top0 - GAP - EDGE;
      const up = h > below && above > below;
      const maxHeight = Math.max(120, Math.min(420, up ? above : below));
      const left = align === "end" ? a.right - w : a.left;
      setPos({
        left: Math.max(EDGE, Math.min(left, window.innerWidth - w - EDGE)),
        top: up ? a.top - GAP - Math.min(h, maxHeight) : a.bottom + GAP,
        maxHeight,
      });
    };
    place();
    const ro = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(place);
    if (ref.current) ro?.observe(ref.current);
    window.addEventListener("resize", place);
    window.addEventListener("scroll", place, true);
    window.visualViewport?.addEventListener("resize", place);
    window.visualViewport?.addEventListener("scroll", place);
    return () => {
      ro?.disconnect();
      window.removeEventListener("resize", place);
      window.removeEventListener("scroll", place, true);
      window.visualViewport?.removeEventListener("resize", place);
      window.visualViewport?.removeEventListener("scroll", place);
    };
  }, [anchor, align, sheet]);

  useEffect(() => {
    const me = root.current;
    if (me) layers.push(me);
    const above = () => layers.slice(layers.indexOf(me!) + 1);
    const onDown = (e: Event) => {
      const t = e.target as Node;
      // A sheet closes on the click on its scrim: closed now, the rest of the tap would land on what is under it.
      if (!me?.contains(t) && !anchor.current?.contains(t) && !above().some((l) => l.contains(t))) close.current();
    };
    // Capture: Escape closes the top layer only, not the one it came from or the dialog underneath.
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (e.key !== "Escape" || layers[layers.length - 1] !== me) return;
      e.preventDefault();
      e.stopImmediatePropagation();
      close.current();
      anchor.current?.focus();
    };
    // Pointer, not mouse: iOS sends no mousedown for a touch on something that isn't clickable.
    document.addEventListener("pointerdown", onDown, true);
    window.addEventListener("keydown", onKey, true);
    return () => {
      if (me) layers.splice(layers.indexOf(me), 1);
      document.removeEventListener("pointerdown", onDown, true);
      window.removeEventListener("keydown", onKey, true);
    };
  }, [anchor]);

  if (sheet)
    return createPortal(
      <div
        ref={root}
        data-no-pan
        onMouseDown={(e) => e.stopPropagation()}
        onClick={(e) => {
          e.stopPropagation();
          if (e.target === e.currentTarget) close.current();
        }}
        className={cx(
          "inset-view px-safe z-[90] flex animate-fade-in flex-col justify-end",
          fill ? "pt-safe bg-overlay" : "bg-scrim",
        )}
      >
        <div
          ref={ref}
          className={cx(
            "max-h-[85%] animate-slide-up overflow-y-auto overscroll-contain rounded-t-2xl bg-overlay p-2 pb-[calc(0.5rem+env(safe-area-inset-bottom))] shadow-modal",
            fill && "min-h-0 flex-1 max-h-none! rounded-none shadow-none",
            className,
            // Whatever width it has next to an anchor, a sheet is the screen's.
            "w-full! max-w-none! min-w-0!",
          )}
        >
          {children}
        </div>
      </div>,
      document.body,
    );

  return createPortal(
    <div
      ref={(el) => {
        ref.current = el;
        root.current = el;
      }}
      data-no-pan
      // React events bubble through portals: keep clicks from reaching the dialog backdrop etc.
      onMouseDown={(e) => e.stopPropagation()}
      onClick={(e) => e.stopPropagation()}
      // Never wider than the screen; its list scrolls without taking the page along at its ends.
      className={cx("fixed z-[90] max-w-[calc(100vw-1rem)] overflow-y-auto overscroll-contain rounded-xl bg-overlay p-1.5 shadow-pop", pos && "animate-fade-in", className)}
      // Unplaced: transparent, not hidden. Hidden elements refuse the focus their children ask for.
      style={pos ? { left: pos.left, top: pos.top, maxHeight: pos.maxHeight } : { left: 0, top: 0, opacity: 0 }}
    >
      {children}
    </div>,
    document.body,
  );
}

export type PickerOption<T extends string> = {
  value: T;
  label: string;
  /** Second line explaining the choice. */
  hint?: string;
  icon?: ReactNode;
  disabled?: boolean;
};

/** Select one option. `create` adds "type a new name" to the (then searchable) list. */
export function Picker<T extends string>({
  label,
  value,
  options,
  onChange,
  variant = "pill",
  icon,
  display,
  searchable,
  placeholder,
  create,
  disabled,
  busy,
  invalid,
  describedBy,
  id,
  mono,
  className,
}: {
  /** Accessible name; also the tooltip. */
  label: string;
  value: T;
  options: PickerOption<T>[];
  onChange: (v: T) => void;
  variant?: "pill" | "field";
  icon?: ReactNode;
  /** Text on the button when it should differ from the option's label. */
  display?: ReactNode;
  searchable?: boolean;
  placeholder?: string;
  create?: { label: (name: string) => ReactNode; normalize: (raw: string) => string; onCreate: (name: string) => void; empty?: string };
  disabled?: boolean;
  /** Applying the choice: locked, with a spinner. */
  busy?: boolean;
  invalid?: boolean;
  describedBy?: string;
  id?: string;
  mono?: boolean;
  className?: string;
}) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [cursor, setCursor] = useState(0);
  const anchor = useRef<HTMLButtonElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const listId = useId();
  const current = options.find((o) => o.value === value);
  const search = searchable || !!create;

  const q = query.trim().toLowerCase();
  const shown = q ? options.filter((o) => o.label.toLowerCase().includes(q)) : options;
  const newName = create ? create.normalize(query) : "";
  const canCreate = !!newName && !options.some((o) => o.value === newName);
  const count = shown.length + (canCreate ? 1 : 0);

  const show = () => {
    setQuery("");
    setCursor(Math.max(0, options.findIndex((o) => o.value === value)));
    setOpen(true);
  };
  const done = () => {
    setOpen(false);
    anchor.current?.focus();
  };
  const choose = (i: number) => {
    if (canCreate && i === shown.length) {
      create!.onCreate(newName);
      done();
      return;
    }
    const o = shown[i];
    if (!o || o.disabled) return;
    if (o.value !== value) onChange(o.value);
    done();
  };
  useEffect(() => {
    if (open) list.current?.querySelector('[data-active="true"]')?.scrollIntoView?.({ block: "nearest" });
  }, [open, cursor]);

  const onKey = (e: KeyboardEvent) => {
    e.stopPropagation();
    if (!search && e.key.length === 1 && !e.metaKey && !e.ctrlKey && !e.altKey) {
      // Typing jumps to the next option that starts with that letter, like a native select.
      const k = e.key.toLowerCase();
      const at = shown.findIndex((_, i) => shown[(cursor + 1 + i) % shown.length].label.toLowerCase().startsWith(k));
      if (at >= 0) setCursor((cursor + 1 + at) % shown.length);
      if (e.key !== " ") return;
    }
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      if (count) setCursor((c) => (c + (e.key === "ArrowDown" ? 1 : -1) + count) % count);
    } else if (!search && (e.key === "Home" || e.key === "End")) {
      e.preventDefault();
      setCursor(e.key === "Home" ? 0 : Math.max(0, count - 1));
    } else if (e.key === "Enter" || (e.key === " " && !search)) {
      e.preventDefault();
      choose(cursor);
    } else if (e.key === "Tab") {
      e.preventDefault();
      done();
    }
  };

  return (
    <>
      <button
        ref={anchor}
        id={id}
        type="button"
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-label={`${label}: ${current?.label ?? (value || "not set")}`}
        aria-describedby={describedBy}
        aria-invalid={invalid || undefined}
        aria-busy={busy || undefined}
        title={variant === "pill" ? label : undefined}
        disabled={disabled || busy}
        onClick={() => (open ? setOpen(false) : show())}
        onKeyDown={(e) => {
          if (open || (e.key !== "ArrowDown" && e.key !== "ArrowUp")) return;
          e.preventDefault();
          show();
        }}
        className={cx(
          "inline-flex items-center text-left disabled:cursor-not-allowed disabled:opacity-50",
          variant === "pill"
            ? "h-7 pointer-coarse:h-11 max-w-48 min-w-0 shrink-0 gap-1.5 rounded-lg px-2 text-xs text-muted hover:bg-fg/[0.06] hover:text-fg"
            : "field-box field-select",
          variant === "pill" && open && "bg-fg/[0.06] text-fg",
          mono && "font-mono text-2xs",
          className,
        )}
      >
        {icon ? <span className="shrink-0 text-faint">{icon}</span> : null}
        <span className={cx("min-w-0 truncate", variant === "field" && "flex-1")}>{display ?? current?.label ?? value}</span>
        {busy ? <Spinner className="text-faint" /> : <IconChevronDown size={12} className="shrink-0 text-faint" />}
      </button>
      {open ? (
        <Popover anchor={anchor} onClose={() => setOpen(false)} className="w-max max-w-[min(20rem,calc(100vw-1rem))] min-w-52">
          <div onKeyDown={onKey}>
            {search ? (
              <SearchInput
                autoFocus
                value={query}
                onValue={(v) => {
                  setQuery(v);
                  setCursor(0);
                }}
                role="combobox"
                aria-expanded
                aria-label={placeholder ?? `Search ${label.toLowerCase()}`}
                aria-controls={listId}
                aria-activedescendant={count ? `${listId}-${cursor}` : undefined}
                placeholder={placeholder ?? "Search"}
                className="mb-1"
              />
            ) : null}
            <div
              id={listId}
              ref={(el) => {
                list.current = el;
                if (el && !search && !el.contains(document.activeElement)) el.focus();
              }}
              role="listbox"
              aria-label={label}
              aria-activedescendant={!search && count ? `${listId}-${cursor}` : undefined}
              tabIndex={-1}
              className="outline-none focus-visible:shadow-none"
            >
              {shown.map((o, i) => (
                <div
                  key={o.value}
                  id={`${listId}-${i}`}
                  role="option"
                  aria-selected={o.value === value}
                  aria-disabled={o.disabled || undefined}
                  data-active={i === cursor}
                  onMouseMove={() => setCursor(i)}
                  onClick={() => choose(i)}
                  className={cx(
                    "flex cursor-pointer items-start gap-2 rounded-lg px-2.5 py-1.5 text-sm pointer-coarse:py-2.5",
                    i === cursor && "bg-fg/[0.06]",
                    o.disabled ? "cursor-not-allowed text-faint" : "text-fg",
                  )}
                >
                  {o.icon ? <span className="mt-[3px] shrink-0 text-faint">{o.icon}</span> : null}
                  <span className="min-w-0 flex-1">
                    <span className={cx("block truncate", mono && "font-mono text-xs leading-5")}>{o.label}</span>
                    {o.hint ? <span className="block text-2xs leading-4 text-pretty text-faint">{o.hint}</span> : null}
                  </span>
                  <IconCheck size={14} className={cx("mt-[3px] shrink-0 text-muted", o.value !== value && "invisible")} />
                </div>
              ))}
              {canCreate ? (
                <div
                  id={`${listId}-${shown.length}`}
                  role="option"
                  aria-selected={false}
                  data-active={cursor === shown.length}
                  onMouseMove={() => setCursor(shown.length)}
                  onClick={() => choose(shown.length)}
                  className={cx("flex cursor-pointer items-center gap-2 rounded-lg px-2.5 py-1.5 text-sm pointer-coarse:py-2.5 text-fg", cursor === shown.length && "bg-fg/[0.06]")}
                >
                  <IconPlus size={13} className="shrink-0 text-faint" />
                  <span className="min-w-0 truncate">{create!.label(newName)}</span>
                </div>
              ) : null}
              {!count ? <p className="px-2 py-1.5 text-xs text-faint">{create ? (create.empty ?? "Type a name to create a branch") : "Nothing found"}</p> : null}
            </div>
          </div>
        </Popover>
      ) : null}
    </>
  );
}
