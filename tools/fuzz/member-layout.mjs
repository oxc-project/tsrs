#!/usr/bin/env node
// Differential fuzzing of member layouts: generates small programs of interfaces and classes whose bases are mapped
// types (alone or leading an intersection with type literals and other types), with index signatures, computed names
// and enum initializers that read those bases back while their keys are still being resolved, and compares two tsrs
// binaries (a base build is the oracle) in default and --fast mode, single-threaded and with two checkers, and with
// the files in two orders. Each difference is reduced line by line to a small case under --out.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { ROOT, args, write, random, runAsync, requireValue, mapLimit, main } from "../lib/cli.mjs";
import { unified } from "../lib/diff.mjs";

// Literal type arguments, repeated so that two references often instantiate the same type.
const LITS = ['"a"', '"a"', '"b"', '"b"', '"c"', "1", "number", "string"];
const PROPS = [".foo", ".bar", ".x", ".y", ".u", ".own", ".g", "[0]", '["foo"]', ".m", ".toBe", ".not"];

function generate(rng) {
    const pick = rng.choice,
        chance = (p) => rng() < p,
        lit = () => pick(LITS),
        text = (m) => (typeof m === "function" ? m() : m),
        members = (pool, min, max) => rng.sample(pool, rng.int(min, Math.min(max, pool.length))).map(text);
    const keys = [],
        lits = [],
        bases = [],
        boxes = [],
        decls = [],
        uses = [];
    let wrap = null,
        cls = null,
        symbols = 0;
    for (let i = rng.int(1, 2); i > 0; i--)
        keys.push({
            name: `K${keys.length}`,
            kind: pick([
                "interface",
                "interface",
                "literal",
                "literal",
                "extends",
                "enum",
                "class",
                "generic",
                "alias",
                "tuple",
            ]),
        });
    for (let i = rng.int(0, 2); i > 0; i--) lits.push({ name: `L${lits.length}` });
    for (let i = rng.int(1, 2); i > 0; i--)
        bases.push({ name: `B${bases.length}`, two: chance(0.35), key: pick(keys) });
    for (let i = rng.int(1, 3); i > 0; i--) boxes.push({ name: `X${boxes.length}`, base: pick(bases) });
    if (chance(0.4)) wrap = { name: "W0", base: pick(bases) };
    if (chance(0.3)) cls = { name: "C0", base: pick(bases) };
    const keyType = (k) =>
        k.kind === "enum" ? `typeof ${k.name}` : k.kind === "generic" ? `${k.name}<${lit()}>` : k.name;
    const baseRef = (b, t) =>
        b.two ? `${b.name}<${keyType(chance(0.8) ? b.key : pick(keys))}, ${t}>` : `${b.name}<${t}>`;
    // A type that reads a base, box or type literal back: in an index signature, member or initializer of a key
    // source or type literal, it is evaluated while that declaration's members are being resolved.
    const backRef = () => {
        const options = [
            () => `${pick(boxes).name}<${lit()}>["foo"]`,
            () => `${baseRef(pick(bases), lit())}["foo"]`,
            () => `${baseRef(pick(bases), lit())}["x"]`,
            () => `keyof ${baseRef(pick(bases), lit())}`,
            () => `keyof ${pick(boxes).name}<${lit()}>`,
            () => `${pick(boxes).name}<${lit()}>`,
            () => "string",
        ];
        if (lits.length) options.push(() => `${pick(lits).name}<${lit()}, ${lit()}>["x"]`);
        if (wrap) options.push(() => `${wrap.name}<${lit()}>["foo"]`);
        if (cls) options.push(() => `${cls.name}<${lit()}>["foo"]`);
        return pick(options)();
    };
    const keyMembers = (kind) => {
        const pool = [
            "foo: string;",
            "bar?: number;",
            "readonly baz: boolean;",
            'x: "x";',
            "m(): void;",
            '0: "zero";',
            () => `[n: number]: ${backRef()};`,
            () => `y: ${backRef()};`,
            () => {
                const s = `k${symbols++}`;
                decls.push({ text: [`declare const ${s}: ${backRef()} extends never ? "y" : "y";`] });
                return `[${s}]: number;`;
            },
            () => {
                const s = `us${symbols++}`;
                decls.push({ text: [`declare const ${s}: unique symbol;`] });
                return `[${s}]: ${backRef()};`;
            },
        ];
        if (kind !== "class") pool.push(() => `[n: boolean]: ${backRef()};`);
        if (kind !== "literal") pool.push(() => `[k: string]: ${backRef()};`);
        if (kind === "class")
            pool.push("private p: number;", "protected q: string;", "static s: number;", "get gg(): number;");
        return members(pool, 1, 4).map((m) => "    " + m);
    };
    for (const k of keys) {
        switch (k.kind) {
            case "interface":
                decls.push({ text: [`interface ${k.name} {`, ...keyMembers(k.kind), "}"] });
                // A second declaration merged into the first, possibly in another file.
                if (chance(0.25)) decls.push({ text: [`interface ${k.name} {`, ...keyMembers(k.kind), "}"] });
                break;
            case "literal":
                decls.push({ text: [`type ${k.name} = {`, ...keyMembers(k.kind), "};"] });
                break;
            case "extends":
                decls.push({ text: [`interface P${k.name} {`, ...keyMembers("interface"), "}"] });
                decls.push({ text: [`interface ${k.name} extends P${k.name} {`, ...keyMembers("interface"), "}"] });
                break;
            case "generic":
                decls.push({ text: [`interface ${k.name}<G> {`, "    g: G;", ...keyMembers("interface"), "}"] });
                break;
            case "class":
                decls.push({ text: [`declare class ${k.name} {`, ...keyMembers(k.kind), "}"] });
                break;
            case "tuple":
                decls.push({ text: [`type ${k.name} = ${pick(["[string, number]", "string[]", `[${backRef()}]`])};`] });
                break;
            case "alias": {
                const other = pick([
                    "{ foo: string; bar: number }",
                    `Pick<{ foo: string; bar?: number; x: ${backRef()} }, "foo" | "x">`,
                    `{ [P in "foo" | "bar"]: ${backRef()} }`,
                    `Readonly<{ foo: string; y: ${backRef()} }>`,
                    `Record<"foo" | "x", ${backRef()}>`,
                ]);
                decls.push({ text: [`type ${k.name} = ${other};`] });
                break;
            }
            case "enum": {
                const z = `z${symbols++}`;
                decls.push({ text: [`declare const ${z}: ${pick(boxes).name}<${lit()}>;`] });
                decls.push({
                    text: [`enum ${k.name} {`, `    A = ${z}.${pick(["A", "foo", "x"])}.length,`, "    B = 2,", "}"],
                });
                break;
            }
        }
    }
    for (const l of lits) {
        const pool = [
            () => `[n: boolean]: ${backRef()};`,
            () => `[n: number]: ${backRef()};`,
            "x: T;",
            "y: U;",
            "y?: U;",
            "(u: U): void;",
            "new (): T;",
            "<V>(v: V): T;",
            () => `z: ${backRef()};`,
        ];
        decls.push({ text: [`type ${l.name}<T, U> = {`, ...members(pool, 1, 4).map((m) => "    " + m), "};"] });
    }
    for (const b of bases) {
        const src = b.two ? "O" : keyType(b.key);
        const template = text(
            pick([
                "T",
                `${src}[K]`,
                `T | ${src}[K]`,
                `${src}[K] extends string ? T : ${src}[K]`,
                () => `${pick(boxes).name}<T>`,
                () => backRef(),
                () => (b.two ? `${b.name}<${src}[K], T>` : `${b.name}<${src}[K]>`),
            ]),
        );
        const mod = pick(["", "", "readonly ", "-readonly ", "+readonly "]),
            opt = pick(["", "", "?", "-?"]),
            as = chance(0.07) ? " as K" : "";
        const mapped = `{ ${mod}[K in keyof ${src}${as}]${opt}: ${template} }`;
        const pool = [
            () => `((type: string) => ${pick(boxes).name}<T>)`,
            "{ extra: T }",
            "{ (n: number): T }",
            "M0<T>",
            () => keyType(pick(keys)),
            () => `{ [P in keyof ${keyType(pick(keys))}]?: number }`,
        ];
        for (const l of lits)
            pool.push(
                `${l.name}<T, 1>`,
                () => `${l.name}<${lit()}, T>`,
                `${l.name}<T, T>`,
                () => `${l.name}<${lit()}, ${lit()}>`,
            );
        if (bases.indexOf(b) > 0) pool.push(() => baseRef(bases[0], "T"));
        const parts = [mapped, ...(chance(0.75) ? members(pool, 1, 3) : [])];
        if (parts.length > 1 && chance(0.1)) parts.push(parts.shift());
        decls.push({ text: [`type ${b.name}<${b.two ? "O, " : ""}T> = ${parts.join(" & ")};`] });
    }
    decls.push({ text: ["interface M0<T> { toBe(e: T): void; mm: T }"] });
    for (const x of boxes) {
        const b = x.base,
            i = boxes.indexOf(x);
        const shape = pick(["plain", "plain", "fixed", "members", "matchers", "pair", "box", "signatures"]);
        if (shape === "fixed") decls.push({ text: [`interface ${x.name}<U> extends ${baseRef(b, lit())} { u: U }`] });
        else if (shape === "members")
            decls.push({
                text: [`interface ${x.name}<T> extends ${baseRef(b, "T")} {`, "    own: T;", '    k: this["x"];', "}"],
            });
        else if (shape === "matchers")
            decls.push({
                text: [
                    `interface ${x.name}<T = any> extends ${baseRef(b, "T")}, M0<T> {`,
                    `    not: ${x.name}<T>;`,
                    "}",
                ],
            });
        else if (shape === "pair" && bases.length > 1)
            decls.push({
                text: [`interface ${x.name}<T> extends ${baseRef(bases[0], "T")}, ${baseRef(bases[1], lit())} {}`],
            });
        else if (shape === "signatures")
            decls.push({
                text: [
                    `interface ${x.name}<T> extends ${baseRef(b, "T")} {`,
                    "    (t: T): T;",
                    `    [k: ${pick(["string", "number"])}]: any;`,
                    "}",
                ],
            });
        else if (shape === "box" && i > 0)
            decls.push({ text: [`interface ${x.name}<T> extends ${boxes[0].name}<T>, ${baseRef(b, "T")} { own: T }`] });
        else decls.push({ text: [`interface ${x.name}<T> extends ${baseRef(b, "T")} {}`] });
    }
    if (wrap || chance(0.3)) {
        decls.push({
            text: [
                "function wrap<B extends object>(C: new () => B) {",
                "    class Box extends C {}",
                "    return new Box();",
                "}",
            ],
        });
        decls.push({ text: ["type Ret<F> = F extends (...a: any[]) => infer R ? R : never;"] });
        decls.push({ text: ["type BoxOf<B extends object> = Ret<typeof wrap<B>>;"] });
        if (wrap) decls.push({ text: [`type ${wrap.name}<T> = BoxOf<${baseRef(wrap.base, "T")}>;`] });
        for (let i = rng.int(0, 2); i > 0; i--) {
            const n = `w${uses.length}`;
            uses.push({
                text: [
                    `const ${n} = wrap(null! as new () => ${baseRef(pick(bases), lit())});`,
                    `const ${n}c: ${lit()} = ${n}${pick(PROPS)};`,
                ],
            });
        }
    }
    if (cls) {
        decls.push({ text: [`declare const Ctor${cls.name}: new <T>() => ${baseRef(cls.base, "T")};`] });
        decls.push({ text: [`class ${cls.name}<T> extends Ctor${cls.name}<T> {`, "    own!: T;", "}"] });
    }
    const someType = () => {
        const options = [
            () => `${pick(boxes).name}<${lit()}>`,
            () => `${pick(boxes).name}<${lit()}>`,
            () => baseRef(pick(bases), lit()),
            () => keyType(pick(keys)),
        ];
        if (wrap) options.push(() => `${wrap.name}<${lit()}>`);
        if (cls) options.push(() => `${cls.name}<${lit()}>`);
        if (lits.length) options.push(() => `${pick(lits).name}<${lit()}, ${lit()}>`);
        return pick(options)();
    };
    for (let i = rng.int(3, 10); i > 0; i--) {
        const n = `v${uses.length}`;
        const box = pick(boxes).name;
        const use = pick([
            () => [`declare const ${n}: ${someType()};`],
            () => [`declare const ${n}: ${someType()};`, `${n}${pick(PROPS)};`],
            () => [`declare const ${n}: ${someType()};`, `const ${n}c: ${lit()} = ${n}${pick(PROPS)};`],
            () => [`const ${n}: keyof ${someType()} = ${pick(['"foo"', '"x"', "0", '"nope"'])};`],
            () => [`const ${n}: 1 = null! as keyof ${someType()};`],
            () => [`const ${n}: never = null! as ${someType()};`],
            () => [`const ${n}: ${someType()} = null! as ${someType()};`],
            () => [`const ${n}: ${box}<${lit()}> = null! as ${box}<${lit()}>;`],
            () => [`type Q${n} = ${someType()}["foo"];`, `const ${n}: 1 = null! as Q${n};`],
            () => [`declare const ${n}: ${someType()};`, `${n}("type");`],
            () => [`declare const ${n}: ${someType()};`, `for (const k in ${n}) {`, "    const s: number = k;", "}"],
            () => [`function ${n}<P extends ${someType()}>(p: P) {`, `    p${pick(PROPS)};`, "}"],
            () => [
                `type A${n}<T> = ${box}<T>;`,
                `declare const ${n}: A${n}<${lit()}>;`,
                `const ${n}c: ${lit()} = ${n}${pick(PROPS)};`,
            ],
            () => [`function ${n}<T>(p: ${box}<T>) {`, `    const s: string = p${pick(PROPS)};`, "    return p;", "}"],
        ]);
        uses.push({ text: use() });
    }
    // Declarations in a random order (the order types are checked in), with the uses spread between them.
    const statements = rng.shuffle(decls);
    for (const u of uses) statements.splice(rng.int(0, statements.length), 0, u);
    const nFiles = rng.int(1, 3);
    const lines = [];
    for (const s of statements) {
        const file = rng.int(0, nFiles - 1);
        for (const t of s.text) lines.push({ file, text: t });
    }
    return { nFiles, lines };
}

function writeProgram(dir, program) {
    fs.mkdirSync(dir, { recursive: true });
    const names = [];
    for (let f = 0; f < program.nFiles; f++) {
        const name = `f${f}.ts`;
        names.push(name);
        write(
            path.join(dir, name),
            program.lines
                .filter((l) => l.file === f)
                .map((l) => l.text)
                .join("\n") + "\n",
        );
    }
    const options = { strict: true, noEmit: true, target: "es2015", lib: ["es5"], types: [] };
    write(path.join(dir, "forward.json"), JSON.stringify({ compilerOptions: options, files: names }) + "\n");
    write(
        path.join(dir, "reverse.json"),
        JSON.stringify({ compilerOptions: options, files: [...names].reverse() }) + "\n",
    );
}

const CONFIGS = [];
for (const fast of [false, true])
    for (const threads of ["single", "two"])
        for (const order of ["forward", "reverse"]) CONFIGS.push({ fast, threads, order });
const label = (c) =>
    `${c.order}${c.fast ? " --fast" : ""} ${c.threads === "single" ? "--singleThreaded" : "--checkers 2"}`;

async function runConfig(bin, dir, c, counts) {
    const argv = [bin, "-p", `${c.order}.json`, "--pretty", "false"];
    argv.push(...(c.threads === "single" ? ["--singleThreaded"] : ["--checkers", "2"]));
    if (c.fast) argv.push("--fast");
    if (counts) argv.push("--extendedDiagnostics");
    const r = await runAsync(argv, { cwd: dir, check: false, timeout: 60 });
    // A panic message names the thread's id.
    let out = (r.stdout + r.stderr).replace(/^(thread '[^']*') \(\d+\)/gm, "$1");
    let stats = "";
    if (counts) {
        const at = out.search(/^Files:\s/m);
        if (at >= 0) {
            stats = (out.slice(at).match(/^(Types|Instantiations):.*$/gm) ?? []).join("; ");
            const tail = out
                .slice(at)
                .split("\n")
                .filter((l) => !/^[A-Za-z][\w :()/+.-]*:\s+[\d.]+[a-zA-Z]*$/.test(l) && !/^\s*$/.test(l));
            out = out.slice(0, at) + tail.join("\n");
        }
    }
    return { out: `${out}\n[exit ${r.code}]`, stats };
}

// Whether the two binaries differ on the program in `dir` under config `c`: "output", "counts" (single-threaded type or
// instantiation counts) or "". With several checkers, --fast output can vary from run to run on the base build too, so
// the new build's output passes when the base build prints it within `retries` more runs.
async function compare(a, dir, c, retries = a.retries) {
    const counts = a.counts && c.threads === "single";
    const [x, y] = await Promise.all([runConfig(a.base, dir, c, counts), runConfig(a.new, dir, c, counts)]);
    if (x.out !== y.out) {
        if (c.threads !== "single")
            for (let i = 0; i < retries; i++)
                if ((await runConfig(a.base, dir, c, false)).out === y.out) return { kind: "", varies: true };
        return { kind: "output", x, y };
    }
    if (x.stats !== y.stats) return { kind: "counts", x, y };
    return { kind: "" };
}

// Removes lines (in halves, then quarters, ... then one by one) while the difference of the same kind remains.
async function minimize(a, program, c, kind, work) {
    let lines = program.lines;
    let tries = 0;
    const still = async (candidate) => {
        const dir = path.join(work, `m${tries++}`);
        writeProgram(dir, { ...program, lines: candidate });
        const r = await compare(a, dir, c);
        fs.rmSync(dir, { recursive: true, force: true });
        return r.kind === kind;
    };
    for (let chunk = Math.max(1, lines.length >> 1); ; chunk = Math.max(1, chunk >> 1)) {
        let changed = false;
        for (let i = 0; i < lines.length; ) {
            const candidate = [...lines.slice(0, i), ...lines.slice(i + chunk)];
            if (candidate.length && (await still(candidate))) {
                lines = candidate;
                changed = true;
            } else i += chunk;
        }
        if (chunk === 1 && !changed) break;
    }
    // Then one file if the difference does not need several.
    if (program.nFiles > 1) {
        const one = lines.map((l) => ({ ...l, file: 0 }));
        if (await still(one)) return { nFiles: 1, lines: one };
    }
    return { ...program, lines };
}

main(async () => {
    const a = args("Differential fuzzing of interface member layouts over mapped-type bases (two tsrs binaries).", {
        base: null,
        new: null,
        count: 1000,
        seed: Math.floor(Date.now() / 1000),
        jobs: os.availableParallelism(),
        out: path.join(ROOT, "target/fuzz-member-layout"),
        counts: true,
        minimize: true,
        retries: 12,
    });
    for (const k of ["base", "new"]) requireValue(a[k] && fs.existsSync(a[k]), `--${k} <tsrs binary> is required`);
    a.base = path.resolve(a.base);
    a.new = path.resolve(a.new);
    fs.mkdirSync(a.out, { recursive: true });
    const work = fs.mkdtempSync(path.join(os.tmpdir(), "tsrs-fuzz-layout-"));
    const findings = { output: 0, counts: 0 };
    let done = 0;
    const varies = {};
    try {
        await mapLimit(
            Array.from({ length: a.count }, (_, i) => i),
            Math.max(1, Math.floor(a.jobs / 2)),
            async (i) => {
                const seed = (Number(a.seed) + i * 0x9e3779b1) >>> 0;
                const program = generate(random(seed));
                const dir = path.join(work, `p${i}`);
                writeProgram(dir, program);
                let found = null;
                for (const c of CONFIGS) {
                    let r = await compare(a, dir, c);
                    // Confirm a multi-checker difference with many more runs of the base build, some of whose outputs
                    // show once in a few hundred runs.
                    if (r.kind === "output" && c.threads !== "single") r = await compare(a, dir, c, 40 * a.retries);
                    if (r.varies) varies[label(c)] = (varies[label(c)] ?? 0) + 1;
                    if (r.kind === "output" || (r.kind === "counts" && !found)) found = { c, ...r };
                    if (r.kind === "output") break;
                }
                if (found) {
                    findings[found.kind]++;
                    const dest = path.join(a.out, `${found.kind}-${seed}`);
                    writeProgram(path.join(dest, "original"), program);
                    let small = program;
                    if (a.minimize) small = await minimize(a, program, found.c, found.kind, path.join(work, `min${i}`));
                    writeProgram(path.join(dest, "min"), small);
                    const r = await compare(a, path.join(dest, "min"), found.c);
                    write(
                        path.join(dest, "diff.txt"),
                        `${label(found.c)}\n` +
                            unified(r.x?.out + "\n" + r.x?.stats, r.y?.out + "\n" + r.y?.stats, "base", "new"),
                    );
                    console.log(`  ${found.kind} (${label(found.c)}): ${dest}`);
                }
                fs.rmSync(dir, { recursive: true, force: true });
                if (++done % 500 === 0)
                    console.log(
                        `${done}/${a.count} programs, ${findings.output} output and ${findings.counts} count differences`,
                    );
            },
        );
    } finally {
        fs.rmSync(work, { recursive: true, force: true });
    }
    console.log(
        `member-layout fuzz: ${done} programs x ${CONFIGS.length} configurations, ${findings.output} output differences, ${findings.counts} count differences (seed ${a.seed})`,
    );
    console.log(`outputs that vary from run to run on the base build too: ${JSON.stringify(varies)}`);
    process.exitCode = findings.output || findings.counts ? 1 : 0;
});
