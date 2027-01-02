#!/usr/bin/env node
// Times the API's first and repeated diagnostics requests over WebAssembly modules and native tsrs, and checks that
// every engine reports the same diagnostics. notes/wasm-build.md, "The API module", has the results.
//
//   TSRS_BINARY=target/release/tsrs node --conditions @typescript/source tools/wasm/api-bench.mjs \
//     --wasm tsrs=npm/tsrs-wasm/tsrs-api.wasm [--wasm go=<tsc.wasm>] [--rounds 5] [--out results.json] <tsconfig.json>...
//
// Each measurement is a new Node process. One callback-driven run records the files a project needs. Native tsrs reads
// a plain copy of them from a temporary directory and a module gets the same paths through `setFile`, so both see the
// same project; without its symlinks, it can have other diagnostics than the original.

import { execFileSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const self = fileURLToPath(import.meta.url);
const src = new URL("../../npm/tsrs/src/", import.meta.url);

const { API } = await import(new URL("api/sync/api.ts", src));
const { createFileSystemLayer, serverFS } = await import(new URL("api/fs.ts", src));
const { instantiateWasmSync, WasmTransport } = await import(new URL("wasm/index.ts", src));

function timed(times, name, f) {
    const start = performance.now();
    const result = f();
    times[name] = performance.now() - start;
    return result;
}

function openWasm(file, cwd, times = {}) {
    const bytes = fs.readFileSync(file);
    const module = timed(times, "compile", () => new WebAssembly.Module(bytes));
    return timed(times, "instantiate", () => new WasmTransport({ instance: instantiateWasmSync(module), cwd }));
}

const stat = file => fs.statSync(file, { throwIfNoEntry: false });

/** The files a project's diagnostics need: path to text. */
function record(wasm, config) {
    const files = new Map();
    const api = new API({
        transport: openWasm(wasm, path.dirname(config)),
        fs: {
            directoryExists: dir => dir.startsWith("bundled:") ? serverFS.useOS : stat(dir)?.isDirectory() ?? false,
            fileExists(file) {
                if (file.startsWith("bundled:")) return serverFS.useOS;
                const exists = stat(file)?.isFile() ?? false;
                if (exists) files.set(file, fs.readFileSync(file, "utf8"));
                return exists;
            },
            readFile(file) {
                if (file.startsWith("bundled:")) return serverFS.useOS;
                if (!stat(file)?.isFile()) return undefined;
                files.set(file, fs.readFileSync(file, "utf8"));
                return files.get(file);
            },
            getAccessibleEntries(dir) {
                if (dir.startsWith("bundled:")) return serverFS.useOS;
                const entries = stat(dir)?.isDirectory() ? fs.readdirSync(dir, { withFileTypes: true }) : [];
                return { files: entries.filter(e => e.isFile()).map(e => e.name), directories: entries.filter(e => e.isDirectory()).map(e => e.name) };
            },
            realpath: serverFS.identity,
            stat: serverFS.fakeStat,
            writeFile: serverFS.noop,
            removeFile: serverFS.noop,
        },
    });
    api.createSnapshot({ openProjects: [config] }).getConfiguredProject(config).program.getSemanticDiagnostics();
    api.close();
    return files;
}

function measure({ wasm, config, manifest }) {
    const times = {};
    const cwd = path.dirname(config);
    let api;
    if (wasm) {
        const files = JSON.parse(fs.readFileSync(manifest, "utf8"));
        const transport = openWasm(wasm, cwd, times);
        timed(times, "setFiles", () => files.forEach(([file, text]) => transport.setFile(file, text)));
        api = new API({ transport });
    }
    else {
        api = new API({ cwd });
        timed(times, "spawn", () => api.parseConfigFile(config));
    }
    const diagnostics = snapshot => snapshot.getConfiguredProject(config).program.getSemanticDiagnostics();
    let snapshot, found;
    timed(times, "first", () => found = diagnostics(snapshot = api.createSnapshot({ openProjects: [config] })));
    timed(times, "repeat", () => diagnostics(snapshot));
    // The edit travels in the request, so the project on disk stays as it is.
    const { program } = snapshot.getConfiguredProject(config);
    const edited = program.getSourceFileNames().find(file => !/node_modules|bundled:|\.d\.ts$/.test(file));
    const fileSystem = createFileSystemLayer([[edited, `${program.getSourceFile(edited).text}\nconst apiBenchEdit: string = 1;\n`]]);
    let after;
    timed(times, "edit", () => after = diagnostics(snapshot.update({ openProjects: [config], fileNotifications: { changed: [edited] }, fileSystem })));
    const digest = crypto.createHash("sha256").update(JSON.stringify([found, after], sortKeys)).digest("hex").slice(0, 16);
    api.close();
    return {
        times,
        count: found.length,
        digest,
        // Native tsrs is another process, so only a module's memory shows here.
        rssMiB: wasm && process.resourceUsage().maxRSS / 1024,
    };
}

// Upstream's server writes a diagnostic's fields in another order.
const sortKeys = (_, value) => value && typeof value === "object" && !Array.isArray(value) ? Object.fromEntries(Object.entries(value).sort(([a], [b]) => a < b ? -1 : 1)) : value;

const median = values => values.toSorted((a, b) => a - b)[values.length >> 1];

function main(argv) {
    const engines = [];
    const configs = [];
    let rounds = 5, out;
    for (let i = 0; i < argv.length; i++) {
        if (argv[i] === "--wasm") {
            const [name, file] = argv[++i].split("=");
            engines.push({ name, wasm: path.resolve(file) });
        }
        else if (argv[i] === "--rounds") rounds = Number(argv[++i]);
        else if (argv[i] === "--out") out = argv[++i];
        else configs.push(path.resolve(argv[i]));
    }
    const recorder = engines[0].wasm;
    engines.push({ name: "native" }, { name: "native, 1 thread", env: { RAYON_NUM_THREADS: "1" } });
    const results = [];
    for (const config of configs) {
        const root = fs.mkdtempSync(path.join(os.tmpdir(), "api-bench-"));
        const files = [...record(recorder, config)].map(([file, text]) => [path.join(root, file), text]);
        for (const [file, text] of files) {
            fs.mkdirSync(path.dirname(file), { recursive: true });
            fs.writeFileSync(file, text);
        }
        const manifest = path.join(root, "manifest.json");
        fs.writeFileSync(manifest, JSON.stringify(files));
        const runs = new Map(engines.map(engine => [engine, []]));
        for (let round = 0; round < rounds; round++) {
            for (const { env, ...engine } of engines) {
                const arg = JSON.stringify({ wasm: engine.wasm, config: path.join(root, config), manifest });
                const output = execFileSync(process.execPath, [...process.execArgv, self, "--measure", arg], { encoding: "utf8", env: { ...process.env, ...env } });
                runs.get(engines.find(e => e.name === engine.name)).push(JSON.parse(output));
            }
        }
        fs.rmSync(root, { recursive: true });
        for (const [{ name }, all] of runs) {
            const times = Object.fromEntries(Object.keys(all[0].times).map(key => [key, Math.round(median(all.map(run => run.times[key])) * 10) / 10]));
            results.push({ config, files: files.length, engine: name, ...times, rssMiB: all[0].rssMiB && Math.round(median(all.map(run => run.rssMiB))), diagnostics: all[0].count, digest: [...new Set(all.map(run => run.digest))].join(" ") });
        }
        const own = results.filter(r => r.config === config);
        console.log(`${config}: ${files.length} files, ${rounds} rounds, medians in ms`);
        console.table(own.map(({ config: _, files: __, ...rest }) => rest));
        if (new Set(own.map(r => r.digest)).size !== 1) {
            console.error("error: the engines report different diagnostics");
            process.exitCode = 1;
        }
    }
    if (out) fs.writeFileSync(out, JSON.stringify(results, undefined, 2) + "\n");
}

if (process.argv[2] === "--measure") console.log(JSON.stringify(measure(JSON.parse(process.argv[3]))));
else main(process.argv.slice(2));
