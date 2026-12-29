// Run the same V2 compiler and checker for both transports. The coordinator
// and every child share a process session for the benchmark's /proc sampler.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { fileURLToPath } from "node:url";
import { getDefaultExePath } from "./node_modules/tsrs/dist/api/nodeProcess.js";

const [mode, ...args] = process.argv.slice(2);
const oxc = mode === "oxc" || mode === "oxc-stream";
assert(oxc || ["split", "memory", "overlap", "stream"].includes(mode));
const memory = oxc || mode === "memory" || mode === "stream";
const overlap = mode === "overlap" || mode === "stream" || mode === "oxc-stream";
const count = args.find((arg) => !arg.startsWith("--"));
const env = {
  ...process.env,
  VUE_REQUIRE_PREPARED: "1",
  VUE_WAIT_PREPARED: !memory && overlap ? "1" : "0",
  VUE_SPLIT_OUTPUT: "0",
  VUE_PIPE: memory ? "1" : "0",
  VUE_SINGLE_MAPPER: "1",
  VUE_MAPPER_PARSER: oxc ? "oxc" : "tsrs",
  VUE_PARSER_STATS: args.includes("--stats") ? "1" : "0",
  VUE_CHECK_ONLY: args.includes("--check") ? "1" : "0",
};
const times = {};
function launch(name, bin, argv) {
  const start = performance.now();
  const child = spawn(bin, argv, {
    env,
    stdio: ["ignore", "inherit", "inherit", memory ? "pipe" : "ignore"],
  });
  const done = once(child, "close").then(([code]) => {
    times[name] = performance.now() - start;
    if (code !== 0) process.exitCode = code ?? 1;
    return code === 0;
  });
  const pipe = child.stdio[3];
  // The other process may fail before consuming the entire input.
  pipe?.on("error", (err) => {
    if (err.code !== "EPIPE" && err.code !== "ECONNRESET") throw err;
  });
  return { pipe, done };
}

// The npm CLI wrapper closes extra descriptors. Launch the very same native
// executable directly so that the mapper inherits fd 3 through tsrs.
const exe = getDefaultExePath();
const check = () =>
  launch("check", exe, [
    "--runExternalCode",
    "--noEmit",
    "--pretty",
    "false",
    "-p",
    "tsconfig.json",
    ...(args.includes("--stats") ? ["--listFiles", "--extendedDiagnostics"] : []),
  ]);

const build = launch("build", process.execPath, [
  fileURLToPath(new URL("./bench/build.mjs", import.meta.url)),
  overlap ? "overlap" : "split",
  ...(count ? [count] : []),
]);
if (overlap) {
  const checker = check();
  if (memory) {
    build.pipe.pipe(checker.pipe);
    // Drain any remaining producer output if the checker exits early.
    checker.pipe.on("close", () => build.pipe.resume());
  }
  await Promise.all([build.done, checker.done]);
} else {
  // Preserve serial scheduling: Vite must exit before tsrs starts. The
  // coordinator's buffered bytes count towards both wall time and peak RSS.
  const chunks = [];
  build.pipe?.on("data", (chunk) => chunks.push(chunk));
  if (await build.done) {
    const checker = check();
    if (memory) {
      for (const chunk of chunks) checker.pipe.write(chunk);
      checker.pipe.end();
      chunks.length = 0;
    }
    await checker.done;
  }
}
if (count) console.log("VUE_TIMING " + JSON.stringify(times));
