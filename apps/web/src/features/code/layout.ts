// Sizes and choices of the Code page that hold for every project on this device.
import { createStore, useStore } from "../../store/store";

export type Layout = { side: boolean; width: number; diff: "split" | "inline"; wrap?: boolean };

const PROSE = /\.(md|mdx|markdown|txt|rst|adoc)$|(^|\/)(README|LICENSE|CHANGELOG|COPYING)$/i;
export const isProsePath = (path: string) => PROSE.test(path);
export const effectiveWrap = (wrap: boolean | undefined, path: string) => (wrap !== undefined ? wrap : isProsePath(path));

const KEY = "turnout.code.layout.v1";
export const MIN_SIDE = 180;
export const MAX_SIDE = 640;
export const DEFAULT: Layout = { side: true, width: 264, diff: "split" };

function read(): Layout {
  try {
    return { ...DEFAULT, ...(JSON.parse(localStorage.getItem(KEY) ?? "{}") as Partial<Layout>) };
  } catch {
    return DEFAULT;
  }
}

const store = createStore<Layout>(read());

export function setLayout(patch: Partial<Layout>) {
  store.set((s) => ({ ...s, ...patch }));
  try {
    localStorage.setItem(KEY, JSON.stringify(store.get()));
  } catch {
    /* storage unavailable */
  }
}
export const useCodeLayout = () => useStore(store, (s) => s);
export const layoutNow = () => store.get();
