// Linux only. Invoke from the example directory. The parent samples both process
// trees, including the mapper's Node workers and the TypeScript parser services.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import {
  existsSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { availableParallelism, cpus, release } from "node:os";
import { resolve } from "node:path";
import { generate } from "./fixture.mjs";
import { report } from "./report.mjs";

assert.equal(process.platform, "linux", "This sampler needs Linux /proc");
const read = (file) => readFileSync(file, "utf8");
const getconf = (key) => Number(execFileSync("getconf", [key]));
const pageBytes = getconf("PAGESIZE");
const tickMs = 1000 / getconf("CLK_TCK");
const intervalMs = 10;
const driver = process.argv[2] === "--driver";
const parser = process.argv[2] === "--parser";
const transport = parser || process.argv[2] === "--transport";
const [reps = transport ? "8" : "6", ...args] = process.argv.slice(driver || transport ? 3 : 2);
const runs = Number(reps);
const sizes = args.length ? args.map(Number) : [2, 100, 500];
assert(Number.isInteger(runs) && runs > 0);
assert(sizes.every((n) => Number.isInteger(n) && n >= 2 && n % 2 === 0));
const data = {
  node: process.version,
  linux: release(),
  cpu: cpus()[0].model,
  parallelism: availableParallelism(),
  runs,
  sizes,
  intervalMs,
  tickMs,
  ...(transport ? { experiment: parser ? "v2-parser" : "v2-transport" } : {}),
  packages: JSON.parse(read("package.json")).devDependencies,
  fixtures: {},
  samples: [],
};

async function measure(cwd, mode, size, warmup) {
  const shared = ["shared", "split", "overlap"].includes(mode) || driver;
  const env = {
    ...process.env,
    VUE_REQUIRE_PREPARED: shared ? "1" : "0",
    VUE_WAIT_PREPARED: mode === "overlap" ? "1" : "0",
    VUE_SPLIT_OUTPUT: "0",
  };
  delete env.TS_CONTENT_MAPPER_DEBUG;
  const before = new Set(readdirSync("/proc"));
  const sessions = new Map();
  const cpu = new Map();
  const peak = { build: 0, check: 0, total: 0 };
  let sampled = 0;
  function sample() {
    const rss = { build: 0, check: 0 };
    for (const pid of readdirSync("/proc")) {
      if (before.has(pid) || !/^\d+$/.test(pid)) continue;
      let stat;
      try {
        stat = read("/proc/" + pid + "/stat");
      } catch (e) {
        if (e.code === "ENOENT" || e.code === "ESRCH") continue;
        throw e;
      }
      // Skip "(comm)" including embedded spaces. Fields start at 3 (state).
      const fields = stat.slice(stat.lastIndexOf(")") + 2).split(" ");
      const phase = sessions.get(Number(fields[3]));
      if (!phase) continue;
      rss[phase] += Number(fields[21]) * pageBytes;
      cpu.set(pid, Number(fields[11]) + Number(fields[12]));
    }
    peak.build = Math.max(peak.build, rss.build);
    peak.check = Math.max(peak.check, rss.check);
    peak.total = Math.max(peak.total, rss.build + rss.check);
    sampled++;
  }
  let diagnostics;
  let parsed;
  const elapsed = {};
  async function phase(name, cmd) {
    const start = performance.now();
    const child = spawn(process.execPath, cmd, {
      cwd,
      env,
      detached: true,
      stdio: ["ignore", "pipe", "pipe"],
    });
    sessions.set(child.pid, name);
    let output = "";
    for (const stream of [child.stdout, child.stderr]) {
      stream.setEncoding("utf8");
      stream.on("data", (s) => {
        output += s;
      });
    }
    const [status] = await once(child, "close");
    elapsed[name] = performance.now() - start;
    assert.equal(status, 0, output.slice(0, 2000));
    if (transport) {
      const timing = /^VUE_TIMING (.+)$/m.exec(output);
      assert(timing, output.slice(-2000));
      Object.assign(elapsed, JSON.parse(timing[1]));
      if (warmup && mode.startsWith("oxc")) {
        const stats = /^VUE_OXC (.+)$/m.exec(output);
        assert(stats, "No Oxc parse counts");
        parsed = JSON.parse(stats[1]);
      }
    }
    if (warmup && (transport || name === "check")) {
      const lines = output.split(/\r?\n/);
      const count = lines.filter((l) => l.endsWith(".vue")).length;
      assert.equal(count, size, "tsrs must load all SFCs");
      assert(!lines.some((l) => /\.vue\.\d+\.ts$/.test(l)), "Unexpected supplemental TS");
      diagnostics = Object.fromEntries(
        lines
          .filter((l) =>
            /^(Files|Instantiations|Types|Check time|Content mapper request wait time):/.test(l),
          )
          .map((l) => l.split(/:\s+/)),
      );
    }
  }
  const build = () => phase("build", [resolve("bench/build.mjs"), mode, String(size)]);
  const check = () =>
    phase("check", [
      "node_modules/tsrs/bin/tsrs",
      "--runExternalCode",
      "--noEmit",
      "--pretty",
      "false",
      "-p",
      shared ? "tsconfig.json" : "tsconfig.stock.json",
      ...(warmup ? ["--listFiles", "--extendedDiagnostics"] : []),
    ]);
  const timer = setInterval(sample, intervalMs);
  const start = performance.now();
  try {
    if (transport) {
      await phase("build", [
        resolve("transport.mjs"),
        mode,
        String(size),
        ...(warmup ? ["--stats"] : []),
      ]);
    } else if (driver) {
      // Include the original driver's trace, assertions and retained build, as one process tree.
      await phase("build", [resolve("run.mjs"), "--split"]);
    } else if (mode === "parallel" || mode === "overlap") {
      const results = await Promise.allSettled([build(), check()]);
      for (const r of results) if (r.status === "rejected") throw r.reason;
    } else {
      await build();
      await check();
    }
    elapsed.total = performance.now() - start;
  } finally {
    clearInterval(timer);
  }
  assert(peak.build > 0 && (driver || transport || peak.check > 0));
  return {
    elapsedMs: driver ? { total: elapsed.total } : elapsed,
    peakBytes: driver || transport ? { total: peak.total } : peak,
    cpuMs: [...cpu.values()].reduce((a, b) => a + b, 0) * tickMs,
    sampled,
    diagnostics,
    parsed,
  };
}

// Rotate each mode through every position, then reverse the next block.
const modes = parser
  ? ["memory", "oxc", "stream", "oxc-stream"]
  : transport
    ? ["split", "memory", "overlap", "stream"]
    : ["serial", "split", "parallel", "shared", "overlap"];
const resultsPath = parser
  ? "bench-parser.json"
  : driver
    ? "bench-driver.json"
    : transport
      ? "bench-transport.json"
      : "bench-results.json";
function order(round) {
  if (driver) return ["driver"];
  if (!round) return modes;
  const shift = (round - 1) % modes.length;
  const rotated = modes.slice(shift).concat(modes.slice(0, shift));
  return Math.floor((round - 1) / modes.length) % 2 ? rotated.reverse() : rotated;
}
const mib = (n) => (n / 1048576).toFixed(1);
for (const size of sizes) {
  const dir = mkdtempSync(resolve(".case-bench-"));
  try {
    generate(dir, size);
    const bytes = (folder) =>
      readdirSync(resolve(dir, folder)).reduce(
        (n, f) => n + statSync(resolve(dir, folder, f)).size,
        0,
      );
    const meta = (data.fixtures[size] = { sourceBytes: bytes("src") });
    const expected = new Map();
    for (let round = 0; round <= runs; round++) {
      for (const mode of order(round)) {
        for (const name of ["dist", "prepared", "split-output"])
          rmSync(resolve(dir, name), { recursive: true, force: true });
        const m = await measure(dir, mode, size, round === 0);
        const dist = resolve(dir, "dist");
        const files = readdirSync(dist, { recursive: true })
          .filter((f) => statSync(resolve(dist, f)).isFile())
          .sort();
        if (!expected.size) {
          for (const ext of [".js", ".js.map", ".css", ".svg", ".html"])
            assert(files.some((f) => f.endsWith(ext)));
          for (const f of files) expected.set(f, readFileSync(resolve(dist, f)));
          meta.outputs = files;
        }
        assert.deepEqual(files, [...expected.keys()]);
        for (const f of files)
          assert(expected.get(f).equals(readFileSync(resolve(dist, f))), "Different output: " + f);
        if (parser && !round) {
          const { Files, Types, Instantiations } = m.diagnostics;
          assert(+Files && +Types && +Instantiations);
          const work = { Files, Types, Instantiations };
          meta.checker ??= work;
          assert.deepEqual(work, meta.checker);
        }
        if (parser || mode === "memory" || mode === "stream") {
          for (const name of ["prepared", "split-output", "baseline"])
            assert(!existsSync(resolve(dir, name)), "Unexpected intermediate directory: " + name);
          meta.snapshotBytes ??= {};
          meta.snapshotBytes[mode] = 0;
        } else if (transport || driver || mode === "shared" || mode === "split") {
          meta.snapshotBytes ??= {};
          meta.snapshotBytes[mode] = bytes(driver ? "split-output" : "prepared");
        }
        data.samples.push({ size, round, mode, ...m });
        writeFileSync(resultsPath, JSON.stringify(data, null, 2) + "\n");
        const { build, check, total } = m.elapsedMs;
        console.log(
          size,
          round || "warm",
          mode,
          Math.round(total) + "ms",
          driver ? "" : Math.round(build) + "/" + Math.round(check),
          mib(m.peakBytes.total) + "MiB",
          m.cpuMs + "ms CPU",
        );
      }
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

report(data);
