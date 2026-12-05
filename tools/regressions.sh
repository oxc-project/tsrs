#!/usr/bin/env bash
# Runs every testdata/regressions/<case> (a tsconfig.json project whose expected.txt is tsgo-ref's output) with the
# given tsrs binary in default mode and in fast mode, and reports the cases whose output or exit status differs (2
# when the expected output has an error, else 0). Default mode is checked against expected.txt. Where --fast's
# documented history prints something other than tsgo-ref, the case keeps that in expected.fast.txt and --fast is
# checked against it; otherwise --fast is checked against expected.txt too.
#   tools/regressions.sh [path/to/tsrs]   (default: target/release/tsrs)
set -uo pipefail
repo="$(cd "$(dirname "$0")/.." && pwd)"
tsrs="$(cd "$(dirname "${1:-$repo/target/release/tsrs}")" && pwd)/$(basename "${1:-$repo/target/release/tsrs}")"
fail=0
# check <case dir> <label> <expected output file> [tsrs flags...]
check() {
  local dir=$1 label=$2 expected=$3 want=0 here actual status
  shift 3
  grep -q 'error TS[0-9]' "$dir/$expected" && want=2
  # Resolution traces print absolute paths; expected.txt has <dir> for the case's directory.
  here="$(cd "$dir" && pwd -P)"
  actual="$(cd "$here" && "$tsrs" -p . --pretty false --singleThreaded "$@" 2>&1)"
  status=$?
  actual="${actual//"$here"/<dir>}"
  if [ "$actual" != "$(cat "$dir/$expected")" ]; then
    echo "FAIL $label"; diff <(cat "$dir/$expected") <(printf '%s\n' "$actual") | head -20; fail=1
  elif [ "$status" != "$want" ]; then
    echo "FAIL $label: exit status $status, expected $want"; fail=1
  else
    echo "pass $label"
  fi
}
for dir in "$repo"/testdata/regressions/*/; do
  name="$(basename "$dir")"
  check "$dir" "$name" expected.txt
  if [ -f "$dir/expected.fast.txt" ]; then
    check "$dir" "$name --fast" expected.fast.txt --fast
  else
    check "$dir" "$name --fast" expected.txt --fast
  fi
done
exit $fail
