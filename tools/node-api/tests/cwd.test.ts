// The server's working directory and the shape of an unresolved resolveModuleName answer.
// Go's runAPI (cmd/tsc/api.go) passes `tspath.ToRootedDirectoryPath(flags.cwd, system.cwd)`: a trailing separator is
// dropped and a relative --cwd is resolved against the server's process directory. The client forwards `cwd`
// verbatim (getAPIProcessArgs in src/api/options.ts), so `new API({ cwd: "." })` sends a relative one; this harness's
// own `cwd` ends with a separator. ResolveModuleNameResult.resolvedModule is `omitempty` (internal/api/proto.go), so
// an unresolved name answers `{}`; upstream's test of that case uses loose equality, which accepts `null` too.
// Golden values replace this run's directories with <PROCESS_DIR> (the test process's directory, which the server
// inherits) and <TREE> (the harness work tree), so one recording serves every work tree.

import { API as AsyncAPI } from "@typescript/typescript/async";
import { API } from "@typescript/typescript/sync";
import { describe, test } from "node:test";
import { createVirtualFileSystem } from "../testUtils.ts";
import { cwd, golden } from "./utils.ts";

const g = golden("cwd");
const files = { "/tsconfig.json": "{}", "/src/a.ts": "export const a = 1;" };
const slashes = (p: string) => p.replaceAll("\\", "/");
const tree = slashes(cwd).replace(/\/$/, "");
const processDir = slashes(process.cwd());
// processDir is inside tree, so it is replaced first.
const placeholders = (value: unknown) => JSON.parse(JSON.stringify(value ?? null).replaceAll(processDir, "<PROCESS_DIR>").replaceAll(tree, "<TREE>"));

describe("parity: --cwd normalization and resolveModuleName answers", () => {
    test("a --cwd with a trailing separator", async () => {
        {
            using api = new API({ cwd, fs: createVirtualFileSystem(files) });
            api.createModuleResolver({});
            g.check("trailingSlash.sync.currentDirectory", placeholders(api.getCurrentDirectory()));
        }
        const api = new AsyncAPI({ cwd, fs: createVirtualFileSystem(files) });
        try {
            await api.createModuleResolver({});
            g.check("trailingSlash.async.currentDirectory", placeholders(api.getCurrentDirectory()));
        }
        finally {
            await api.close();
        }
    });

    test("resolveModuleName answers for an unresolved and a resolved name", async () => {
        {
            using api = new API({ cwd, fs: createVirtualFileSystem(files) });
            const resolver = api.createModuleResolver({});
            g.check("unresolved.sync", resolver.resolveModuleName("./missing", "/src", /*resolutionMode*/ undefined));
            g.check("resolved.sync", resolver.resolveModuleName("./a", "/src", /*resolutionMode*/ undefined));
        }
        const api = new AsyncAPI({ cwd, fs: createVirtualFileSystem(files) });
        try {
            const resolver = await api.createModuleResolver({});
            g.check("unresolved.async", await resolver.resolveModuleName("./missing", "/src", /*resolutionMode*/ undefined));
        }
        finally {
            await api.close();
        }
    });

    for (const relative of [".", "test/.."]) {
        test(`a relative --cwd ${JSON.stringify(relative)} resolves against the server's process directory`, () => {
            using api = new API({ cwd: relative });
            const resolver = api.createModuleResolver({});
            g.check(`relative[${relative}].currentDirectory`, placeholders(api.getCurrentDirectory()));
            // A relative containing directory resolves against the server's cwd.
            g.check(`relative[${relative}].resolve`, placeholders(resolver.resolveModuleName("./src/api/sync/api", ".", /*resolutionMode*/ undefined)));
        });
    }
});
