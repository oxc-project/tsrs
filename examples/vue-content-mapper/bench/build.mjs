// Run in a fresh process so Vite releases its memory before the serial checker starts.
// Use the production compiler and bridge snapshots, without run.mjs's debug trace or readback.
import assert from "node:assert/strict";
import { mkdirSync, writeFileSync } from "node:fs";
import { basename } from "node:path";
import { build } from "vite";
import vue from "@vitejs/plugin-vue";
import { options } from "../vite.config.mjs";

const [mode, count] = process.argv.slice(2);
const captured = new Set();
function capture(fileName, content, { text, ...metadata }, passes) {
  const key = "prepared/" + basename(fileName);
  assert.equal(passes, 1);
  assert(!captured.has(key));
  captured.add(key);
  writeFileSync(key + ".ts", text);
  writeFileSync(key + ".json", JSON.stringify({ fileName, content, metadata }));
}
const shared = mode === "shared";
if (shared) mkdirSync("prepared");
const plugin = shared
  ? vue({ compiler: (await import("../compiler.mjs")).compiler(capture) })
  : vue();
await build({
  ...options,
  configFile: false,
  plugins: [plugin],
  logLevel: "warn",
  build: { ...options.build, minify: "oxc" },
});
if (shared) assert.equal(captured.size, Number(count));
