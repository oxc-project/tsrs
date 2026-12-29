import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const median = (values) => {
  const sorted = values.toSorted((a, b) => a - b);
  const mid = Math.floor(sorted.length / 2);
  return sorted.length % 2 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2;
};

export function report(data) {
  const rows = [];
  for (const size of data.sizes) {
    const samples = data.samples.filter((s) => s.size === size && s.round > 0);
    for (const mode of new Set(samples.map((s) => s.mode))) {
      const selected = samples.filter((s) => s.mode === mode);
      assert.equal(selected.length, data.runs);
      const times = selected.map((s) => s.elapsedMs.total);
      const stat = (fn) => Math.round(median(selected.map(fn)));
      rows.push({
        size,
        mode,
        wallMs: Math.round(median(times)),
        rangeMs: Math.round(Math.min(...times)) + "–" + Math.round(Math.max(...times)),
        cpuMs: stat((s) => s.cpuMs),
        peakMiB: stat((s) => s.peakBytes.total / 1048576),
        buildMs: mode === "driver" ? null : stat((s) => s.elapsedMs.build),
        checkMs: mode === "driver" ? null : stat((s) => s.elapsedMs.check),
      });
    }
  }
  console.table(rows);
  if (data.experiment === "v2-parser") reportParser(data);
}

// Compare unrounded medians within one schedule. Count wins by round so
// that one unusually slow sample cannot account for all the apparent gains.
function reportParser(data) {
  const rows = [];
  for (const size of data.sizes) {
    const runs = (mode) =>
      data.samples
        .filter((s) => s.size === size && s.mode === mode && s.round > 0)
        .toSorted((a, b) => a.round - b.round);
    for (const [baseline, mode] of [
      ["memory", "oxc"],
      ["stream", "oxc-stream"],
    ]) {
      const before = runs(baseline);
      const after = runs(mode);
      assert.equal(before.length, data.runs);
      assert.deepEqual(
        after.map((s) => s.round),
        before.map((s) => s.round),
      );
      const change = (fn) =>
        ((median(after.map(fn)) / median(before.map(fn)) - 1) * 100).toFixed(1) + "%";
      rows.push({
        size,
        mode,
        baseline,
        wall: change((s) => s.elapsedMs.total),
        build: change((s) => s.elapsedMs.build),
        cpu: change((s) => s.cpuMs),
        peakRSS: change((s) => s.peakBytes.total),
        faster:
          after.filter((s, i) => s.elapsedMs.total < before[i].elapsedMs.total).length +
          "/" +
          data.runs,
      });
    }
  }
  console.log("Oxc change relative to tsrs parsing under the same schedule (negative means lower)");
  console.table(rows);
}

if (import.meta.main)
  report(JSON.parse(readFileSync(process.argv[2] ?? "bench-results.json", "utf8")));
