import { fstatSync, readSync, writeSync } from "node:fs";

// An extra anonymous pipe, separate from tsrs's stdio JSON-RPC connection.
// Bound the size of a single record, not the number of components.
const fd = 3;
const maxRecord = 128 * 1024 * 1024;
export function publish(fileName, content, result) {
  const body = Buffer.from(JSON.stringify({ fileName, content, result }));
  if (body.length > maxRecord) throw new Error("Snapshot too large: " + fileName);
  const header = Buffer.allocUnsafe(4);
  header.writeUInt32LE(body.length);
  for (const bytes of [header, body]) {
    let offset = 0;
    while (offset < bytes.length) offset += writeSync(fd, bytes, offset, bytes.length - offset);
  }
}

function readExactly(length, fileName) {
  const bytes = Buffer.allocUnsafe(length);
  let offset = 0;
  while (offset < length) {
    const n = readSync(fd, bytes, offset, length - offset);
    if (!n) throw new Error("Snapshot stream ended while waiting for " + fileName);
    offset += n;
  }
  return bytes;
}

export function createReader() {
  const stat = fstatSync(fd);
  if (!stat.isSocket() && !stat.isFIFO()) throw new Error("Missing snapshot pipe");
  // Vite and tsrs can visit components in different orders. Only keep records
  // that arrived before their request in this one-shot compilation.
  const pending = new Map();
  return (fileName, content) => {
    while (!pending.has(fileName)) {
      const length = readExactly(4, fileName).readUInt32LE();
      if (!length || length > maxRecord) throw new Error("Invalid snapshot length: " + length);
      const entry = JSON.parse(readExactly(length, fileName).toString("utf8"));
      pending.set(entry.fileName, entry);
    }
    const entry = pending.get(fileName);
    pending.delete(fileName);
    if (entry.content !== content) throw new Error("Stale build snapshot for " + fileName);
    return entry.result;
  };
}
