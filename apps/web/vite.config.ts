/// <reference types="vitest/config" />
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

// Dev: Vite on :5173 proxies the Hub API (incl. WebSockets) to TURNOUT_HUB_HTTP_ADDR.
const hub = `http://${process.env.TURNOUT_HUB_HTTP_ADDR ?? "127.0.0.1:7878"}`;

export default defineConfig(({ command }) => ({
  // Previews are always served by the Hub, even when Vite serves this UI (lib/preview.ts).
  define: { __HUB_PORT__: JSON.stringify(command === "serve" && !process.env.VITEST ? new URL(hub).port : "") },
  plugins: [react(), tailwindcss()],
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
}));
