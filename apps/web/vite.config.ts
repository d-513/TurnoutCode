/// <reference types="vitest/config" />
import { copyFileSync, cpSync, createReadStream, existsSync, mkdirSync, readdirSync, realpathSync, rmSync, statSync } from "node:fs";
import { join, normalize, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { defineConfig, type Plugin } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import { fileIcons } from "./fileIcons.ts";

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

/**
 * Voice input runs Whisper in the page through transformers.js, whose ONNX runtime would fetch its WebAssembly from a
 * CDN. We serve the plain (CPU, single-thread capable) build ourselves at `/voice/ort/` (`features/voice/whisper.worker.ts`):
 * copied into the build, served from node_modules while developing. pnpm keeps onnxruntime-web next to transformers.js.
 */
const ORT_FILES = ["ort-wasm-simd-threaded.mjs", "ort-wasm-simd-threaded.wasm"];
function ortWasm(): Plugin {
  const transformers = realpathSync(fileURLToPath(new URL("node_modules/@huggingface/transformers", import.meta.url)));
  const dist = join(transformers, "..", "..", "onnxruntime-web", "dist");
  const prefix = "/voice/ort/";
  let outDir = "dist";
  return {
    name: "turnout:ort-wasm",
    configResolved(config) {
      outDir = resolve(config.root, config.build.outDir);
    },
    configureServer(server) {
      server.middlewares.use((req, res, next) => {
        const name = decodeURIComponent((req.url ?? "").split("?")[0]).slice(prefix.length);
        if (!(req.url ?? "").startsWith(prefix) || !ORT_FILES.includes(name)) return next();
        res.setHeader("Content-Type", name.endsWith(".wasm") ? "application/wasm" : "text/javascript");
        createReadStream(join(dist, name)).pipe(res);
      });
    },
    closeBundle() {
      mkdirSync(join(outDir, "voice/ort"), { recursive: true });
      for (const f of ORT_FILES) copyFileSync(join(dist, f), join(outDir, "voice/ort", f));
      // The runtime's bundle names its WebGPU build too, so Vite copies that (27 MB). The worker always points the runtime
      // at ours, so nothing ever loads it.
      const assets = join(outDir, "assets");
      for (const f of existsSync(assets) ? readdirSync(assets) : []) if (/^ort-wasm-simd-threaded\.asyncify-.*\.wasm$/.test(f)) rmSync(join(assets, f));
    },
  };
}

// Dev: Vite on :5173 proxies the Hub API (incl. WebSockets) to TURNOUT_HUB_HTTP_ADDR.
const hub = `http://${process.env.TURNOUT_HUB_HTTP_ADDR ?? "127.0.0.1:7878"}`;

export default defineConfig({
  plugins: [react(), tailwindcss(), fileIcons(), excalidrawFonts(), ortWasm()],
  server: {
    port: 5173,
    strictPort: true,
    proxy: { "/api": { target: hub, ws: true, changeOrigin: true, xfwd: true } },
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
    // One jsdom per worker, a fresh VM context per file: isolated like forks, without building
    // jsdom 85 times (half the run).
    pool: "vmThreads",
    setupFiles: ["./src/test/setup.ts"],
    include: ["src/**/*.test.{ts,tsx}"],
    css: false,
    restoreMocks: true,
  },
});
