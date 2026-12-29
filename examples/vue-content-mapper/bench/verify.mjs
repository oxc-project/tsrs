import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync } from "node:fs";
import { resolve } from "node:path";
import { createContentMapper } from "@vue/content-mapper/mapper.js";
import { generate } from "./fixture.mjs";

// Capture what the checker actually received. The timed runs disable this trace.
function readResponses(dir, size, mode) {
  const check = spawnSync(process.execPath, [resolve("transport.mjs"), mode, "--check"], {
    cwd: dir,
    env: { ...process.env, TS_CONTENT_MAPPER_DEBUG: "1" },
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
    timeout: 120000,
  });
  if (check.error) throw check.error;
  assert.equal(check.status, 0, check.stdout + check.stderr.slice(-2000));
  for (const name of ["dist", "prepared", "split-output", "baseline"])
    assert(!existsSync(resolve(dir, name)), "Unexpected output directory: " + name);
  const requests = new Map();
  const responses = new Map();
  for (const line of check.stderr.split(/\r?\n/)) {
    const match = /^\[content mapper: local-vue-bridge\] (?:send|receive): (.*)$/.exec(line);
    if (!match) continue;
    const { id, method, params, result } = JSON.parse(match[1]);
    if (method === "transform") requests.set(id, params.fileName);
    if (result && requests.has(id)) {
      responses.set(requests.get(id), result);
      requests.delete(id);
    }
  }
  assert.equal(requests.size, 0);
  assert.equal(responses.size, size);
  return responses;
}

// Compare both intermediate outputs before any erasure or minification. An
// independent stock transform belongs here, outside the timed pipelines.
export function verifyOutputs(dir, size, responses) {
  const read = (path) => readFileSync(path, "utf8");
  const files = readdirSync(resolve(dir, "src")).filter((f) => f.endsWith(".vue"));
  assert.equal(files.length, size);
  const oracle = createContentMapper({ name: "stock" });
  const projectHandle = "split-reference";
  oracle.openProject({
    projectHandle,
    configFileName: resolve(dir, "tsconfig.stock.json"),
    compilerOptions: {},
  });
  try {
    for (const file of files) {
      const fileName = resolve(dir, "src", file);
      const reference = oracle.transform({ fileName, content: read(fileName), projectHandle });
      const expected = JSON.parse(JSON.stringify(reference));
      if (responses) {
        assert.deepEqual(responses.get(fileName), expected, file + " in-memory check");
        continue;
      }
      const base = resolve(dir, "split-output", file);
      const runtime = read(base + ".runtime.ts");
      const check = read(base + ".ts");
      const { metadata } = JSON.parse(read(base + ".json"));
      assert.equal(runtime, read(resolve(dir, "baseline", file + ".ts")), file + " runtime");
      // Compare the wire representation, including position maps and diagnostic directives.
      assert.deepEqual({ ...metadata, text: check }, expected, file + " check");
    }
  } finally {
    oracle.closeProject(projectHandle);
  }
  console.log(
    (responses ? "PASS: in-memory " : "PASS: runtime TS, ") +
      "check TS, mappings and diagnostic directives match stock for " +
      size +
      " files",
  );
}

if (import.meta.main) {
  const oxc = process.argv[2] === "--oxc";
  const memory = oxc || process.argv[2] === "--memory";
  const size = Number(process.argv[memory ? 3 : 2] ?? 2);
  assert(Number.isInteger(size) && size >= 2 && size % 2 === 0);
  const root = mkdtempSync(resolve(".case-verify-"));
  try {
    generate(root, size);
    if (memory) {
      for (const mode of oxc ? ["oxc", "oxc-stream"] : ["memory", "stream"]) {
        console.log("Verifying " + mode);
        verifyOutputs(root, size, readResponses(root, size, mode));
      }
    } else {
      for (const flag of ["--stock", "--split"]) {
        execFileSync(process.execPath, [resolve("run.mjs"), flag], {
          cwd: root,
          stdio: ["ignore", "ignore", "inherit"],
        });
      }
      verifyOutputs(root, size);
    }
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}
