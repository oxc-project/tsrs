// npm/tsrs-wasm against native tsrs. Each test names the regression it catches.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { Worker } from "node:worker_threads";
import { EXIT_CRASHED, makeRequest, memoryFileSystem, parseReply, runTsc } from "../core.js";
import { loadModule, tsc } from "../node.js";
import { bin, pkg, project, rm, runBin, runNative, tree } from "./helpers.mjs";

const SOURCES = {
    "tsconfig.json": JSON.stringify({ compilerOptions: { rootDir: "src", outDir: "out", declaration: true, sourceMap: true, strict: true }, include: ["src"] }),
    "src/a.ts": "export function f(x: string): number { return x.length; }\nexport const bad: string = f('é😀');\n",
    "src/b.ts": "import { f } from './a';\nexport default f(1);\n",
};

// Regression: text drift between the module and native tsrs (diagnostic text, paths, emitted file bytes) when the
// module runs over in-memory files.
test("in-memory check and emit equal native", async () => {
    const dir = project(SOURCES);
    try {
        const files = Object.fromEntries(Object.entries(SOURCES).map(([k, v]) => [path.join(dir, k), v]));
        const r = await tsc(["-p", ".", "--pretty", "false"], { cwd: dir, files });
        const n = runNative(["-p", ".", "--pretty", "false"], dir);
        assert.equal(r.stdout, n.stdout);
        assert.equal(r.exitCode, n.exitCode);
        const emitted = Object.fromEntries(Object.entries(tree(path.join(dir, "out"))).map(([k, v]) => [path.join(dir, "out", k), v.toString("utf8")]));
        assert.deepEqual(r.files, emitted);
        assert.ok(Object.keys(emitted).length >= 6);
    } finally {
        rm(dir);
    }
});

// Regression: JSON diagnostics lose fields or file-less diagnostics (a bad command-line option has no file and no
// positions) break the encoder.
test("JSON diagnostics, including one without a file", async () => {
    const r = await tsc(["/p/a.ts", "--noEmit", "--strictt"], { files: { "/p/a.ts": "const s: string = 1;\n" }, cwd: "/p", diagnostics: "json" });
    assert.equal(r.stdout, "");
    const option = r.diagnostics.find((d) => d.code === 5025 || d.code === 5023);
    assert.ok(option, JSON.stringify(r.diagnostics));
    assert.equal(option.fileName, undefined);
    const r2 = await tsc(["/p/a.ts", "--noEmit"], { files: { "/p/a.ts": "const s: string = 1;\n" }, cwd: "/p", diagnostics: "json" });
    assert.deepEqual(r2.diagnostics.map((d) => [d.fileName, d.code, d.pos, d.end, d.startPosition]), [["/p/a.ts", 2322, 6, 7, { line: 0, character: 6 }]]);
    assert.equal(r2.exitCode, 2);
});

// Regression: the Node file-system host fails to read or write the real file system (stat, readDir, write with
// missing parent directories).
test("real file system read and write", async () => {
    const dir = project(SOURCES);
    try {
        const r = await tsc(["-p", ".", "--pretty", "false"], { cwd: dir });
        assert.equal(r.exitCode, 2);
        assert.match(r.stdout, /src\/a\.ts\(2,14\): error TS2322/);
        assert.ok(fs.existsSync(path.join(dir, "out/a.js")) && fs.existsSync(path.join(dir, "out/b.d.ts")));
        assert.deepEqual(tree(path.join(dir, "out")), (runNative(["-p", ".", "--pretty", "false"], dir), tree(path.join(dir, "out"))));
    } finally {
        rm(dir);
    }
});

// Regression: output lost on a non-blocking pipe (EAGAIN) when the reader is slow, so a CI log misses diagnostics.
test("a slow pipe reader gets every byte", async () => {
    const lines = Array.from({ length: 4000 }, (_, i) => `export const v${i}: string = ${i};`).join("\n");
    const dir = project({ "a.ts": lines });
    try {
        const child = spawn(process.execPath, [bin, "a.ts", "--noEmit", "--pretty", "false"], { cwd: dir });
        child.stdout.pause();
        await new Promise((r) => setTimeout(r, 500));
        const chunks = [];
        child.stdout.on("data", (c) => chunks.push(c));
        child.stdout.resume();
        const code = await new Promise((r) => child.on("close", r));
        const out = Buffer.concat(chunks).toString();
        assert.ok(out.length > 200_000, `${out.length} bytes`);
        assert.equal(out, runNative(["a.ts", "--noEmit", "--pretty", "false"], dir).stdout);
        assert.equal(code, 2);
    } finally {
        rm(dir);
    }
});

// Regression: the byte-order mark is dropped (or doubled) when emitted files come back from the module as text.
test("--emitBOM is kept in memory mode", async () => {
    const r = await tsc(["/p/a.ts", "--emitBOM", "--outDir", "/p/out"], { files: { "/p/a.ts": "export const a = 1;\n" }, cwd: "/p" });
    assert.equal(r.exitCode, 0);
    assert.ok(r.files["/p/out/a.js"].startsWith("﻿export const a = 1;"), JSON.stringify(r.files));
});

// Regression: write errors (permission denied, a path through a file) print a different text than native tsrs.
test("write error texts equal native", async () => {
    const dir = project({ "a.ts": "export const a = 1;\n", "locked/.keep": "" });
    try {
        fs.chmodSync(path.join(dir, "locked"), 0o555);
        // root ignores the read-only bit, so only the path-through-a-file case fails there.
        const cases = process.getuid?.() === 0 ? [] : [["a.ts", "--outDir", "locked/out"]];
        for (const args of [...cases, ["a.ts", "--outDir", "a.ts/sub"]]) {
            const r = await tsc([...args, "--pretty", "false"], { cwd: dir });
            const n = runNative([...args, "--pretty", "false"], dir);
            assert.equal(r.stdout, n.stdout);
            assert.match(r.stdout, /TS5033/);
            assert.equal(r.exitCode, n.exitCode);
        }
    } finally {
        rm(dir);
    }
});

// Regression: in-memory write errors (path through a file or target is an implicit directory) are reported as
// TS5033 and emit nothing, instead of exiting 0 and writing under a regular file (issue #1044).
test("in-memory write errors report TS5033", async () => {
    const cases = [
        {
            name: "outDir is a regular file",
            files: {
                "/src/a.ts": "export const a = 1;\n",
                "/src/dist": "This is a regular file.\n",
                "/src/tsconfig.json": JSON.stringify({ compilerOptions: { outDir: "dist", types: [], skipLibCheck: true }, files: ["a.ts"] }),
            },
        },
        {
            name: "emitted file path is an implicit directory",
            files: {
                "/src/a.ts": "export const a = 1;\n",
                "/src/dist/a.js/nested": "x\n",
                "/src/tsconfig.json": JSON.stringify({ compilerOptions: { outDir: "dist", types: [], skipLibCheck: true }, files: ["a.ts"] }),
            },
        },
    ];
    for (const { name, files } of cases) {
        const r = await tsc(["-p", ".", "--pretty", "false"], { cwd: "/src", files });
        assert.equal(r.exitCode, 2, name);
        assert.match(r.stdout, /TS5033/, name);
        assert.deepEqual(r.files, {}, name);
    }
});

// Regression: watch mode starts (and never exits) instead of being refused, in any spelling, or `--watch false`
// is refused. The module has no file watcher; native tsrs watches (so it is not run here: it would not exit).
test("--watch is refused in every spelling; --watch false runs", async () => {
    const dir = project({ "a.ts": "export const a = 1;\n", "args.txt": "a.ts\n--watch\n" });
    try {
        for (const args of [["a.ts", "--watch"], ["a.ts", "-w"], ["a.ts", "--WATCH"], ["@args.txt"]]) {
            const r = await tsc([...args, "--noEmit"], { cwd: dir });
            assert.equal(r.stderr, "error: watch mode (--watch) on this platform is not supported by tsrs.\n", args.join(" "));
            assert.equal(r.stdout, "", args.join(" "));
            assert.equal(r.exitCode, 5); // ExitStatus::NotImplemented
        }
        const ok = await tsc(["a.ts", "--watch", "false", "--noEmit"], { cwd: dir });
        assert.equal(ok.exitCode, 0);
        assert.equal(ok.stdout, "");
    } finally {
        rm(dir);
    }
});

// Regression: `-b` with JSON diagnostics runs and its build-mode text is lost.
test("JSON diagnostics with -b are refused", async () => {
    const r = await tsc(["-b"], { files: { "/p/tsconfig.json": "{}", "/p/a.ts": "export const a = 1;\n" }, cwd: "/p", diagnostics: "json" });
    assert.equal(r.exitCode, 1);
    assert.equal(r.stdout, "error: diagnostics as JSON are not supported with --build\n");
});

// `tsc -b` twice, natively on disk and in memory, with `edits` made before the second build, which in memory gets the
// first build's outputs back. Both second builds must print the same, exit the same and change the same outputs to the
// same bytes. Returns the in-memory second build.
async function rebuild(sources, edits) {
    const dir = project(sources);
    try {
        const abs = (files) => Object.fromEntries(Object.entries(files).map(([f, text]) => [path.join(dir, f), text]));
        const read = () => Object.fromEntries(Object.entries(tree(dir)).map(([f, data]) => [path.join(dir, f), data.toString("utf8")]));
        const changed = (files, before) => Object.fromEntries(Object.entries(files).filter(([f, text]) => before[f] !== text));
        const args = ["-b", ".", "--pretty", "false"];
        const first = await tsc(args, { cwd: dir, files: abs(sources) });
        assert.equal(runNative(args, dir).exitCode, 0);
        const built = read();
        assert.deepEqual(first.files, changed(built, abs(sources)));
        // Native compares modification times: date the first build a minute back, so an edit is newer than it.
        const old = new Date(Date.now() - 60_000);
        for (const f of Object.keys(built)) fs.utimesSync(f, old, old);
        for (const [f, text] of Object.entries(abs(edits))) fs.writeFileSync(f, text);
        const passed = { ...built, ...abs(edits) };
        const r = await tsc(args, { cwd: dir, files: passed });
        const n = runNative(args, dir);
        assert.equal(r.stdout, n.stdout);
        assert.equal(r.exitCode, n.exitCode);
        const [memory, native] = [changed(r.files, passed), changed(read(), passed)];
        assert.deepEqual(Object.keys(memory).sort(), Object.keys(native).sort());
        for (const f of Object.keys(native)) assert.equal(memory[f], native[f], f);
        return { ...r, files: Object.fromEntries(Object.entries(r.files).map(([f, text]) => [path.relative(dir, f), text])) };
    } finally {
        rm(dir);
    }
}

const COMPOSITE = { composite: true, outDir: "dist", types: [], skipLibCheck: true };
const oneProject = (options = COMPOSITE) => ({
    "tsconfig.json": JSON.stringify({ compilerOptions: options, files: ["a.ts"] }),
    "a.ts": "export const x: number = 1;\n",
});
const REFERENCES = {
    "tsconfig.json": JSON.stringify({ files: [], references: [{ path: "core" }, { path: "app" }] }),
    "core/tsconfig.json": JSON.stringify({ compilerOptions: COMPOSITE, files: ["index.ts"] }),
    "core/index.ts": "export function f(): number { return 1; }\n",
    "app/tsconfig.json": JSON.stringify({ compilerOptions: COMPOSITE, files: ["main.ts"], references: [{ path: "../core" }] }),
    "app/main.ts": 'import { f } from "../core/index";\nexport const n: number = f();\n',
};

// Regression: every in-memory file had the same modification time, so `-b` took an edited input for no newer than
// the build info passed back with it and reported the project up to date (issue #1042), with the default build info
// name and with one that does not end in .tsbuildinfo.
test("-b in memory rebuilds an edited input, as native", async () => {
    for (const options of [COMPOSITE, { ...COMPOSITE, tsBuildInfoFile: "dist/build-state" }]) {
        const r = await rebuild(oneProject(options), { "a.ts": 'export const x: number = "wrong";\n' });
        assert.match(r.stdout, /^a\.ts\(1,14\): error TS2322/);
        assert.equal(r.exitCode, 2);
    }
});

// Regression: `-b` in memory re-emits a project whose files did not change, which native reports up to date.
test("-b in memory re-emits nothing when nothing changed, as native", async () => {
    const r = await rebuild(oneProject(), {});
    assert.deepEqual(r.files, {});
    assert.equal(r.exitCode, 0);
});

// Regression: with project references in memory, an upstream edit is missed, or the downstream project is not
// rechecked when the upstream declarations change, or is re-emitted when they do not.
test("-b in memory rechecks a downstream project only when upstream declarations change, as native", async () => {
    const body = await rebuild(REFERENCES, { "core/index.ts": "export function f(): number { return 2; }\n" });
    assert.deepEqual(Object.keys(body.files).sort(), ["core/dist/index.js", "core/dist/tsconfig.tsbuildinfo"]);
    assert.equal(body.exitCode, 0);
    const types = await rebuild(REFERENCES, { "core/index.ts": "export function f(): string { return ''; }\n" });
    assert.match(types.stdout, /^app\/main\.ts\(2,14\): error TS2322/);
    assert.ok("core/dist/index.d.ts" in types.files && "app/dist/tsconfig.tsbuildinfo" in types.files, JSON.stringify(Object.keys(types.files)));
    assert.equal(types.exitCode, 2);
});

// Regression: a symlinked current directory prints other paths than native tsrs (native uses the real cwd).
test("a symlinked cwd prints the same paths as native", () => {
    const dir = project({ "real/tsconfig.json": JSON.stringify({ compilerOptions: { noEmit: true }, files: ["a.ts"] }), "real/a.ts": "const s: string = 1;\n" });
    try {
        fs.symlinkSync(path.join(dir, "real"), path.join(dir, "link"));
        const cwd = path.join(dir, "link");
        const r = runBin(["-p", ".", "--pretty", "false", "--listFiles"], cwd);
        const n = runNative(["-p", ".", "--pretty", "false", "--listFiles"], cwd);
        assert.equal(r.stdout, n.stdout);
        assert.equal(r.exitCode, 2);
    } finally {
        rm(dir);
    }
});

// Regression: the package's own declarations stop type-checking (for TypeScript users of the package), with or
// without the DOM library.
test("index.d.ts type-checks, with and without lib dom", async () => {
    const files = {};
    for (const f of ["index.d.ts", "core.d.ts"]) files[`/pkg/${f}`] = fs.readFileSync(path.join(pkg, f));
    files["/pkg/use.ts"] = 'import { tsc, type TscResult } from "./index.js";\nexport async function check(): Promise<number> { const r: TscResult = await tsc(["-p", "."], { files: { "/a.ts": "" }, diagnostics: "json" }); return r.diagnostics?.length ?? r.exitCode; }\n';
    for (const lib of ["es2022", "es2022,dom"]) {
        const r = await tsc(["/pkg/use.ts", "--noEmit", "--strict", "--module", "nodenext", "--target", "es2022", "--lib", lib, "--types", ""], { files, cwd: "/pkg" });
        assert.equal(r.stdout, "", lib);
        assert.equal(r.exitCode, 0);
    }
});

// Regression: browser.js (the browser entry) breaks; a Node worker with in-memory files stands in for a browser.
test("browser.js runs in a worker with memoryFileSystem", async () => {
    const module = loadModule();
    const worker = new Worker(
        `import { tsc } from ${JSON.stringify(new URL("../browser.js", import.meta.url).href)};
         import { parentPort, workerData } from "node:worker_threads";
         const r = await tsc(["/p/a.ts", "--noEmit", "--pretty", "false"], { module: workerData.module, files: { "/p/a.ts": "const s: string = 1;\\n" }, cwd: "/p" });
         parentPort.postMessage(r);`,
        { eval: true, workerData: { module }, resourceLimits: { stackSizeMb: 256 } },
    );
    const r = await new Promise((resolve, reject) => {
        worker.once("message", resolve);
        worker.once("error", reject);
    });
    assert.equal(r.stdout, "a.ts(1,7): error TS2322: Type 'number' is not assignable to type 'string'.\n");
    assert.equal(r.exitCode, 2);
});

// Regression: a trap (shadow-stack overflow, out of memory, `unreachable`) rejects the run, so the bin dies with
// status 1, which a script cannot tell from tsc's "errors, outputs skipped". The real module needs a 150k-term
// expression and ~50 s to overflow its 80 MiB shadow stack, so a 5-function module whose tsrs_run is `unreachable`
// stands in for it.
test("a trap exits with EXIT_CRASHED and a message", () => {
    const str = (s) => [s.length, ...Buffer.from(s)];
    const section = (id, ...items) => [id, items.flat().length + 1, items.length, ...items.flat()];
    const exports = [["memory", 2, 0], ["tsrs_input", 0, 0], ["tsrs_run", 0, 1], ["tsrs_output", 0, 2], ["tsrs_output_len", 0, 2]];
    const bytes = [
        ...[0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0],
        ...section(1, [0x60, 1, 0x7f, 1, 0x7f], [0x60, 0, 1, 0x7f]), // (i32) -> i32, () -> i32
        ...section(3, [0], [1], [1]),
        ...section(5, [0, 1]), // one page
        ...section(7, ...exports.map(([name, kind, index]) => [...str(name), kind, index])),
        ...section(10, [4, 0, 0x41, 0, 0x0b], [3, 0, 0x00, 0x0b], [4, 0, 0x41, 0, 0x0b]), // i32.const 0; unreachable
    ];
    const err = [];
    const r = runTsc(new WebAssembly.Module(new Uint8Array(bytes)), { cwd: "/", args: [], flags: 0 }, memoryFileSystem(), { stderr: (c) => err.push(c) });
    assert.equal(r.exitCode, EXIT_CRASHED);
    assert.match(Buffer.concat(err).toString(), /^error: tsrs\.wasm trapped \(RuntimeError: unreachable/);
});

// Regression: wasm32 addresses at or above 2 GiB reach JavaScript as negative numbers, so the host failed to copy a
// file into the module or misread its reply there (issue #806). Growing memory by 2 GiB before the run puts the
// module's later allocations above 0x80000000.
test("host buffers at or above 2 GiB", () => {
    const files = { "/p/a.ts": `/*${"a".repeat(1024 * 1024)}*/\nconst s: string = 1;\n` };
    const request = makeRequest(["/p/a.ts", "--noEmit"], { cwd: "/p", json: true });
    const r = runTsc(loadModule(), request, memoryFileSystem(files), { beforeRun: (memory) => memory.grow(32768) });
    assert.equal(r.exitCode, 2);
    assert.deepEqual(parseReply(r.reply).map((d) => d.code), [2322]);
});

// Regression: the engine's own stack running out (a RangeError, not a RuntimeError) also rejects instead of exiting
// with EXIT_CRASHED; a 1 MB worker stack overflows on a 5,000-term expression that the default 256 MB checks.
test("the engine's stack running out exits with EXIT_CRASHED", async () => {
    const files = { "/p/a.ts": `export const s: string = ${"1 + ".repeat(5000)}1;\n` };
    const r = await tsc(["/p/a.ts", "--noEmit"], { cwd: "/p", files, stackSizeMb: 1 });
    assert.equal(r.exitCode, EXIT_CRASHED);
    assert.match(r.stderr, /^error: tsrs\.wasm trapped \(RangeError: Maximum call stack size exceeded\)/);
});
