#!/usr/bin/env bash
# Builds the WebAssembly module (crates/tsrs_wasm) into npm/tsrs-wasm/tsrs.wasm and checks it.
#   tools/wasm/build.sh                 release with opt-level s, then wasm-opt -Os
#   OPT=z tools/wasm/build.sh           opt-level z (wasm-opt --flatten --rereloop -Oz -Oz)
#   OPT=s tools/wasm/build.sh           opt-level s + -C llvm-args=-inlinehint-threshold=150 (wasm-opt -Os)
#   WASM_OPT=none tools/wasm/build.sh   skip optimization passes (still links with Binaryen)
#   OUT=<file>                          also copy the module there
# Fails when a build path (worktree, $HOME, cargo registry, rust sysroot) is left in the module, when the module
# imports anything but tsrs_host.{fs,fs_take} and wasi_snapshot_preview1.*, or when it imports thread-spawn.
# notes/wasm-build.md has the sizes and how the settings were chosen.
set -euo pipefail
cd "$(dirname "$0")/../.."
ROOT=$PWD
OPT=${OPT:-s}
CARGO_HOME=${CARGO_HOME:-$HOME/.cargo}
SYSROOT=$(rustc --print sysroot)
TARGET_DIR=${CARGO_TARGET_DIR:-$ROOT/target}

flags="--remap-path-prefix=$ROOT=/tsrs --remap-path-prefix=$CARGO_HOME/registry/src=/cargo --remap-path-prefix=$SYSROOT/lib/rustlib/src/rust=/rustc --remap-path-prefix=$HOME=/home"
case "$OPT" in
  z) wasm_opt_level=z ;;
  s) wasm_opt_level=s; flags="$flags -C llvm-args=-inlinehint-threshold=150" ;;
  *) echo "OPT must be z or s" >&2; exit 2 ;;
esac
# Wasm shares the release profile, with the module's measured size settings scoped to this command. WebAssembly
# cannot unwind; a panic prints and exits with status 5, as a panicked native driver thread does.
# The target-only variable: native build scripts and proc macros keep their flags.
CARGO_PROFILE_RELEASE_OPT_LEVEL="$wasm_opt_level" \
  CARGO_PROFILE_RELEASE_LTO=fat \
  CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1 \
  CARGO_PROFILE_RELEASE_PANIC=abort \
  CARGO_PROFILE_RELEASE_DEBUG=false \
  CARGO_PROFILE_RELEASE_STRIP=debuginfo \
  CARGO_TARGET_WASM32_WASIP1_RUSTFLAGS="$flags" \
  cargo build --release -p tsrs_wasm --target wasm32-wasip1 --locked
RAW="$TARGET_DIR/wasm32-wasip1/release/tsrs_wasm.wasm"
WORK="$TARGET_DIR/wasm-build"
mkdir -p "$WORK"
# The features rustc enabled, from the module's target_features section.
features=$(node -e '
  const m = new WebAssembly.Module(require("fs").readFileSync(process.argv[1]));
  const s = WebAssembly.Module.customSections(m, "target_features")[0];
  const out = [];
  if (s) {
    const b = new Uint8Array(s); let i = 0;
    const leb = () => { let r = 0, sh = 0, x; do { x = b[i++]; r |= (x & 127) << sh; sh += 7; } while (x & 128); return r; };
    const n = leb();
    for (let k = 0; k < n; k++) { const prefix = String.fromCharCode(b[i++]); const len = leb(); const name = new TextDecoder().decode(b.subarray(i, i + len)); i += len; if (prefix === "+") out.push("--enable-" + (name === "nontrapping-fptoint" ? "nontrapping-float-to-int" : name)); }
  }
  console.log(out.join(" "));' "$RAW")

# Link the typed guest to the stable npm host protocol. Both tools must use
# the guest's features so the linker cannot introduce newer Wasm encodings.
# shellcheck disable=SC2086
wasm-merge $features "$RAW" compiler tools/wasm/host.wat '$root' -o "$WORK/tsrs.raw.wasm"
passes=""
if [ "${WASM_OPT:-}" != none ]; then
  if [ "$OPT" = z ]; then passes="--flatten --rereloop -Oz -Oz"; else passes="-Os"; fi
fi
# Only the four tsrs entry points are callable by a host. In particular,
# the canonical ABI allocation and post-return functions stay private.
# shellcheck disable=SC2086
wasm-opt $features --remove-exports=fs --remove-exports='cabi_*' --remove-exports=compile \
  $passes --strip-debug --strip-producers "$WORK/tsrs.raw.wasm" -o "$WORK/tsrs.wasm"
MOD="$WORK/tsrs.wasm"

# Leak check: no build path may remain.
for prefix in "$ROOT" "$HOME" "$CARGO_HOME" "$SYSROOT"; do
  if grep -qaF "$prefix" "$MOD"; then
    echo "error: $prefix is in the module (remap-path-prefix missed it)" >&2
    exit 1
  fi
done

# Imports check.
node -e '
  const m = new WebAssembly.Module(require("fs").readFileSync(process.argv[1]));
  const wasi = [];
  let bad = false;
  for (const i of WebAssembly.Module.imports(m)) {
    if (i.module === "tsrs_host" && (i.name === "fs" || i.name === "fs_take")) continue;
    if (i.module === "wasi_snapshot_preview1") { wasi.push(i.name); continue; }
    console.error("error: unexpected import " + i.module + "." + i.name); bad = true;
  }
  if (wasi.includes("thread-spawn") || WebAssembly.Module.imports(m).some((i) => i.name === "thread-spawn")) { console.error("error: thread-spawn import"); bad = true; }
  const actual = WebAssembly.Module.exports(m).map((e) => e.name).sort();
  const expected = ["_initialize", "memory", "tsrs_input", "tsrs_output", "tsrs_output_len", "tsrs_run"];
  if (actual.join() !== expected.join()) { console.error("error: unexpected module exports " + actual); bad = true; }
  console.log("WASI imports: " + wasi.join(" "));
  process.exit(bad ? 1 : 0);' "$MOD"

size() {
  # gzip -9 and brotli quality 11 (node's zlib; no brotli binary needed).
  node -e '
    const zlib = require("zlib"); const b = require("fs").readFileSync(process.argv[1]);
    const br = zlib.brotliCompressSync(b, { params: { [zlib.constants.BROTLI_PARAM_QUALITY]: 11, [zlib.constants.BROTLI_PARAM_SIZE_HINT]: b.length } }).length;
    const gz = zlib.gzipSync(b, { level: 9 }).length;
    console.log(process.argv[2].padEnd(20) + " raw " + String(b.length).padStart(10) + "  gzip -9 " + String(gz).padStart(10) + "  brotli -q 11 " + String(br).padStart(10));' "$1" "$2"
}
echo "opt-level $OPT"
size "$WORK/tsrs.raw.wasm" "before wasm-opt"
size "$MOD" "after wasm-opt"
libs=$(node --input-type=module -e '
import fs from "node:fs"; import path from "node:path";
const root = "crates/tsrs_vfs/src/bundled";
const source = fs.readFileSync(path.join(root, "embed_generated.rs"), "utf8");
console.log([...source.matchAll(/include_str!\("([^\"]+)"\)/g)].reduce((total, m) => total + fs.statSync(path.join(root, m[1])).size, 0));')
echo "embedded libs: $libs bytes raw"
cp "$MOD" npm/tsrs-wasm/tsrs.wasm
if [ -n "${OUT:-}" ]; then cp "$MOD" "$OUT"; fi
echo "wrote npm/tsrs-wasm/tsrs.wasm"
