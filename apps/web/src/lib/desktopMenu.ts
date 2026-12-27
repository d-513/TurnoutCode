// Native desktop menubar event listener (`crates/desktop/src/menu.rs` → `"turnout://menu"`).
// No-op outside the Tauri desktop app.
import { useEffect } from "react";
import { requestNewChat } from "../components/Layout";
import { openPalette } from "../components/Palette";
import { appStore } from "../store/app";
import { goBack, goForward } from "./history";
import { navigate, parseRoute } from "./router";
import { isTauri } from "./tauri";

export const DESKTOP_MENU_EVENT = "turnout://menu";

type TauriEvent<T> = { event: string; id: number; payload: T };

type TauriEventInternals = {
  invoke: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
  transformCallback?: <T>(callback?: (response: T) => void, once?: boolean) => number;
  unregisterCallback?: (id: number) => void;
};

function eventInternals(): TauriEventInternals | undefined {
  if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) return undefined;
  return (window as unknown as { __TAURI_INTERNALS__?: TauriEventInternals }).__TAURI_INTERNALS__;
}

function resolveProjectContext(): { projectId?: string; branch?: string } {
  const route = parseRoute(location.hash);
  if ("projectId" in route) {
    return {
      projectId: route.projectId,
      branch: "branch" in route ? route.branch : undefined,
    };
  }
  const state = appStore.get();
  if (route.name === "block") {
    const detail = state.details[route.blockId]?.block;
    if (detail) return { projectId: detail.project_id, branch: detail.branch };
    for (const graph of Object.values(state.graphs)) {
      for (const lane of graph.lanes) {
        const found = lane.blocks.find((b) => b.id === route.blockId);
        if (found) return { projectId: found.project_id, branch: found.branch };
      }
    }
  }
  try {
    const last = localStorage.getItem("turnout.sidebar.project");
    if (last && state.projects?.some((p) => p.id === last)) {
      return { projectId: last };
    }
  } catch {
    /* storage unavailable */
  }
  return { projectId: state.projects?.[0]?.id };
}

/** Dispatch a single action emitted by the native desktop menubar. */
export function handleDesktopMenuAction(action: string): void {
  switch (action) {
    case "new_chat": {
      const { projectId, branch } = resolveProjectContext();
      if (projectId) requestNewChat(projectId, branch);
      else navigate({ name: "projects" });
      return;
    }
    case "projects":
      navigate({ name: "projects" });
      return;
    case "nodes":
      navigate({ name: "nodes" });
      return;
    case "settings":
      navigate({ name: "settings" });
      return;
    case "back":
      goBack();
      return;
    case "forward":
      goForward();
      return;
    case "palette":
      openPalette();
      return;
    case "toggle_sidebar":
      // Dispatched on `window` so `Layout.tsx`'s `[` listener toggles even while an input is focused.
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "[", bubbles: true, cancelable: true }));
      return;
    case "reload":
      window.location.reload();
      return;
  }
}

/** Subscribe to native desktop menu events (`turnout://menu`). No-op outside Tauri. */
export function useDesktopMenu(): void {
  useEffect(() => {
    if (!isTauri()) return;
    const t = eventInternals();
    if (!t || typeof t.invoke !== "function" || typeof t.transformCallback !== "function") return;

    let cancelled = false;
    let eventId: number | null = null;
    const callbackId = t.transformCallback<TauriEvent<unknown>>((ev) => {
      if (typeof ev?.payload === "string") handleDesktopMenuAction(ev.payload);
    });

    void t
      .invoke<number>("plugin:event|listen", {
        event: DESKTOP_MENU_EVENT,
        target: { kind: "Any" },
        handler: callbackId,
      })
      .then((id) => {
        if (cancelled) {
          void t.invoke("plugin:event|unlisten", { event: DESKTOP_MENU_EVENT, eventId: id }).catch(() => {});
          t.unregisterCallback?.(callbackId);
        } else {
          eventId = id;
        }
      })
      .catch(() => {
        t.unregisterCallback?.(callbackId);
      });

    return () => {
      cancelled = true;
      if (eventId !== null) {
        void t.invoke("plugin:event|unlisten", { event: DESKTOP_MENU_EVENT, eventId }).catch(() => {});
      }
      t.unregisterCallback?.(callbackId);
    };
  }, []);
}
