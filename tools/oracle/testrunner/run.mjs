#!/usr/bin/env node
// Runs the test runner oracle (tsrs_oracle_test.go) inside ts-ref's internal/testrunner package and prints its JSON
// lines in test enumeration order.
//
//   node tools/oracle/testrunner/run.mjs names|diags [FILTER] [--out FILE] [--overlay JSON]
//
// FILTER is a Go regexp matched against test file base names. The oracle file is added to the package with
// `go test -overlay`, so ts-ref stays untouched. --overlay merges another overlay file's Replace map, for example to
// build the run against an instrumented copy of a Go source file (docs/DEBUGGING.md).
//
// Skip and failure messages exist only in the test output, so this script reads them from `go test -json` and fills
// them into the rows the Go test wrote: "skip" for a variant the harness skips, "error" for one it fails on.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import readline from "node:readline";
import { spawn } from "node:child_process";
import { ROOT, args, main, json, requireValue } from "../../lib/cli.mjs";

main(async () => {
    const a = args("Run the Go test runner oracle. <names|diags> [filter]", { out: null, overlay: null });
    const [mode, filter = ""] = a._;
    requireValue(mode === "names" || mode === "diags", "the first argument must be names or diags");
    const tsc = path.join(ROOT, "ts-ref/tsc");
    const work = fs.mkdtempSync(path.join(os.tmpdir(), "tsrs-oracle-testrunner-"));
    try {
        const source = path.join(ROOT, "tools/oracle/testrunner/tsrs_oracle_test.go");
        const replace = a.overlay ? { ...json(path.resolve(a.overlay)).Replace } : {};
        // Go may see the package through a symlinked or a real path, so the overlay names both.
        for (const dir of new Set([
            path.join(tsc, "internal/testrunner"),
            fs.realpathSync(path.join(tsc, "internal/testrunner")),
        ]))
            replace[path.join(dir, "tsrs_oracle_test.go")] = source;
        const overlay = path.join(work, "overlay.json"),
            out = path.join(work, "out.jsonl");
        fs.writeFileSync(overlay, JSON.stringify({ Replace: replace }));

        const messages = await goTest(tsc, overlay, {
            TSRS_ORACLE_MODE: mode,
            TSRS_ORACLE_OUT: out,
            TSRS_ORACLE_FILTER: filter,
        });
        requireValue(fs.existsSync(out), "the Go oracle test did not write its output (see the Go output above)");

        const sink = a.out ? fs.createWriteStream(a.out) : process.stdout;
        const counts = { rows: 0, skip: 0, error: 0 };
        const resolve = (row) => {
            if (!row.pending) return;
            const { test, outcome } = row.pending;
            requireValue(messages.has(test), `no go test output for ${test}`);
            const message = messages.get(test) || outcome;
            if (outcome === "error") row.error = message;
            else row.skip = outcome === "fatal" ? `fatal: ${message}` : message;
            counts[outcome === "error" ? "error" : "skip"]++;
            delete row.pending;
        };
        for await (const line of readline.createInterface({ input: fs.createReadStream(out), crlfDelay: Infinity })) {
            const row = JSON.parse(line);
            resolve(row);
            for (const variant of row.variants ?? []) resolve(variant);
            counts.rows++;
            if (!sink.write(JSON.stringify(row) + "\n")) await new Promise((r) => sink.once("drain", r));
        }
        if (a.out) await new Promise((r, j) => sink.end((e) => (e ? j(e) : r())));
        console.error(`${counts.rows} rows, ${counts.skip} skipped variants, ${counts.error} harness errors`);
    } finally {
        fs.rmSync(work, { recursive: true, force: true });
    }
});

// Runs the oracle test and returns the messages of every subtest that skipped or failed, keyed by full test name.
// The exit status is not checked: a variant the harness fails on fails the Go test, and is data here.
async function goTest(tsc, overlay, env) {
    const child = spawn(
        "go",
        [
            "test",
            "-json",
            "-count=1",
            "-timeout=0",
            `-overlay=${overlay}`,
            "-run=^TestTsrsOracle$",
            "./internal/testrunner/",
        ],
        {
            cwd: tsc,
            env: { ...process.env, GOTOOLCHAIN: "auto", GOWORK: "off", ...env },
            stdio: ["ignore", "pipe", "inherit"],
        },
    );
    const output = new Map(),
        messages = new Map();
    for await (const line of readline.createInterface({ input: child.stdout, crlfDelay: Infinity })) {
        let event;
        try {
            event = JSON.parse(line);
        } catch {
            // Build errors and other text go test prints outside test events.
            console.error(line);
            continue;
        }
        if (!event.Test) {
            if (event.Action === "output" || event.Action === "build-output") process.stderr.write(event.Output);
            continue;
        }
        if (event.Action === "output") {
            output.set(event.Test, (output.get(event.Test) ?? "") + event.Output);
            // Anything the code under test prints itself, such as an instrumented copy's debug output, is passed on.
            if (!/^(\s*(=== |--- )| {4})/.test(event.Output)) process.stderr.write(event.Output);
        } else if (event.Action === "skip" || event.Action === "fail") {
            messages.set(event.Test, message(output.get(event.Test) ?? ""));
            output.delete(event.Test);
        } else if (event.Action === "pass") output.delete(event.Test);
        if (event.Test === "TestTsrsOracle" && event.Action === "fail")
            process.stderr.write(messages.get(event.Test) + "\n");
    }
    await new Promise((r) => (child.exitCode === null ? child.once("close", r) : r()));
    return messages;
}

// Extracts what the test logged from its chatty output. Each message starts with four spaces and "file.go:LINE: ",
// and its further lines are indented by eight spaces.
function message(text) {
    const result = [];
    for (const line of text.split("\n")) {
        if (/^\s*(=== |--- )/.test(line) || !line.trim()) continue;
        const start = line.match(/^ {4}\S+\.go:\d+: (.*)$/);
        if (start) result.push(start[1]);
        else if (result.length) result[result.length - 1] += "\n" + line.replace(/^ {8}/, "");
    }
    return result.join("\n");
}
