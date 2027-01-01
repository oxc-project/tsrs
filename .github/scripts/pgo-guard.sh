#!/usr/bin/env bash
# Checks that a PGO (+ BOLT) release binary is not slower than a build without a profile on code outside the
# training workload (.github/workflows/release.yml; notes/perf-arm64-pgo-bolt.md).
#
#   pgo-guard.sh <release tsrs> <reference tsrs> <work dir>
#
# The reference is a glibc build of the same commit (release profile, no PGO or BOLT), also for the musl binaries.
# The workload is generated:
# intersections of large string-literal unions, which copy long type lists (`intersect_unions_of_primitive_types`).
# PGO trains on short lists, and 7.1.0-beta.tsrs6's linux-arm64 binary checked this 5.4x slower than a plain build.
# Each binary runs ROUNDS times (default 5), alternating, single-threaded; both must print the same output. Fails
# when the median of the per-round CPU time ratios (release / reference) is above MAX_RATIO (default 1.25).
set -euo pipefail

release=$1
reference=$2
mkdir -p "$3"
work=$(cd "$3" && pwd)
rounds=${ROUNDS:-5}
max_ratio=${MAX_RATIO:-1.25}

node - "$work" <<'JS'
const fs = require("node:fs");
const path = require("node:path");
const dir = process.argv[2];
const union = (from, n) => Array.from({ length: n }, (_, i) => `"k${from + i}"`).join(" | ");
let src = `type K0 = ${union(0, 4000)};\n`;
for (let i = 1; i <= 40; i++) {
  src += `type K${i} = ${union(i * 7, 4000)};\nexport type I${i} = K0 & K${i};\nexport declare const v${i}: I${i};\n`;
}
fs.writeFileSync(path.join(dir, "unions.ts"), src);
fs.writeFileSync(path.join(dir, "tsconfig.json"), JSON.stringify({
  compilerOptions: { strict: true, noEmit: true, lib: ["es2022"], types: [] },
  files: ["unions.ts"],
}));
JS

# CPU seconds (user + system) of one check; its output goes to $work/out-<name>.txt.
cpu() {
  local exe=$1 name=$2 t status
  TIMEFORMAT='%U %S'
  t=$( { time "$exe" -p "$work" --noEmit --incremental false --pretty false --singleThreaded \
    > "$work/out-$name.txt" 2> /dev/null; } 2>&1 ) && status=0 || status=$?
  if [ "$status" -gt 2 ]; then echo "::error::$exe exited with $status"; exit 1; fi
  echo "$t" | awk '{ printf "%.3f\n", $1 + $2 }'
}

cpu "$reference" warm > /dev/null
ratios=()
for r in $(seq 1 "$rounds"); do
  if [ $((r % 2)) = 1 ]; then a=$(cpu "$release" release); b=$(cpu "$reference" reference)
  else b=$(cpu "$reference" reference); a=$(cpu "$release" release); fi
  cmp -s "$work/out-release.txt" "$work/out-reference.txt" \
    || { echo "::error::the release and reference binaries print different output"; exit 1; }
  ratios+=("$(awk -v a="$a" -v b="$b" 'BEGIN { printf "%.3f", a / b }')")
  echo "round $r: release ${a}s, reference ${b}s, ratio ${ratios[-1]}"
done
median=$(printf '%s\n' "${ratios[@]}" | sort -n | awk '{ v[NR] = $1 } END { print (NR % 2) ? v[(NR + 1) / 2] : (v[NR / 2] + v[NR / 2 + 1]) / 2 }')
echo "median CPU time ratio, release / reference: $median (limit $max_ratio)"
awk -v m="$median" -v l="$max_ratio" 'BEGIN { exit !(m <= l) }' \
  || { echo "::error::the PGO release binary is ${median}x the CPU time of the reference build on the union workload"; exit 1; }
