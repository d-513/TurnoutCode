import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "./index.css";
import { App } from "./App";
import { setPageBackdrop } from "./lib/tauri";
import { suppressNativeContextMenu } from "./components/WindowChrome";
import { followViewport } from "./lib/viewport";
import { reloadOnNewBuild } from "./lib/freshness";
import { onHubBack } from "./api/hub";
import { historyKeys, startHistory } from "./lib/history";

suppressNativeContextMenu();
followViewport();
setPageBackdrop();
startHistory();
historyKeys();
window.matchMedia("(prefers-color-scheme: dark)").addEventListener("change", setPageBackdrop);

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);

// PWA: the app shell works offline (production only; never caches /api, see src/api/snapshot.ts) and moves to a new
// build once the Hub serves one (lib/freshness.ts). The desktop app bundles its own UI: neither applies there.
if (import.meta.env.PROD && !("__TAURI_INTERNALS__" in window)) {
  reloadOnNewBuild(onHubBack);
  if ("serviceWorker" in navigator)
    window.addEventListener("load", () => {
      navigator.serviceWorker.register("/sw.js").catch(() => {});
    });
}
