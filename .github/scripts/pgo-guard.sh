#!/usr/bin/env bash
# Checks that a PGO (+ BOLT) release binary is not slower than a build without a profile on code outside the
# training workload (.github/workflows/release.yml; notes/perf-arm64-pgo-bolt.md).
#
#   pgo-guard.sh <release tsrs> <reference tsrs> <work dir>
#
# The reference is a glibc build of the same commit (release profile, no PGO or BOLT), also for the musl binaries.
# The workload is generated: every pairwise intersection of 64 string-literal unions of 4,000 members
# (`intersect_unions_of_primitive_types`), sized so that a check takes well over the binary's startup time. PGO
# trains on short lists, and 7.1.0-beta.tsrs6's linux-arm64 binary, which copied the type list on every insert,
# checked this 5x slower than a plain build. Each binary runs ROUNDS times (default 5), alternating, single-threaded;
# both must print the same output. Fails when the median of the per-round CPU time ratios (release / reference) is
# above MAX_RATIO (default 1.25), and stops as soon as more than half the rounds are over it, since a regressed binary
# can take minutes.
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
let src = "";
for (let i = 0; i < 64; i++) src += `type K${i} = ${union(i * 7, 4000)};\n`;
for (let a = 0; a < 64; a++) {
  for (let b = a + 1; b < 64; b++) {
    src += `export type I${a}_${b} = K${a} & K${b};\nexport declare const v${a}_${b}: I${a}_${b};\n`;
  }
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
over=0
for r in $(seq 1 "$rounds"); do
  if [ $((r % 2)) = 1 ]; then a=$(cpu "$release" release); b=$(cpu "$reference" reference)
  else b=$(cpu "$reference" reference); a=$(cpu "$release" release); fi
  cmp -s "$work/out-release.txt" "$work/out-reference.txt" \
    || { echo "::error::the release and reference binaries print different output"; exit 1; }
  ratios+=("$(awk -v a="$a" -v b="$b" 'BEGIN { printf "%.3f", a / b }')")
  echo "round $r: release ${a}s, reference ${b}s, ratio ${ratios[-1]}"
  awk -v m="${ratios[-1]}" -v l="$max_ratio" 'BEGIN { exit !(m > l) }' && over=$((over + 1))
  if [ $((over * 2)) -gt "$rounds" ]; then
    echo "::error::the PGO release binary is over ${max_ratio}x the CPU time of the reference build in $over of $rounds rounds on the union workload"
    exit 1
  fi
done
median=$(printf '%s\n' "${ratios[@]}" | sort -n | awk '{ v[NR] = $1 } END { print (NR % 2) ? v[(NR + 1) / 2] : (v[NR / 2] + v[NR / 2 + 1]) / 2 }')
echo "median CPU time ratio, release / reference: $median (limit $max_ratio)"
awk -v m="$median" -v l="$max_ratio" 'BEGIN { exit !(m <= l) }' \
  || { echo "::error::the PGO release binary is ${median}x the CPU time of the reference build on the union workload"; exit 1; }
