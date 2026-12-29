import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  cpSync,
  existsSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { resolve } from "node:path";
import { verifyOutputs } from "./bench/verify.mjs";
import { transformWithOxc } from "vite";
import { formatScripts } from "./lsp.mjs";
import { format } from "oxfmt";
import { minifySync } from "oxc-minify";

function run(args, cwd, expected = 0) {
  const r = spawnSync(process.execPath, args, { cwd, encoding: "utf8", timeout: 60000 });
  if (r.error) throw r.error;
  const log = r.stdout + r.stderr;
  assert.equal(r.status, expected, log);
  return log;
}
const main = resolve("run.mjs");
const tsc = resolve("node_modules/typescript/bin/tsc");
const read = (path) => readFileSync(path, "utf8");
const original = [
  tsc,
  "--runExternalCode",
  "--noEmit",
  "--pretty",
  "false",
  "-p",
  "tsconfig.stock.json",
];

// Use an isolated project so existing build artifacts cannot affect the comparison.
const dir = mkdtempSync(resolve(".case-"));
try {
  for (const file of [
    "src",
    "index.html",
    "tsconfig.stock.json",
    "tsconfig.json",
    "package.json",
  ]) {
    cpSync(file, resolve(dir, file), { recursive: true });
  }
  symlinkSync(resolve("node_modules"), resolve(dir, "node_modules"), "junction");
  run(original, dir);
  run([main, "--stock"], dir);
  const log = run([main], dir);
  assert.match(log, /Identical Vite and tsrs inputs: 2/);
  console.log(log.trim());
  const files = (name) =>
    readdirSync(resolve(dir, name), { recursive: true, withFileTypes: true })
      .filter((file) => file.isFile())
      .map((file) => (file.parentPath + "/" + file.name).slice(resolve(dir, name).length + 1))
      .sort();
  const list = files("dist");
  assert.deepEqual(list, files("dist-stock"));
  for (const ext of [".js", ".js.map", ".css", ".html", ".svg"])
    assert.ok(list.some((f) => f.endsWith(ext)));
  for (const file of list) {
    const js = readFileSync(resolve(dir, "dist", file));
    assert.ok(js.equals(readFileSync(resolve(dir, "dist-stock", file))), "File differs: " + file);
    if (file.endsWith(".js")) assert.doesNotMatch(js.toString(), /__VLS_|template-helpers/);
  }
  console.log("PASS 1: stock and prototype builds are byte-identical (" + list.length + " files)");

  // Distinguish type erasure from dead code elimination without the bundler.
  for (const file of ["App.vue", "Counter.vue"]) {
    const minified = [];
    for (const path of ["baseline", "prepared"]) {
      const ts = read(resolve(dir, path, file + ".ts"));
      const { code } = await transformWithOxc(ts, file + ".ts", { lang: "ts" });
      if (path === "prepared") {
        assert.equal(ts.match(/function __VLS_check\(\)/g)?.length, 1);
        if (file === "App.vue") assert.equal(ts.match(/ref<number>\(42\)/g)?.length, 1);
        assert.match(code, /__VLS_check/);
        assert.match(code, /__VLS_helpers/);
      }
      const result = minifySync(file + ".js", code, { mangle: false, compress: { unused: true } });
      assert.deepEqual(result.errors, []);
      assert.doesNotMatch(result.code, /__VLS_|template-helpers/);
      minified.push(result.code);
    }
    assert.equal(minified[0], minified[1], file);
    console.log("PASS 2: Oxc alone removed check code and matched stock JS for " + file);
  }

  // Run the unmodified Vue mapper only as an oracle, outside the timed pipelines.
  function verifySplit() {
    rmSync(resolve(dir, "dist"), { recursive: true, force: true });
    assert.match(run([main, "--split"], dir), /Distinct runtime and check modules: 2/);
    assert.deepEqual(files("dist"), files("dist-stock"));
    for (const f of files("dist-stock")) {
      assert(
        readFileSync(resolve(dir, "dist", f)).equals(readFileSync(resolve(dir, "dist-stock", f))),
        f,
      );
    }
    verifyOutputs(dir, 2);
  }
  verifySplit();

  // Check UTF-16 positions and verify that a failed check prevents writing the bundle.
  const app = resolve(dir, "src/App.vue");
  const counter = resolve(dir, "src/Counter.vue");
  const edit = (path, from, to) => {
    const prev = read(path);
    assert.ok(prev.includes(from), from);
    writeFileSync(path, prev.replace(from, to));
  };
  // Compare a second build that combines branching and iteration.
  for (const name of ["dist", "dist-stock"]) rmSync(resolve(dir, name), { recursive: true });
  edit(app, "</script>", 'const items = [{ name: "Oxc", id: 1 }]\n</script>');
  edit(
    app,
    "<footer>",
    '<ul v-if="items.length"><li v-for="item in items" :key="item.id">{{ item.name }}</li></ul><p v-else>Empty</p>\n    <footer>',
  );
  run(original, dir);
  run([main, "--stock"], dir);
  run([main], dir);
  const second = files("dist");
  assert.deepEqual(second, files("dist-stock"));
  assert.equal(second.length, list.length);
  for (const file of second) {
    assert.ok(
      readFileSync(resolve(dir, "dist", file)).equals(
        readFileSync(resolve(dir, "dist-stock", file)),
      ),
      file,
    );
  }
  console.log("PASS 3: v-if, v-else and v-for match the stock build");

  verifySplit();

  // Exercise both a build snapshot and a newer, unsaved editor buffer.
  edit(app, "const count = ", "/* 😀 */ const count=");
  edit(counter, "count: number", "count:number");
  run([main, "--check"], dir);
  const docs = { "src/App.vue": read(app), "src/Counter.vue": read(counter) };
  const prepared = await formatScripts(dir, docs, true);
  const newer = {};
  const prefix = "<!-- unsaved -->\n";
  for (const [file, source] of Object.entries(docs)) {
    const expected = source
      .replace("const count=", "const count = ")
      .replace("count:number", "count: number");
    assert.notEqual(source, expected);
    assert.equal(prepared[file], expected);
    newer[file] = prefix + source;
    const full = await format(file, source);
    assert.deepEqual(full.errors, []);
    assert.equal((await format(file, full.code)).code, full.code);
  }
  const live = await formatScripts(dir, newer);
  for (const file of Object.keys(docs)) assert.equal(live[file], prefix + prepared[file]);
  assert.deepEqual(await formatScripts(dir, live), live);
  console.log(
    "PASS 4: mapped edits for built and unsaved SFCs, idempotent tsrs and oxfmt formatting",
  );

  edit(app, "{{ item.name }}", "{{ item.missing }}");
  edit(app, "ref<number>(42)", "ref<number>(42)\nconst bad: string = 4");
  edit(app, ':count="count"', 'count="42"');
  edit(app, "count++", "count.toUpperCase()");
  edit(counter, "count.toFixed(0)", "/* UTF-16 😀 */ count.toUpperCase()");
  const diagnostics = (log) =>
    log
      .split(/\r?\n/)
      .filter((line) => line.includes("error TS"))
      .sort();
  const reference = diagnostics(run(original, dir, 2));
  assert.equal(reference.length, 5);
  assert.equal(reference.filter((line) => line.includes("TS2339")).length, 3);
  assert.equal(reference.filter((line) => line.includes("TS2322")).length, 2);
  rmSync(resolve(dir, "dist"), { recursive: true });
  const once = diagnostics(run([main], dir, 2));
  assert.deepEqual(once, reference);
  assert.equal(existsSync(resolve(dir, "dist")), false);
  const split = diagnostics(run([main, "--split"], dir, 2));
  assert.deepEqual(split, reference);
  assert.equal(existsSync(resolve(dir, "dist")), false);
  for (const mode of ["memory", "stream", "oxc", "oxc-stream"]) {
    const errors = diagnostics(run([resolve("transport.mjs"), mode, "--check"], dir, 2));
    assert.deepEqual(errors, reference);
    assert.equal(existsSync(resolve(dir, "dist")), false);
  }
  console.log(
    "PASS 5: diagnostics match the stock mapper, including positions\n" + once.join("\n"),
  );
} finally {
  rmSync(dir, { recursive: true, force: true });
}
