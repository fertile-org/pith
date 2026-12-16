import path from "node:path";
import { fileURLToPath } from "node:url";
import { svelte } from "@sveltejs/vite-plugin-svelte";
import { defineConfig } from "vite";

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(here, "../..");
const app = path.join(repo, "app");
const shim = path.join(here, "tauri-shim.js");

export default defineConfig({
  root: app,
  plugins: [svelte()],
  resolve: {
    alias: {
      "@tauri-apps/api/core": shim,
      "@tauri-apps/api/window": shim,
      "@tauri-apps/api/event": shim,
      "@tauri-apps/plugin-dialog": shim,
    },
  },
  server: {
    port: 1420,
    strictPort: true,
    host: "127.0.0.1",
    fs: { allow: [repo] },
  },
});
