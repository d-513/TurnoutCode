// Title bar replacement for the frameless desktop window: drag handling plus the window buttons, which
// follow the desktop: macOS shows its own over the bar, on Linux they are images of the user's theme, in
// the order and on the side the user has them. Renders nothing in a browser.
import { useEffect, useLayoutEffect, useRef, useState, type MouseEvent, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { usePixelRatio } from "../lib/pixels";
import { getWindowButtons, isMac, isMaximized, isTauri, windowControls, type WindowButton, type WindowButtons } from "../lib/tauri";
import { cx } from "./ui";

const INTERACTIVE = "a,button,input,textarea,select,label,[role=menu],[role=dialog],[data-no-drag]";

/** Spread on a bar to make its empty space move the window (double click maximizes). */
export function dragRegion() {
  if (!isTauri()) return {};
  return {
    onMouseDown: (e: MouseEvent) => {
      if (e.button !== 0 || (e.target as Element).closest(INTERACTIVE)) return;
      e.preventDefault();
      if (e.detail === 2) windowControls.toggleMaximize();
      else windowControls.startDragging();
    },
  };
}

const OWN = (action: WindowButton["action"]): WindowButton => ({ action, width: 32, height: 28, look: null, restore: null });
/** If the desktop can't be asked: the most common arrangement, drawn by us. */
const FALLBACK: WindowButtons = { left: [], right: [OWN("minimize"), OWN("maximize"), OWN("close")] };
const NONE: WindowButtons = { left: [], right: [] };

const GAP = 4;
const EDGE = 12;
const widthOf = (buttons: WindowButton[]) => buttons.reduce((w, b) => w + b.width + GAP, 2 * EDGE - GAP);

/** The window's buttons and how much room those on the left need (0: there are none). */
export function useWindowButtons(): WindowButtons & { leftWidth: number } {
  const own = isTauri() && !isMac();
  const [buttons, setButtons] = useState(NONE);
  useEffect(() => {
    if (!own) return;
    const load = () => void getWindowButtons().then(setButtons, () => setButtons(FALLBACK));
    load();
    // Sent by titlebar.rs: another theme, or a monitor with another scale.
    window.addEventListener("window-buttons", load);
    return () => window.removeEventListener("window-buttons", load);
  }, [own]);
  const mac = isTauri() && isMac();
  return { ...buttons, leftWidth: mac ? 80 : buttons.left.length ? widthOf(buttons.left) : 0 };
}

/** Whether the window has the focus and whether it fills the screen; both change how its buttons look. */
function useWindowState() {
  const [state, setState] = useState({ focused: document.hasFocus(), maximized: false });
  useEffect(() => {
    const focus = () => setState((s) => ({ ...s, focused: document.hasFocus() }));
    const size = () => void isMaximized().then((maximized) => setState((s) => ({ ...s, maximized })), () => {});
    size();
    window.addEventListener("focus", focus);
    window.addEventListener("blur", focus);
    window.addEventListener("resize", size);
    return () => {
      window.removeEventListener("focus", focus);
      window.removeEventListener("blur", focus);
      window.removeEventListener("resize", size);
    };
  }, []);
  return state;
}

/** Keeps room for the buttons in a bar that reaches into the window's corner, and puts them there. */
export function WindowControls({ buttons, className }: { buttons: WindowButton[]; className?: string }) {
  if (!buttons.length) return null;
  return <Controls buttons={buttons} className={className} />;
}

type Corner = { side: "left" | "right"; top: number; height: number };

/**
 * The buttons belong to the window, not to the page: they are drawn over everything that covers the
 * page (dialogs and their scrim are z-50), so the window can be closed whatever is open.
 */
function Controls({ buttons, className }: { buttons: WindowButton[]; className?: string }) {
  const { focused, maximized } = useWindowState();
  const r = usePixelRatio();
  const room = useRef<HTMLDivElement>(null);
  const [corner, setCorner] = useState<Corner | null>(null);
  const id = buttons[0].action;
  const measure = () => {
    // The drawer of narrow windows keeps the same corner free once more: the first one counts.
    const rooms = [...document.querySelectorAll<HTMLElement>(`[data-window-controls="${id}"]`)];
    const el = rooms.find((r) => r.offsetHeight > 0);
    if (!el || el !== room.current) return setCorner(null);
    const { left, top, height } = el.getBoundingClientRect();
    const side = left < window.innerWidth / 2 ? "left" : "right";
    setCorner((c) => (c?.side === side && c.top === top && c.height === height ? c : { side, top, height }));
  };
  // The bar changes its height or disappears with the layout, i.e. when it renders or the window resizes.
  useLayoutEffect(measure);
  useEffect(() => {
    window.addEventListener("resize", measure);
    return () => window.removeEventListener("resize", measure);
  });
  return (
    <>
      <div ref={room} data-window-controls={id} className={cx("shrink-0 self-stretch", className)} style={{ width: widthOf(buttons) }} />
      {corner
        ? createPortal(
            <div
              role="group"
              aria-label="Window"
              // Like a native title bar, they don't take the focus from what is open.
              onMouseDown={(e) => e.preventDefault()}
              className="fixed z-[60] flex items-start"
              style={{ [corner.side]: 0, top: device(corner.top, r), height: device(corner.height, r), gap: device(GAP, r), paddingInline: device(EDGE, r) }}
            >
              {buttons.map((b) => (
                <ControlButton key={b.action} button={b} focused={focused} maximized={maximized} r={r} bar={device(corner.height, r)} />
              ))}
            </div>,
            document.body,
          )
        : null}
    </>
  );
}

const ACTION = {
  close: { label: "Close window", run: windowControls.close },
  minimize: { label: "Minimize", run: windowControls.minimize },
  maximize: { label: "Maximize", run: windowControls.toggleMaximize },
};

/**
 * `v` CSS pixels as a whole number of screen pixels. The window's edge is on the screen's grid, so a group
 * laid out from it in such lengths puts each image of titlebar.rs (one pixel per screen pixel, its size
 * rounded the same way) exactly on the screen's pixels; any other length makes WebKit resample it.
 */
const device = (v: number, r: number) => Math.round(v * r) / r;

function ControlButton(props: { button: WindowButton; focused: boolean; maximized: boolean; r: number; bar: number }) {
  const { button: b, focused, maximized, r, bar } = props;
  const { label, run } = ACTION[b.action];
  const restore = b.action === "maximize" && maximized;
  const look = restore ? (b.restore ?? b.look) : b.look;
  const size = { width: device(b.width, r), height: device(b.height, r) };
  // Centred in the bar, on a whole screen pixel.
  const top = Math.max(0, Math.floor(((bar - size.height) * r) / 2) / r);
  return (
    <button type="button" aria-label={restore ? "Restore" : label} tabIndex={-1} onClick={run} className="group/button relative grid shrink-0 place-items-center text-faint hover:text-fg" style={{ ...size, marginTop: top }}>
      {look ? (
        <>
          <img src={focused ? look.normal : look.unfocused} alt="" draggable={false} style={size} className="group-hover/button:hidden" />
          <img src={look.hover} alt="" draggable={false} style={size} className="hidden group-hover/button:block group-active/button:hidden" />
          <img src={look.pressed} alt="" draggable={false} style={size} className="hidden group-hover/button:group-active/button:block" />
        </>
      ) : (
        <svg width="11" height="11" viewBox="0 0 11 11" fill="none" stroke="currentColor" strokeWidth="1.1" strokeLinecap="round" aria-hidden>
          {GLYPH[b.action]}
        </svg>
      )}
    </button>
  );
}

const GLYPH: Record<WindowButton["action"], ReactNode> = {
  minimize: <path d="M1 5.5h9" />,
  maximize: <rect x="1.5" y="1.5" width="8" height="8" rx="1" />,
  close: <path d="m1.5 1.5 8 8m0-8-8 8" />,
};

/** Bar for screens without the app shell (sign-in). */
export function BareTitleBar() {
  const { left, right } = useWindowButtons();
  if (!isTauri()) return null;
  return (
    <div {...dragRegion()} className="fixed inset-x-0 top-0 z-50 flex h-[var(--header-h)] justify-between">
      <WindowControls buttons={left} />
      <WindowControls buttons={right} className="ml-auto" />
    </div>
  );
}

/**
 * The webview's own right-click menu (Back, Reload, …) is a native toolkit menu that makes no
 * sense here. Keep it where it is useful: text fields and selected text.
 */
export function suppressNativeContextMenu() {
  if (!isTauri()) return;
  window.addEventListener("contextmenu", (e) => {
    const editable = (e.target as Element | null)?.closest?.("input,textarea,[contenteditable],.xterm");
    if (!editable && !window.getSelection()?.toString()) e.preventDefault();
  });
}
