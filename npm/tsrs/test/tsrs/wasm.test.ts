// The API over tsrs's WebAssembly module (crates/tsrs_wasm_api) against the native server: the same requests must get
// the same answers. `tools/wasm/build.sh api` builds the module; TSRS_API_WASM names another one.

import assert from "node:assert/strict";
import fs from "node:fs";
import test from "node:test";
import { API as AsyncAPI } from "tsrs/async";
import {
    type FileSystemCallbacks,
    serverFS,
} from "tsrs/fs";
import {
    API,
    type APIOptions,
} from "tsrs/sync";
import {
    instantiateWasmSync,
    type WebAssembly as Wasm,
    WasmTransport,
} from "tsrs/wasm";
import { createVirtualFileSystem } from "../testUtils.ts";

declare const WebAssembly: { Module: new(bytes: Uint8Array) => Wasm.Module; };

const wasmFile = process.env.TSRS_API_WASM ?? new URL("../../../tsrs-wasm/tsrs-api.wasm", import.meta.url);
const skip = fs.existsSync(wasmFile) ? false : "build the module with tools/wasm/build.sh api";
const module = skip ? undefined! : new WebAssembly.Module(fs.readFileSync(wasmFile));

const useOS: FileSystemCallbacks = {
    directoryExists: serverFS.useOS,
    fileExists: serverFS.useOS,
    getAccessibleEntries: serverFS.useOS,
    readFile: serverFS.useOS,
    realpath: serverFS.useOS,
    stat: serverFS.useOS,
    writeFile: serverFS.useOS,
    removeFile: serverFS.useOS,
};

// Sorted, because the native run's callbacks list files in this order and the module's in-memory files sorted.
const project = {
    "/app/tsconfig.json": `{ "compilerOptions": { "strict": true, "target": "es2022", "lib": ["es2022", "dom"], "types": ["env"] }, "include": ["src"] }`,
    "/app/package.json": `{ "name": "app", "types": "config.d.ts" }`,
    "/app/config.d.ts": "export declare const mode: 'dev' | 'prod';",
    "/app/node_modules/@types/env/index.d.ts": "declare const root: HTMLElement;",
    "/app/src/index.ts": "import { mode } from '../';\nimport { box } from './shapes';\nconst b = box({ mode, root });\nconst wrong: string = b.size;\nb.missing;\n",
    "/app/src/shapes.ts": "export interface Box<T> { value: T; size: number; }\nexport const box = <T>(value: T): Box<T> => ({ value, size: 1 });\n",
};
const index = "/app/src/index.ts";
const fixedIndex = "import { box } from './shapes';\nconst b = box([1, 2]);\nexport const size: number = b.size;\nb.value.push('x');\n";

function wasmTransport(instance = instantiateWasmSync(module), files: Record<string, string> = project) {
    const transport = new WasmTransport({ instance, cwd: "/app" });
    for (const [path, text] of Object.entries(files)) transport.setFile(path, text);
    return transport;
}

/** What an editor asks: a project's diagnostics, types and completions, then the same after an edit. */
function ask(options: APIOptions, write: (path: string, text: string) => void) {
    const api = new API(options);
    const read = (snapshot: ReturnType<typeof api.createSnapshot>) => {
        const { program, checker, languageService } = snapshot.getConfiguredProject("/app/tsconfig.json")!;
        const text = program.getSourceFile(index)!.text;
        const type = checker.getTypeAtPosition(index, text.indexOf("b ="))!;
        return {
            files: program.getSourceFileNames(),
            syntactic: program.getSyntacticDiagnostics(),
            semantic: program.getSemanticDiagnostics(),
            type: checker.typeToString(type),
            properties: checker.getPropertiesOfType(type).map(symbol => symbol.name),
            completions: languageService.getCompletionsAtPosition(index, text.indexOf("b.") + 2)?.entries.map(entry => entry.name),
        };
    };
    try {
        const first = api.createSnapshot({ openProjects: ["/app/tsconfig.json"] });
        const before = read(first);
        write(index, fixedIndex);
        const second = first.update({ openProjects: ["/app/tsconfig.json"], fileNotifications: { changed: [index] } });
        return { before, after: read(second), emit: read(second) && second.getConfiguredProject("/app/tsconfig.json")!.program.emitToString() };
    }
    finally {
        api.close();
    }
}

test("answers like the native server", { skip }, () => {
    const files = createVirtualFileSystem(project);
    const native = ask({ cwd: "/app", fs: files }, (path, text) => files.writeFile(path as never, text));
    const transport = wasmTransport();
    const wasm = ask({ transport }, (path, text) => transport.setFile(path, text));

    assert.deepEqual(wasm, native);
    assert.deepEqual(wasm.before.semantic.map(d => d.code), [2322, 2339]);
    assert.match(wasm.before.type, /^Box<\{ mode: "dev" \| "prod"; root: HTMLElement; \}>$/);
    assert.deepEqual(wasm.after.semantic.map(d => d.code), [2345]);
    assert.equal(wasm.after.type, "Box<number[]>");
});

test("runs synchronous callbacks and the requests they make", { skip }, () => {
    const files = createVirtualFileSystem(project);
    let nested = 0;
    const transport = new WasmTransport({ instance: instantiateWasmSync(module), cwd: "/app" });
    const readFile: FileSystemCallbacks["readFile"] = path => {
        assert.equal(transport.requestSync("echo", "nested"), "nested");
        nested++;
        return files.readFile(path);
    };
    const native = ask({ cwd: "/app", fs: files }, (path, text) => files.writeFile(path as never, text));
    files.writeFile(index as never, project[index]);
    assert.deepEqual(ask({ transport, fs: { ...files, readFile } }, (path, text) => files.writeFile(path as never, text)), native);
    assert.ok(nested > 0);
});

test("serves one session after another, and the asynchronous API", { skip }, async () => {
    const instance = instantiateWasmSync(module);
    const first = wasmTransport(instance);
    assert.throws(() => new WasmTransport({ instance }), /session already created/);
    const lone = 'const lone = "\uD800";';
    first.setFile("/app/lone.ts", lone);
    assert.equal(first.readFile("/app/lone.ts"), lone);
    first.close();

    const api = new AsyncAPI({ transport: wasmTransport(instance) });
    const snapshot = await api.createSnapshot({ openProjects: ["/app/tsconfig.json"] });
    const { program } = snapshot.getConfiguredProject("/app/tsconfig.json")!;
    assert.deepEqual((await program.getSemanticDiagnostics()).map(d => d.code), [2322, 2339]);
    assert.equal(await (async () => first.readFile("/app/lone.ts"))().catch(e => e.message), "The TypeScript WASM transport is closed");
    await api.close();
});

test("a failed callback or a trap ends the instance, not the module", { skip }, async () => {
    const failing = (readFile: FileSystemCallbacks["readFile"]) => {
        const instance = instantiateWasmSync(module);
        const transport = wasmTransport(instance);
        const api = new API({ transport, fs: { ...useOS, readFile } });
        return { instance, transport, open: () => api.createSnapshot({ openProjects: ["/app/tsconfig.json"] }) };
    };
    const thrown = failing(() => {
        throw new Error("disk on fire");
    });
    assert.throws(thrown.open, /disk on fire/);
    // Every later request rethrows, with the first error as its cause.
    assert.throws(() => thrown.transport.requestSync("ping", ""), (error: Error) => /unusable after an unhandled exception/.test(error.message) && /disk on fire/.test(String(error.cause)));
    assert.throws(() => new WasmTransport({ instance: thrown.instance }), /unusable after an unhandled exception/);

    const promised = failing((() => Promise.resolve("")) as never);
    assert.throws(promised.open, /Invalid result from filesystem callback 'readFile'|returned a promise/);

    // The module cannot give up a request halfway, so closing it there ends the instance too.
    const closed = failing(() => {
        closed.transport.close();
        return undefined;
    });
    assert.throws(closed.open, /The TypeScript WASM transport is closed/);
    assert.throws(() => new WasmTransport({ instance: closed.instance }), (error: Error) => /unusable after an unhandled exception/.test(error.message) && /transport is closed/.test(String(error.cause)));

    const overflow = wasmTransport(undefined, { ...project, [index]: `export const x = ${"(".repeat(200_000)}1${")".repeat(200_000)};` });
    assert.throws(() => new API({ transport: overflow }).createSnapshot({ openProjects: ["/app/tsconfig.json"] }).getConfiguredProject("/app/tsconfig.json")!.program.getSemanticDiagnostics());
    assert.throws(() => overflow.requestSync("ping", ""), /unusable after an unhandled exception/);

    assert.equal(wasmTransport().requestSync("ping", ""), '"pong"');
});
