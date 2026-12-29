import { once } from "node:events";
import { spawn } from "node:child_process";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { readFileSync, writeFileSync } from "node:fs";
import { parse } from "@vue/content-mapper";
import {
  createMessageConnection,
  StreamMessageReader,
  StreamMessageWriter,
} from "vscode-jsonrpc/node.js";

async function formatViaTsrs(cwd, documents, requirePrepared) {
  const url = (path) => pathToFileURL(resolve(cwd, path)).href;
  const child = spawn(process.execPath, ["node_modules/tsrs/bin/tsrs", "--lsp", "--stdio"], {
    cwd,
    env: { ...process.env, VUE_REQUIRE_PREPARED: requirePrepared ? "1" : "0" },
    stdio: ["pipe", "pipe", "inherit"],
  });
  const exited = once(child, "close");
  const rpc = createMessageConnection(
    new StreamMessageReader(child.stdout),
    new StreamMessageWriter(child.stdin),
  );
  rpc.onRequest("client/registerCapability", () => null);
  rpc.onRequest("client/unregisterCapability", () => null);
  rpc.onRequest("workspace/configuration", (p) => p.items.map(() => ({})));
  rpc.onNotification("window/logMessage", (p) => {
    if (p.type <= 2) console.error(p.message);
  });
  rpc.onNotification("window/showMessage", (p) => console.error(p.message));
  rpc.listen();
  const timer = setTimeout(() => {
    child.kill();
    rpc.dispose();
  }, 20000);
  try {
    const rootUri = url(".");
    const { capabilities } = await rpc.sendRequest("initialize", {
      processId: process.pid,
      rootUri,
      workspaceFolders: [{ uri: rootUri, name: "vue-content-mapper" }],
      initializationOptions: { runExternalCode: true },
      capabilities: { general: { positionEncodings: ["utf-16"] } },
    });
    if (!capabilities.documentFormattingProvider)
      throw new Error("tsrs did not advertise formatting");
    await rpc.sendNotification("initialized", {});
    const results = {};
    for (const [path, text] of Object.entries(documents)) {
      const textDocument = { uri: url(path) };
      await rpc.sendNotification("textDocument/didOpen", {
        textDocument: { ...textDocument, languageId: "vue", version: 1, text },
      });
      results[path] =
        (await rpc.sendRequest("textDocument/formatting", {
          textDocument,
          options: { tabSize: 2, insertSpaces: true },
        })) ?? [];
    }
    await rpc.sendRequest("shutdown");
    if (!child.stdin.writableEnded) child.stdin.end();
    const [code] = await exited;
    if (code !== 0) throw new Error("tsrs exit " + code);
    return results;
  } finally {
    clearTimeout(timer);
    rpc.dispose();
    if (!child.stdin.writableEnded) child.stdin.end();
  }
}

// LSP positions and JavaScript string offsets both count UTF-16 code units.
// Apply edits backwards in the original document and reject any that cross the script.
function applyEdits(source, edits) {
  if (!edits.length) return source;
  const { content, offset } = parse(source).scriptSetup;
  const starts = [0, ...Array.from(source.matchAll(/\n/g), (match) => match.index + 1)];
  const index = (p) => starts[p.line] + p.character;
  const changes = edits.map(({ range, newText }) => [
    index(range.start),
    index(range.end),
    newText,
  ]);
  let limit = offset + content.length;
  for (const [start, end, text] of changes.sort((a, b) => b[0] - a[0])) {
    if (!(offset <= start && start <= end && end <= limit)) throw new Error("Invalid mapped edit");
    source = source.slice(0, start) + text + source.slice(end);
    limit = start;
  }
  return source;
}

export async function formatScripts(cwd, documents, requirePrepared = false) {
  const edits = await formatViaTsrs(cwd, documents, requirePrepared);
  const output = {};
  for (const [path, source] of Object.entries(documents)) {
    output[path] = applyEdits(source, edits[path]);
  }
  return output;
}

if (import.meta.main) {
  const documents = {};
  for (const file of ["src/App.vue", "src/Counter.vue"])
    documents[file] = readFileSync(file, "utf8");
  const output = await formatScripts(process.cwd(), documents);
  for (const [path, text] of Object.entries(output)) {
    if (documents[path] !== text) {
      if (readFileSync(path, "utf8") !== documents[path])
        throw new Error("Source changed: " + path);
      writeFileSync(path, text);
      console.log(path);
    }
  }
}
