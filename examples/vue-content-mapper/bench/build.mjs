// Run in a fresh process so Vite releases its memory before the serial checker starts.
// Use the production compiler and bridge snapshots, without run.mjs's debug trace or readback.
import assert from "node:assert/strict";
import { mkdirSync, renameSync, writeFileSync } from "node:fs";
import { basename } from "node:path";
import { build } from "vite";
import vue from "@vitejs/plugin-vue";
import { publish } from "../bridge/pipe.mjs";
import { options } from "../vite.config.mjs";

const [mode, count] = process.argv.slice(2);
const memory = process.env.VUE_PIPE === "1";
const captured = new Set();
function capture(fileName, content, result, passes) {
  const key = memory ? fileName : "prepared/" + basename(fileName);
  assert.equal(passes, 1);
  assert(!result.supplemental?.length);
  assert(!captured.has(key));
  captured.add(key);
  if (memory) return publish(fileName, content, result);
  const { text, ...metadata } = result;
  writeFileSync(key + ".ts", text);
  writeFileSync(key + ".tmp", JSON.stringify({ fileName, content, metadata }));
  renameSync(key + ".tmp", key + ".json");
}
const shared = ["shared", "split", "overlap"].includes(mode);
if (shared && !memory) mkdirSync("prepared");
const plugin = shared
  ? vue({
      compiler: (await import("../compiler.mjs")).compiler(
        capture,
        mode === "overlap" ? "split" : mode,
      ),
    })
  : vue();
await build({
  ...options,
  configFile: false,
  plugins: [plugin],
  logLevel: "warn",
  build: { ...options.build, write: process.env.VUE_CHECK_ONLY !== "1", minify: "oxc" },
});
if (shared && count) assert.equal(captured.size, Number(count));
if (process.env.VUE_MAPPER_PARSER === "oxc" && process.env.VUE_PARSER_STATS === "1") {
  const { parseCounts } = await import("../oxc-ast.mjs");
  const counts = parseCounts();
  assert.equal(counts.scripts, captured.size);
  assert(counts.expressions > 0);
  console.log("VUE_OXC " + JSON.stringify(counts));
}
