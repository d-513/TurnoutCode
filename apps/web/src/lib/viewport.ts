// The part of the page that can be seen, for phones. Chrome makes the page smaller for its keyboard
// (`interactive-widget=resizes-content` in index.html); iOS doesn't: its keyboard covers the page and
// pans what is shown. So the shell and everything fixed over it are as high as what can be seen
// (`--app-h`) and start where that starts (`--app-top`): the message bar sits on the keyboard and the
// rest stays where it was. A pinch-zoomed page keeps its size, or zooming in would squeeze it.

export type VisualViewportLike = Pick<VisualViewport, "height" | "offsetTop" | "scale">;

/** Height and top of the shell, in CSS pixels. */
export function visibleBox(vv: VisualViewportLike | null | undefined, innerHeight: number): { height: number; top: number } {
  if (!vv || vv.scale > 1.01 || !vv.height) return { height: innerHeight, top: 0 };
  return { height: Math.round(vv.height), top: Math.max(0, Math.round(vv.offsetTop)) };
}

/** iPhone and iPad (which says it is a Mac, but has a touch screen). */
export function isIOS(nav: Pick<Navigator, "userAgent" | "maxTouchPoints"> = navigator): boolean {
  return /iP(hone|ad|od)/.test(nav.userAgent) || (/Macintosh/.test(nav.userAgent) && nav.maxTouchPoints > 1);
}

/** Whether focusing this brings up a phone's keyboard. */
export function typesText(el: Element | null): boolean {
  if (!el) return false;
  if (el instanceof HTMLTextAreaElement || (el instanceof HTMLElement && el.isContentEditable)) return !(el as HTMLTextAreaElement).readOnly;
  if (!(el instanceof HTMLInputElement) || el.readOnly || el.disabled) return false;
  return !/^(checkbox|radio|range|button|submit|reset|file|color|image|hidden)$/.test(el.type);
}

/**
 * While the keyboard is up: `data-keyboard` on <html>, so the tab bar goes under the keyboard as in a phone's own
 * apps instead of riding on it; `data-cramped` when what is left is too low for the bars as well (a phone on its
 * side), so only the page and its message bar stay. Up means a touch screen, a field that types and a page that
 * got lower than it was at this width: a field focused by the app itself brings up no keyboard.
 */
export function keyboardState(typing: boolean, coarse: boolean, visibleHeight: number, tallest: number): { keyboard: boolean; cramped: boolean } {
  const keyboard = typing && coarse && visibleHeight < tallest - KEYBOARD_MIN;
  return { keyboard, cramped: keyboard && visibleHeight < 360 };
}
/** Lower than any keyboard, higher than a browser's bars coming and going. */
const KEYBOARD_MIN = 120;

/** Keeps `--app-h` and `--app-top` on <html> up to date, and the keyboard's flags. Returns how to stop. */
export function followViewport(win: Window = window): () => void {
  // iOS zooms into a field with text under 16px when it gets the focus (code, the terminal). With a
  // maximum scale it doesn't; people can still pinch, iOS ignores the limit for that. Elsewhere the
  // limit would stop pinching, so only there.
  const meta = win.document.querySelector<HTMLMetaElement>('meta[name="viewport"]');
  if (meta && isIOS(win.navigator) && !meta.content.includes("maximum-scale")) meta.content += ", maximum-scale=1";

  const doc = win.document;
  const root = doc.documentElement;
  const vv = win.visualViewport;
  const coarse = typeof win.matchMedia === "function" ? win.matchMedia("(pointer: coarse)") : null;
  const flag = (name: string, on: boolean) => (on ? root.setAttribute(name, "") : root.removeAttribute(name));
  /** The page's height without a keyboard, at this width (turning the phone starts over). */
  let tallest = { width: 0, height: 0 };
  const apply = () => {
    const { height, top } = visibleBox(vv, win.innerHeight);
    if (vv) {
      root.style.setProperty("--app-h", `${height}px`);
      root.style.setProperty("--app-top", `${top}px`);
    }
    const width = win.innerWidth;
    // On iOS Safari `innerHeight` retains the full layout viewport height even while the keyboard
    // shrinks `visualViewport.height`, so seeding from `Math.max(height, innerHeight)` keeps
    // `data-keyboard` accurate across orientation rotation and iPadOS Split View / Slide Over resizes.
    const full = Math.max(height, Math.round(win.innerHeight || height));
    tallest = width === tallest.width ? { width, height: Math.max(tallest.height, full) } : { width, height: full };
    const k = keyboardState(typesText(doc.activeElement), !!coarse?.matches, height, tallest.height);
    flag("data-keyboard", k.keyboard);
    flag("data-cramped", k.cramped);
  };
  const timers = new Set<number>();
  const schedule = (ms: number, fn: () => void) => {
    const id = win.setTimeout(() => {
      timers.delete(id);
      fn();
    }, ms);
    timers.add(id);
  };
  const resetScroll = () => {
    // iOS Safari often leaves layout viewport `scrollY` non-zero after the soft keyboard dismisses
    // or orientation changes, detaching fixed headers; snap back when not typing or pinch-zoomed.
    if (!typesText(doc.activeElement) && (!vv || vv.scale <= 1.01) && ((win.scrollY ?? 0) > 0 || (win.scrollX ?? 0) > 0)) {
      win.scrollTo?.(0, 0);
    }
    apply();
  };
  // After the focus has moved: focusout comes before the next field's focusin; follow up after
  // iOS's ~250ms keyboard dismiss animation so `--app-h`/`--app-top` and `scrollY` settle cleanly.
  const onFocusOut = () => {
    schedule(0, apply);
    schedule(260, resetScroll);
  };
  // Orientation rotation and bfcache / standalone PWA resume can report stale visualViewport sizes briefly.
  const onSettle = () => {
    apply();
    schedule(100, apply);
    schedule(300, resetScroll);
  };
  apply();
  vv?.addEventListener("resize", apply);
  vv?.addEventListener("scroll", apply);
  win.addEventListener("resize", apply);
  win.addEventListener("orientationchange", onSettle);
  win.addEventListener("pageshow", onSettle);
  doc.addEventListener("focusin", apply);
  doc.addEventListener("focusout", onFocusOut);
  return () => {
    timers.forEach((id) => win.clearTimeout?.(id));
    timers.clear();
    vv?.removeEventListener("resize", apply);
    vv?.removeEventListener("scroll", apply);
    win.removeEventListener("resize", apply);
    win.removeEventListener("orientationchange", onSettle);
    win.removeEventListener("pageshow", onSettle);
    doc.removeEventListener("focusin", apply);
    doc.removeEventListener("focusout", onFocusOut);
  };
}
