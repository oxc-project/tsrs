#!/usr/bin/env node
// Builds the Go oracle programs under tools/oracle/<name>/ against the pinned ts-ref checkout.
//
//   node tools/oracle/build.mjs [--rust] <name>...|all
//
// Go `internal` packages can only be imported from inside the ts-ref/tsc module, so each oracle is built as the
// package ts-ref/tsc/cmd/tsrs-oracle-<name>. That directory exists only in a `go build -overlay` file map pointing at
// the sources in this repository, which leaves ts-ref untouched. Generated inputs are regenerated first. Binaries go
// to target/oracle/<ts-ref commit>/tsrs-oracle-<name>, and their paths are printed on stdout, one per name.
// --rust also builds the Rust counterpart of oracles that have one.
//
// ts-ref's HEAD must be the commit pinned in Cargo.toml. TSRS_ORACLE_ANY_COMMIT=1 builds from another commit, for
// example while moving the pin; the binaries then go to that commit's directory.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { ROOT, args, isMain, main, pinnedCommit, requireValue, run } from "../lib/cli.mjs";

const SHARED = "tools/oracle/shared/oracleutil.go";
const GEN_AST = ["node", "tools/oracle/ast/gen-fields.ts"];

// Every oracle builds from the *.go files in its own directory plus `extra`. `generate` commands rewrite inputs
// first, and `rust` builds the Rust side of the comparison.
export const ORACLES = {
    ast: {
        extra: [SHARED],
        generate: [GEN_AST],
        rust: {
            argv: ["cargo", "build", "--release", "-q", "-p", "tsrs_parser", "--example", "ast_oracle"],
            env: { CARGO_TARGET_DIR: "target/parser-integrate" },
        },
    },
    binder: { extra: [SHARED] },
    format: {},
    lsproto: { generate: [["node", "tools/oracle/lsproto/gen_registry.mjs"]] },
    module: {},
    modulespecifiers: {},
    nilfields: { extra: [SHARED, "tools/oracle/ast/kinds_gen.go"], generate: [GEN_AST] },
    printer: {
        extra: [SHARED],
        rust: {
            argv: ["cargo", "build", "--release", "-q", "-p", "tsrs_printer", "--example", "printer_oracle"],
            env: { CARGO_TARGET_DIR: "target" },
        },
    },
    "project-types": {},
    scanner: {},
    unicodenorm: {},
};

const TSC = path.join(ROOT, "ts-ref/tsc");

function refCommit() {
    return run(["git", "-C", path.join(ROOT, "ts-ref"), "rev-parse", "HEAD"]).stdout.trim();
}

// The path build() writes the oracle to. It does not build or check anything.
export function oraclePath(name) {
    return path.join(ROOT, "target/oracle", refCommit().slice(0, 12), `tsrs-oracle-${name}`);
}

function checkPin() {
    const head = refCommit(),
        pin = pinnedCommit();
    if (head === pin || process.env.TSRS_ORACLE_ANY_COMMIT === "1") return;
    throw new Error(
        `ts-ref is at ${head}, but Cargo.toml pins ${pin}. Check out the pin (CONTRIBUTING.md#reference-compiler), ` +
            "or set TSRS_ORACLE_ANY_COMMIT=1 to build from this commit anyway.",
    );
}

function spawnChecked(argv, options = {}) {
    // Generators print progress on stdout, which belongs to the binary paths.
    run(argv, { cwd: ROOT, stdio: ["ignore", 2, 2], ...options });
}

function goBuild(name, work) {
    const own = fs
        .readdirSync(path.join(ROOT, "tools/oracle", name))
        .filter((f) => f.endsWith(".go") && !f.endsWith("_test.go"))
        .map((f) => path.join("tools/oracle", name, f));
    const sources = [...own, ...(ORACLES[name].extra ?? [])];
    const pkg = `cmd/tsrs-oracle-${name}`;
    const replace = {};
    // Go may see the module through a symlinked or a real path, so the overlay names both.
    for (const tsc of new Set([TSC, fs.realpathSync(TSC)]))
        for (const source of sources) {
            const target = path.join(tsc, pkg, path.basename(source));
            requireValue(!(target in replace), `${name}: two sources named ${path.basename(source)}`);
            replace[target] = path.join(ROOT, source);
        }
    const overlay = path.join(work, `${name}.json`);
    fs.writeFileSync(overlay, JSON.stringify({ Replace: replace }));
    const out = oraclePath(name);
    fs.mkdirSync(path.dirname(out), { recursive: true });
    spawnChecked(["go", "build", `-overlay=${overlay}`, "-o", out, `./${pkg}`], {
        cwd: TSC,
        env: { ...process.env, GOTOOLCHAIN: "auto", GOWORK: "off" },
    });
    return out;
}

export function build(names, { rust = false } = {}) {
    for (const name of names) requireValue(Object.hasOwn(ORACLES, name), `unknown oracle ${name}`);
    checkPin();
    const generators = new Map();
    for (const name of names)
        for (const argv of ORACLES[name].generate ?? []) generators.set(argv.join(" "), argv);
    for (const argv of generators.values()) spawnChecked(argv);
    const work = fs.mkdtempSync(path.join(os.tmpdir(), "tsrs-oracle-build-"));
    try {
        const outputs = names.map((name) => goBuild(name, work));
        if (rust)
            for (const name of names) {
                const r = ORACLES[name].rust;
                if (r) spawnChecked(r.argv, { env: { ...process.env, ...r.env } });
            }
        return outputs;
    } finally {
        fs.rmSync(work, { recursive: true, force: true });
    }
}

if (isMain(import.meta.url))
    main(() => {
        const a = args(`Build Go oracles. <${Object.keys(ORACLES).join("|")}|all>...`, { rust: false });
        requireValue(a._.length, "name at least one oracle, or all");
        const names = a._.includes("all") ? Object.keys(ORACLES) : [...new Set(a._)];
        for (const out of build(names, { rust: a.rust })) console.log(out);
    });
