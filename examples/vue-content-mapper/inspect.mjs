import { readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { transformWithOxc } from "vite";
import { minifySync } from "oxc-minify";
import assert from "node:assert/strict";

// Inspect the previous build without rerunning the Vue compiler.
mkdirSync("samples", { recursive: true });
for (const file of ["App.vue", "Counter.vue"]) {
  const path = "samples/" + file;
  const source = readFileSync("prepared/" + file + ".ts", "utf8");
  const { code } = await transformWithOxc(source, file + ".ts", { lang: "ts" });
  const result = minifySync(file + ".js", code, { mangle: false, compress: { unused: true } });
  assert.deepEqual(result.errors, []);
  assert.match(code, /function __VLS_check/);
  assert.doesNotMatch(result.code, /__VLS_|template-helpers/);
  writeFileSync(path + ".ts", source);
  writeFileSync(path + ".stripped.js", code);
  writeFileSync(path + ".min.js", result.code);
  console.log(
    file,
    [source, code, result.code].map((s) => Buffer.byteLength(s)).join(" → "),
    "bytes",
  );
}
