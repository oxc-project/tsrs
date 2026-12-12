#!/bin/sh
# Regenerates crates/tsrs_lsproto/tests/testdata/oracle.txt: random values of every protocol type (from the Go
# types, by reflection), mutated variants and edge cases, each with Go's json.Unmarshal + json.Marshal result.
# tests/oracle.rs checks that tsrs_lsproto gives the same result for every line.
set -e -o pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../../.." && pwd)
# build.mjs regenerates registry_gen.go before building.
ORACLE=$(node "$HERE/../build.mjs" lsproto)
OUT="$ROOT/crates/tsrs_lsproto/tests/testdata"
mkdir -p "$OUT"
TMP=$(mktemp)
{ "$ORACLE" gen 1 2 | node "$HERE/mutate.mjs"; cat "$HERE/edge_cases.txt"; } > "$TMP"
"$ORACLE" check < "$TMP" > "$TMP.out"
paste "$TMP" "$TMP.out" > "$OUT/oracle.txt"
rm -f "$TMP" "$TMP.out"
wc -l "$OUT/oracle.txt"
"$ORACLE" filename < "$HERE/uris.txt" > "$OUT/filename.txt"
