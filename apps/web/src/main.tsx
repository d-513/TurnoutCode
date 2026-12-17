import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "./index.css";
import { App } from "./App";
import { setPageBackdrop } from "./lib/tauri";
import { suppressNativeContextMenu } from "./components/WindowChrome";

suppressNativeContextMenu();
setPageBackdrop();
window.matchMedia("(prefers-color-scheme: dark)").addEventListener("change", setPageBackdrop);

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);

// PWA: the app shell works offline (production only; never caches /api, see src/api/snapshot.ts).
if (import.meta.env.PROD && "serviceWorker" in navigator && !("__TAURI_INTERNALS__" in window)) {
  window.addEventListener("load", () => {
    navigator.serviceWorker.register("/sw.js").catch(() => {});
  });
}
