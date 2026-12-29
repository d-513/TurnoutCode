import { describe, expect, it } from "vitest";
import { followViewport, isIOS, keyboardState, typesText, visibleBox } from "./viewport";

describe("visibleBox", () => {
  it("is what can be seen: above the keyboard, where iOS has panned to", () => {
    expect(visibleBox({ height: 480.4, offsetTop: 120.6, scale: 1 }, 844)).toEqual({ height: 480, top: 121 });
  });
  it("keeps the page's size while pinch-zoomed or without a visual viewport", () => {
    expect(visibleBox({ height: 300, offsetTop: 200, scale: 2 }, 844)).toEqual({ height: 844, top: 0 });
    expect(visibleBox(null, 844)).toEqual({ height: 844, top: 0 });
  });
});

describe("isIOS", () => {
  it("knows iPhones, and iPads that say they are Macs", () => {
    expect(isIOS({ userAgent: "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X)", maxTouchPoints: 5 })).toBe(true);
    expect(isIOS({ userAgent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)", maxTouchPoints: 5 })).toBe(true);
    expect(isIOS({ userAgent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)", maxTouchPoints: 0 })).toBe(false);
    expect(isIOS({ userAgent: "Mozilla/5.0 (Linux; Android 14; Pixel 8)", maxTouchPoints: 5 })).toBe(false);
  });
});

describe("the keyboard", () => {
  it("comes up for fields that type", () => {
    const el = (html: string) => {
      document.body.innerHTML = html;
      return document.body.firstElementChild;
    };
    expect(typesText(el("<textarea></textarea>"))).toBe(true);
    expect(typesText(el('<input type="search">'))).toBe(true);
    expect(typesText(el('<input type="checkbox">'))).toBe(false);
    expect(typesText(el("<textarea readonly></textarea>"))).toBe(false);
    expect(typesText(el("<button></button>"))).toBe(false);
    expect(typesText(null)).toBe(false);
  });
  it("only on touch screens, when the page got lower; cramped when little is left", () => {
    expect(keyboardState(true, true, 500, 844)).toEqual({ keyboard: true, cramped: false });
    expect(keyboardState(true, true, 200, 390)).toEqual({ keyboard: true, cramped: true });
    expect(keyboardState(true, false, 200, 390)).toEqual({ keyboard: false, cramped: false });
    expect(keyboardState(false, true, 200, 390)).toEqual({ keyboard: false, cramped: false });
    // Focused by the app (no keyboard came), or a browser bar coming and going.
    expect(keyboardState(true, true, 844, 844)).toEqual({ keyboard: false, cramped: false });
    expect(keyboardState(true, true, 790, 844)).toEqual({ keyboard: false, cramped: false });
  });
});

const fakeWindow = (ua: string) => ({
  visualViewport: null,
  innerHeight: 800,
  document,
  navigator: { userAgent: ua, maxTouchPoints: 5 },
  matchMedia: (q: string) => ({ matches: q === "(pointer: coarse)" }),
  addEventListener: () => {},
  removeEventListener: () => {},
  setTimeout: (f: () => void) => setTimeout(f, 0),
});

describe("followViewport", () => {
  it("writes the box to <html> and follows the keyboard", () => {
    const listeners: Record<string, () => void> = {};
    const vv = { height: 844, offsetTop: 0, scale: 1, addEventListener: (t: string, f: () => void) => (listeners[t] = f), removeEventListener: (t: string) => delete listeners[t] };
    const win = { ...fakeWindow("Android"), visualViewport: vv, innerHeight: 844, innerWidth: 390 } as unknown as Window;
    const stop = followViewport(win);
    const root = document.documentElement.style;
    const keyboard = () => document.documentElement.hasAttribute("data-keyboard");
    expect(root.getPropertyValue("--app-h")).toBe("844px");
    const field = document.createElement("textarea");
    document.body.append(field);
    field.focus();
    expect(keyboard()).toBe(false); // focused, but no keyboard has come up
    vv.height = 500;
    vv.offsetTop = 40;
    listeners.resize();
    expect(root.getPropertyValue("--app-h")).toBe("500px");
    expect(root.getPropertyValue("--app-top")).toBe("40px");
    expect(keyboard()).toBe(true);
    expect(document.documentElement.hasAttribute("data-cramped")).toBe(false);
    field.remove();
    vv.height = 844;
    listeners.resize();
    expect(keyboard()).toBe(false);
    stop();
    expect(listeners).toEqual({});
  });

  it("stops iOS zooming into small fields, and only there", () => {
    const meta = document.createElement("meta");
    meta.name = "viewport";
    meta.content = "width=device-width, initial-scale=1";
    document.head.append(meta);
    const win = (ua: string) => fakeWindow(ua) as unknown as Window;
    const stops = [followViewport(win("Mozilla/5.0 (Linux; Android 14)"))];
    expect(meta.content).toBe("width=device-width, initial-scale=1");
    stops.push(followViewport(win("Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X)")));
    stops.push(followViewport(win("Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X)")));
    expect(meta.content).toBe("width=device-width, initial-scale=1, maximum-scale=1");
    stops.forEach((stop) => stop());
    meta.remove();
  });

  it("keeps data-keyboard across iOS orientation or iPad Split View width changes and resets drifted scrollY on dismiss", () => {
    const vvListeners: Record<string, () => void> = {};
    const winListeners: Record<string, () => void> = {};
    const scheduled: { ms: number; fn: () => void }[] = [];
    const scrollTo = (x: number, y: number) => {
      win.scrollX = x;
      win.scrollY = y;
    };
    const vv = {
      height: 844,
      offsetTop: 0,
      scale: 1,
      addEventListener: (t: string, f: () => void) => (vvListeners[t] = f),
      removeEventListener: (t: string) => delete vvListeners[t],
    };
    const win = {
      ...fakeWindow("Mozilla/5.0 (iPad; CPU OS 18_0 like Mac OS X)"),
      visualViewport: vv,
      innerHeight: 844,
      innerWidth: 768,
      scrollX: 0,
      scrollY: 0,
      scrollTo,
      addEventListener: (t: string, f: () => void) => (winListeners[t] = f),
      removeEventListener: (t: string) => delete winListeners[t],
      setTimeout: (fn: () => void, ms = 0) => {
        scheduled.push({ ms, fn });
        return scheduled.length;
      },
      clearTimeout: () => {},
    };
    const stop = followViewport(win as unknown as Window);
    const field = document.createElement("textarea");
    document.body.append(field);
    field.focus();
    // Keyboard opens on iPad: visualViewport shrinks while layout innerHeight stays 844.
    vv.height = 500;
    vv.offsetTop = 60;
    win.scrollY = 60;
    vvListeners.resize();
    expect(document.documentElement.hasAttribute("data-keyboard")).toBe(true);

    // User drags Split View divider (width changes from 768 -> 500) while keyboard stays up.
    win.innerWidth = 500;
    winListeners.resize();
    expect(document.documentElement.hasAttribute("data-keyboard")).toBe(true);

    // Keyboard dismisses; iOS leaves scrollY stuck at 60 until settled reset runs.
    field.blur();
    vv.height = 844;
    vv.offsetTop = 0;
    scheduled.splice(0).forEach((t) => t.fn());
    expect(win.scrollY).toBe(0);
    expect(document.documentElement.hasAttribute("data-keyboard")).toBe(false);

    field.remove();
    stop();
  });
});
