import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

// Dev: Vite on :5173 proxies the Hub API (incl. WebSockets) to TURNOUT_HUB_HTTP_ADDR.
const hub = `http://${process.env.TURNOUT_HUB_HTTP_ADDR ?? "127.0.0.1:7878"}`;

export default defineConfig({
  plugins: [react(), tailwindcss()],
  server: {
    port: 5173,
    strictPort: true,
    proxy: { "/api": { target: hub, ws: true, changeOrigin: true } },
  },
  build: { outDir: "dist", sourcemap: true },
});
