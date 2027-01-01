#!/usr/bin/env bash
# BOLT post-link optimization of the PGO release binaries (Linux; .github/workflows/release.yml, notes/perf-build-level.md).
#
#   bolt.sh <dist dir> <work dir> <bench work dir>
#
# <dist dir> holds tsrs, tsrs-test and fourslash_server from the final PGO build, linked with -Wl,--emit-relocs. Each
# binary is instrumented (llvm-bolt -instrument), runs its part of the PGO training workload (pgo-train.sh: tsrs on
# xstate-main and webpack in default mode and with --fast, tsrs-test on the conformance suite, fourslash_server driven
# by the Go suite), and is rewritten with the profile. The BOLT-optimized tsrs-test and fourslash_server then run the conformance and fourslash
# gates, and the BOLT-optimized tsrs must print byte-identical output to the input tsrs on both bench projects
# (one and four checkers). Only then is <dist dir>/tsrs replaced; the input is kept as tsrs.prebolt.
#
# Needs llvm-bolt and merge-fdata (LLVM release matching rustc's LLVM) on PATH, Cargo, Go, Node.js 24+, ts-ref/tsc, and
# the bench projects pgo-train.sh set up in <bench work dir>.
#
# BOLT_TSRS_ONLY=1: only tsrs, whose BOLT training and byte comparison are the same as
# above; <dist dir> then needs no tsrs-test or fourslash_server, and the suite gates (release.yml's job) are not run.
# The musl builds need it: BOLT's profile writer (inst_flags below) keeps a tsrs-test worker's output pipe open, and the
# instrumented conformance run hangs.
set -euo pipefail

dist=$(cd "$1" && pwd)
mkdir -p "$2"
work=$(cd "$2" && pwd)
bench=$(cd "$3" && pwd)
# -lite: rewrite only the functions the training profile reached. Without it BOLT copies every function, so the
# unprofiled majority ships twice (the original .text stays for the functions it cannot move): on arm64 the stripped
# tsrs is 44.7 MB without it and 31.9 MB with it, with the same output, instruction counts and wall time.
flags=(-reorder-blocks=ext-tsp -reorder-functions=cdsort -split-functions -split-all-cold -split-eh -icf=1
  -use-gnu-stack -update-debug-sections -dyno-stats -lite)
# aarch64: rustc links aarch64-unknown-linux-gnu with -Wl,--fix-cortex-a53-843419 (its target spec; GNU ld 2.38 has no
# --no- form), and llvm-bolt refuses a binary with the erratum veneers unless told to drop them. The BOLT-optimized
# binaries therefore carry no 843419 workaround; it only matters on Cortex-A53 r0p0-r0p4 cores.
arch_flags=()
[ "$(uname -m)" = aarch64 ] && arch_flags=(--drop-cortex-a53-843419-veneers)
# A static binary (musl) has no exit hook for BOLT's runtime. A forked process writes the profile instead: every
# <sleep time> seconds, here longer than any run, and once more after the instrumented process has ended.
inst_flags=()
readelf -lW "$dist/tsrs" | grep INTERP > /dev/null \
  || inst_flags=(-instrumentation-sleep-time=86400 -instrumentation-no-counters-clear)
bins=(tsrs tsrs-test fourslash_server)
[ "${BOLT_TSRS_ONLY:-}" = 1 ] && bins=(tsrs)

for b in "${bins[@]}"; do
  rm -rf "${work:?}/$b.fdata.d"; mkdir -p "$work/$b.fdata.d"
  llvm-bolt "$dist/$b" -instrument -o "$work/$b.inst" --instrumentation-file="$work/$b.fdata.d/prof" \
    --instrumentation-file-append-pid "${inst_flags[@]}" "${arch_flags[@]}" | tail -1
done

check_exit() { # $1 = exit status, $2 = what ran; 0/1/2 are tsc exit codes, anything else is a crash
  if [ "$1" -gt 2 ]; then echo "::error::$2 exited with $1"; exit 1; fi
}
# tsrs ends with `exit`, so BOLT's exit handler writes the profile. In a static binary the forked writer does; it holds
# stdout open until it is done, so `| cat` waits for it. The writer spins forever if tsrs ended while one of its threads
# held a counter table's lock, which is in memory the two share (notes/perf-musl-pgo-bolt.md). Such a run is killed and
# repeated, with SIGKILL because the writer blocks other signals.
train() { # $1 = project, $2... = more flags
  local p=$1 status attempt
  shift
  for attempt in 1 2 3 4 5; do
    rm -f "$work/tsrs.fdata.d"/prof*
    (cd "$bench/solutions/$p" && timeout -s KILL 180 bash -o pipefail -c '"$@" | cat > /dev/null' train \
      "$work/tsrs.inst" -p . --noEmit --incremental false --pretty false "$@" \
      2>> "$work/tsrs-train-stderr.log") && status=0 || status=$?
    [ "$status" = 137 ] || break
    echo "instrumented tsrs -p $p $*: killed after 180 s (attempt $attempt)"
  done
  check_exit "$status" "instrumented tsrs -p $p $*"
  mv "$work/tsrs.fdata.d"/prof* "$work/tsrs.fdata.done"
}
rm -rf "$work/tsrs.fdata.done"; mkdir "$work/tsrs.fdata.done"
for p in xstate-main webpack; do
  train "$p"
  train "$p" --fast
done
mv "$work/tsrs.fdata.done"/prof* "$work/tsrs.fdata.d"
if [ ${#bins[@]} -gt 1 ]; then
  TSRS_TEST_RESULTS="$work/train-test-results" "$work/tsrs-test.inst" run --suite all --timeout 300 > /dev/null \
    && status=0 || status=$?
  check_exit "$status" "instrumented tsrs-test run --suite all"
  TSRS_FOURSLASH_SERVER="$work/fourslash_server.inst" TSRS_GO_FOURSLASH_WORK="$work/go-fourslash" \
    .github/scripts/go-fourslash-gate.sh
fi

for b in "${bins[@]}"; do
  [ -n "$(find "$work/$b.fdata.d" -name 'prof*' -size +0)" ] || { echo "::error::no BOLT profile from $b"; exit 1; }
  merge-fdata "$work/$b.fdata.d"/prof* > "$work/$b.fdata"
  llvm-bolt "$dist/$b" -o "$work/$b.bolt" -data="$work/$b.fdata" "${flags[@]}" "${arch_flags[@]}" > "$work/$b.bolt.log" 2>&1 \
    || { cat "$work/$b.bolt.log"; exit 1; }
  grep -E 'BOLT-INFO: (basic block reordering|splitting|ICF)' "$work/$b.bolt.log" || true
done

# All compiler baselines on the BOLT-optimized binaries, in both checker histories.
if [ ${#bins[@]} -gt 1 ]; then
  cargo run --profile dev --locked -q -p tsrs_determinism -- conformance --tsrs-test "$work/tsrs-test.bolt" \
    --out-dir "$work/test-results" | tail -1
  TSRS_FOURSLASH_SERVER="$work/fourslash_server.bolt" TSRS_GO_FOURSLASH_WORK="$work/go-fourslash" \
    .github/scripts/go-fourslash-gate.sh | tail -1
fi
for p in xstate-main webpack; do
  for c in 1 4; do
    for v in prebolt bolt; do
      exe="$dist/tsrs"; [ "$v" = bolt ] && exe="$work/tsrs.bolt"
      (cd "$bench/solutions/$p" && "$exe" -p . --noEmit --incremental false --pretty false --checkers "$c" \
        > "$work/out-$p-$c-$v.txt") && status=0 || status=$?
      check_exit "$status" "$v tsrs -p $p --checkers $c"
      echo "exit $status" >> "$work/out-$p-$c-$v.txt"
    done
    cmp "$work/out-$p-$c-prebolt.txt" "$work/out-$p-$c-bolt.txt" \
      || { echo "::error::BOLT-optimized tsrs prints different output on $p (--checkers $c)"; exit 1; }
  done
done

# BOLT needs symbols in its input, but the staged release binary does not. Strip only after instrumentation,
# optimization and the correctness comparisons above have finished.
strip --strip-all "$work/tsrs.bolt"
mv "$dist/tsrs" "$dist/tsrs.prebolt"
cp "$work/tsrs.bolt" "$dist/tsrs"
ls -l "$dist/tsrs" "$dist/tsrs.prebolt"
