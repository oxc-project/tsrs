import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, readdirSync, rmSync } from "node:fs";
import { resolve } from "node:path";
import { createContentMapper } from "@vue/content-mapper/mapper.js";
import { generate } from "./fixture.mjs";

// Compare both intermediate outputs before any erasure or minification. An
// independent stock transform belongs here, outside the timed pipelines.
export function verifyOutputs(dir, size) {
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
      const base = resolve(dir, "split-output", file);
      const runtime = read(base + ".runtime.ts");
      const check = read(base + ".ts");
      const { metadata } = JSON.parse(read(base + ".json"));
      const reference = oracle.transform({ fileName, content: read(fileName), projectHandle });
      assert.equal(runtime, read(resolve(dir, "baseline", file + ".ts")), file + " runtime");
      // Compare the wire representation, including position maps and diagnostic directives.
      assert.deepEqual(
        { ...metadata, text: check },
        JSON.parse(JSON.stringify(reference)),
        file + " check",
      );
    }
  } finally {
    oracle.closeProject(projectHandle);
  }
  console.log(
    "PASS: runtime TS, check TS, mappings and diagnostic directives match stock for " +
      size +
      " files",
  );
}

if (import.meta.main) {
  const size = Number(process.argv[2] ?? 2);
  assert(Number.isInteger(size) && size >= 2 && size % 2 === 0);
  const root = mkdtempSync(resolve(".case-verify-"));
  try {
    generate(root, size);
    for (const flag of ["--stock", "--split"]) {
      execFileSync(process.execPath, [resolve("run.mjs"), flag], {
        cwd: root,
        stdio: ["ignore", "ignore", "inherit"],
      });
    }
    verifyOutputs(root, size);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}
