import { existsSync, readFileSync } from "node:fs";
import { basename, dirname, resolve } from "node:path";
import { createContentMapper, toOptionDiagnostics } from "@vue/content-mapper/mapper.js";
import { runMapperServer } from "@vue/content-mapper/stdio.js";
import { addFormatting } from "./format.mjs";

const live = createContentMapper({ name: "local-vue-bridge", toOptionDiagnostics });
const roots = new Map();
const folder = process.env.VUE_SPLIT_OUTPUT === "1" ? "split-output" : "prepared";
const requirePrepared = process.env.VUE_REQUIRE_PREPARED === "1";

// In the overlap benchmark the compiler publishes each metadata file atomically
// in a fresh fixture. Vite makes progress independently of mapper request order.
const wait =
  requirePrepared && process.env.VUE_WAIT_PREPARED === "1"
    ? new Int32Array(new SharedArrayBuffer(4))
    : undefined;
function awaitSnapshot(path) {
  const deadline = performance.now() + 60000;
  while (!existsSync(path)) {
    if (performance.now() > deadline) throw new Error("Timed out waiting for " + path);
    Atomics.wait(wait, 0, 0, 5);
  }
}

runMapperServer({
  ...live,
  openProject(params) {
    roots.set(params.projectHandle, dirname(params.configFileName));
    return live.openProject(params);
  },
  closeProject(handle) {
    roots.delete(handle);
    live.closeProject(handle);
  },
  transform(params) {
    const { projectHandle, fileName, content } = params;
    const base = resolve(roots.get(projectHandle), folder, basename(fileName));
    if (wait) awaitSnapshot(base + ".json");
    if (existsSync(base + ".json")) {
      const entry = JSON.parse(readFileSync(base + ".json", "utf8"));
      if (entry.fileName === fileName && entry.content === content) {
        return { ...entry.metadata, text: readFileSync(base + ".ts", "utf8") };
      }
    }
    if (requirePrepared) throw new Error("Missing or stale build snapshot for " + fileName);
    // An unsaved document has its own source positions. Never apply stale spans.
    return addFormatting(content, live.transform(params));
  },
});
