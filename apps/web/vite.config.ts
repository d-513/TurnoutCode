/// <reference types="vitest/config" />
import { cpSync, createReadStream, existsSync, statSync } from "node:fs";
import { join, normalize, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { defineConfig, type Plugin } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import { fileIcons } from "./fileIcons";

/**
 * Excalidraw loads its fonts from `window.EXCALIDRAW_ASSET_PATH` and otherwise from esm.sh. We serve them ourselves at
 * `/excalidraw/fonts/` (the whiteboard sets the path): copied into the build, served from node_modules while developing.
 */
function excalidrawFonts(): Plugin {
  const fonts = fileURLToPath(new URL("node_modules/@excalidraw/excalidraw/dist/prod/fonts", import.meta.url));
  const prefix = "/excalidraw/fonts/";
  let outDir = "dist";
  return {
    name: "turnout:excalidraw-fonts",
    configResolved(config) {
      outDir = resolve(config.root, config.build.outDir);
    },
    configureServer(server) {
      server.middlewares.use((req, res, next) => {
        const path = decodeURIComponent((req.url ?? "").split("?")[0]);
        if (!path.startsWith(prefix)) return next();
        const file = normalize(join(fonts, path.slice(prefix.length)));
        if (!file.startsWith(fonts) || !existsSync(file) || !statSync(file).isFile()) return next();
        res.setHeader("Content-Type", "font/woff2");
        createReadStream(file).pipe(res);
      });
    },
    closeBundle() {
      cpSync(fonts, join(outDir, "excalidraw/fonts"), { recursive: true });
    },
  };
}

// Dev: Vite on :5173 proxies the Hub API (incl. WebSockets) to TURNOUT_HUB_HTTP_ADDR.
const hub = `http://${process.env.TURNOUT_HUB_HTTP_ADDR ?? "127.0.0.1:7878"}`;

export default defineConfig({
  plugins: [react(), tailwindcss(), fileIcons(), excalidrawFonts()],
  server: {
    port: 5173,
    strictPort: true,
    proxy: { "/api": { target: hub, ws: true, changeOrigin: true } },
  },
  build: {
    outDir: "dist",
    sourcemap: true,
    rolldownOptions: {
      output: {
        // Keep React in its own long-lived chunk.
        codeSplitting: { groups: [{ name: "react", test: /node_modules[\\/](react|react-dom|scheduler)[\\/]/ }] },
      },
    },
  },
  test: {
    environment: "jsdom",
    setupFiles: ["./src/test/setup.ts"],
    include: ["src/**/*.test.{ts,tsx}"],
    css: false,
    restoreMocks: true,
  },
});
