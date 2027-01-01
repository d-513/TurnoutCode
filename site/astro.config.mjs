import { defineConfig } from "astro/config";
import tailwindcss from "@tailwindcss/vite";

const siteUrl = process.env.SITE_URL?.trim();
const siteBase = process.env.SITE_BASE?.trim() || "/";

export default defineConfig({
  ...(siteUrl ? { site: siteUrl } : {}),
  base: siteBase,
  output: "static",
  vite: {
    plugins: [tailwindcss()],
  },
  markdown: {
    shikiConfig: {
      themes: {
        light: "github-light",
        dark: "github-dark-dimmed",
      },
    },
  },
});
