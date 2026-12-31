#!/usr/bin/env bash
# Prepares the Node API parity harness:
#   1. ts-ref/ at exactly the microsoft/TypeScript commit pinned in Cargo.toml ([workspace.metadata.typescript]),
#      with packages/typescript (client + upstream tests, which import packages/typescript-wasip1-wasm) and tsc/
#      (Go server) checked out;
#   2. the upstream client's dev dependencies (pnpm, imported from the pinned upstream lockfile);
#   3. the Go oracle server built from ts-ref/tsc (not from npm) at tools/node-api/.work/oracle/tsc.
# An existing ts-ref at a different commit is an error; this script never moves someone else's checkout.
set -euo pipefail

published=false
case "${1:-}" in
    "") ;;
    --published-reference) published=true ;;
    *) echo "usage: setup.sh [--published-reference]" >&2; exit 2 ;;
esac

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../.." && pwd)"
ref="${TS_REF:-$root/ts-ref}"
pin="$(node "$root/npm/build.mjs" --print-typescript-commit)"
[[ "$pin" =~ ^[0-9a-f]{40}$ ]] || { echo "could not read pinned commit" >&2; exit 2; }

if [[ ! -d "$ref/.git" ]]; then
    mkdir -p "$ref"
    git -C "$ref" init -q
    git -C "$ref" remote add origin https://github.com/microsoft/TypeScript.git
    git -C "$ref" fetch -q --depth 1 origin "$pin"
    git -C "$ref" checkout -q FETCH_HEAD
fi
head="$(git -C "$ref" rev-parse HEAD)"
if [[ "$head" != "$pin" ]]; then
    echo "ts-ref is at $head, expected $pin; fix or remove it (it is gitignored)" >&2
    exit 2
fi
# CI's conformance checkout is sparse (tsc/testdata only); widen it to what the harness needs.
if [[ "$(git -C "$ref" config --get core.sparseCheckout || true)" == "true" ]]; then
    # Cone mode includes root files automatically; sparse-checkout add accepts directories.
    git -C "$ref" sparse-checkout add packages/typescript packages/typescript-wasip1-wasm tsc
fi

if [[ ! -d "$ref/packages/typescript/node_modules/tinybench" ]]; then
    # Keep upstream's manifests and lockfile intact. This local workspace selects only the API package;
    # --pm-on-fail=ignore lets pnpm use the checkout without enforcing upstream's npm packageManager pin.
    printf 'packages:\n  - packages/typescript\n' > "$ref/pnpm-workspace.yaml"
    pnpm --dir "$ref" --pm-on-fail=ignore import
    pnpm --dir "$ref" --pm-on-fail=ignore --filter @typescript/typescript install --frozen-lockfile --ignore-scripts
fi

if [[ "$published" == true ]]; then
    git -C "$ref" diff --exit-code HEAD -- tsc packages/typescript
    node "$root/tools/lib/typescript-reference.mjs" --install-oracle
    echo "ts-ref $pin ready; published oracle: $here/.work/published-oracle/tsc"
    exit 0
fi

oracle="$here/.work/oracle"
stamp="$pin $(git hash-object "$here/setup.sh")"
if [[ ! -x "$oracle/tsc" || "$(cat "$oracle/stamp" 2>/dev/null || true)" != "$stamp" ]]; then
    command -v go > /dev/null || { echo "go is required to build the oracle (see ts-ref/go.work for the version)" >&2; exit 2; }
    mkdir -p "$oracle"
    rm -f "$oracle/stamp"
    exe=tsc
    [[ "$(go env GOOS)" == windows ]] && exe=tsc.exe
    (cd "$ref/tsc" && go build -o "$oracle/$exe" ./cmd/tsc)
    echo "$stamp" > "$oracle/stamp"
fi
echo "ts-ref $pin ready; oracle: $oracle/tsc"
