import { build } from "vite";
import vue from "@vitejs/plugin-vue";
import { mkdirSync, writeFileSync, readFileSync } from "node:fs";
import { basename, resolve } from "node:path";
import { spawnSync } from "node:child_process";
import { options } from "./vite.config.mjs";
import assert from "node:assert/strict";

const stock = process.argv.includes("--stock");
const split = process.argv.includes("--split");
const base = stock ? "baseline" : split ? "split-output" : "prepared";
mkdirSync(base, { recursive: true });
const inputs = new Map();
const counts = new Map();
const outputs = new Set();
function capture(fileName, content, { text, ...metadata }, passes) {
  assert.ok(!counts.has(fileName), "Duplicate module " + fileName);
  counts.set(fileName, passes);
  const output = base + "/" + basename(fileName);
  assert.ok(!outputs.has(output), "Component basenames must be unique");
  outputs.add(output);
  writeFileSync(output + ".ts", text);
  writeFileSync(output + ".json", JSON.stringify({ fileName, content, metadata }));
}
const plugin = stock
  ? vue()
  : vue({
      compiler: (await import("./compiler.mjs")).compiler(capture, split ? "split" : "formatted"),
    });
const pre = {
  name: "verify-vue-module",
  enforce: "pre",
  transform(code, id) {
    const [file, query] = id.split("?");
    if (!query || !file.endsWith(".vue") || new URLSearchParams(query).get("type") !== "script")
      return;
    assert.ok(!inputs.has(file));
    inputs.set(file, code);
    const path = base + "/" + basename(file) + ".ts";
    if (stock) writeFileSync(path, code);
    else if (split) {
      assert.doesNotMatch(code, /__VLS_/);
      writeFileSync(base + "/" + basename(file) + ".runtime.ts", code);
    } else assert.ok(readFileSync(path, "utf8") === code, "Unexpected Vite module text");
    // Leave the module unchanged for Oxc and Rolldown.
  },
};
const output = await build({
  ...options,
  configFile: false,
  plugins: [plugin, pre],
  logLevel: "warn",
  build: { ...options.build, write: false, minify: "oxc" },
});
assert.ok(inputs.has(resolve("src/App.vue")) && inputs.has(resolve("src/Counter.vue")));
if (!stock) {
  assert.equal(counts.size, inputs.size);
  console.log(
    "Vue template passes:",
    Object.fromEntries([...counts].map(([k, v]) => [basename(k), v])),
  );
  // Compare the actual transform responses in the tsrs trace with the Vite inputs.
  const checker = spawnSync(
    process.execPath,
    [
      "node_modules/tsrs/bin/tsrs",
      "--runExternalCode",
      "--noEmit",
      "--pretty",
      "false",
      "-p",
      "tsconfig.json",
    ],
    {
      encoding: "utf8",
      env: {
        ...process.env,
        TS_CONTENT_MAPPER_DEBUG: "1",
        VUE_REQUIRE_PREPARED: "1",
        VUE_SPLIT_OUTPUT: split ? "1" : "0",
      },
      maxBuffer: 16 * 1024 * 1024,
    },
  );
  if (checker.error) throw checker.error;
  if (checker.stdout) process.stdout.write(checker.stdout);
  const pending = new Map();
  const confirmed = new Set();
  for (const line of checker.stderr.split(/\r?\n/)) {
    const match = /^\[content mapper: local-vue-bridge\] (?:send|receive): (.*)$/.exec(line);
    if (!match) {
      if (line) console.error(line);
      continue;
    }
    const { id, method, params, result } = JSON.parse(match[1]);
    if (method === "transform") pending.set(id, params.fileName);
    if (pending.has(id) && result?.text) {
      const file = pending.get(id);
      if (split) {
        assert.ok(inputs.get(file) !== result.text);
        assert.equal(result.text, readFileSync(base + "/" + basename(file) + ".ts", "utf8"));
        assert(!result.supplemental?.length);
      } else
        assert.ok(
          inputs.get(file) === result.text,
          "Different module in tsrs and Vite for " + file,
        );
      confirmed.add(file);
    }
  }
  assert.equal(confirmed.size, inputs.size, "Missing mapper response");
  console.log(
    split ? "Distinct runtime and check modules:" : "Identical Vite and tsrs inputs:",
    confirmed.size,
  );
  if (checker.status !== 0) process.exit(checker.status ?? 1);
}
if (process.argv.includes("--check")) process.exit(0);
const dest = stock ? "dist-stock" : "dist";
for (const result of [output].flat()) {
  for (const item of result.output) {
    const path = dest + "/" + item.fileName;
    mkdirSync(resolve(path, ".."), { recursive: true });
    writeFileSync(path, item.type === "chunk" ? item.code : item.source);
    console.log(path);
  }
}
