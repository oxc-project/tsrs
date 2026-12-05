#!/usr/bin/env bash
# Runs every testdata/regressions/<case> (a tsconfig.json project whose expected.txt is tsgo-ref's output) with the
# given tsrs binary in fast mode and reports the cases whose output or exit status differs (2 when the expected output
# has an error, else 0). A few fixtures intentionally exercise canonical-history differences; the conformance gate
# separately checks the default Go history. Where --fast's documented history prints something other than tsgo-ref,
# the case keeps that in expected.fast.txt: --fast is checked against it and default mode against expected.txt. A case
# with a base-type cycle, which --fast checks the way default mode does, keeps what --fast prints with a named checker
# assignment (its rule of entering every cycle at the member declared first) in expected.canonical.txt.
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
  if [ -f "$dir/expected.fast.txt" ]; then
    check "$dir" "$name --fast" expected.fast.txt --fast
    check "$dir" "$name" expected.txt
  else
    check "$dir" "$name" expected.txt --fast
  fi
  if [ -f "$dir/expected.canonical.txt" ]; then
    check "$dir" "$name --fast --checkerAssignment locality" expected.canonical.txt --fast --checkerAssignment locality
  fi
done
exit $fail
