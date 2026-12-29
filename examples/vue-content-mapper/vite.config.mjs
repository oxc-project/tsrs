import { defineConfig } from "vite";
import vue from "@vitejs/plugin-vue";

// Development uses the stock plugin. The production experiment starts in run.mjs.
export const options = {
  build: { sourcemap: true, assetsInlineLimit: 0 },
};
export default defineConfig({ ...options, plugins: [vue()] });
