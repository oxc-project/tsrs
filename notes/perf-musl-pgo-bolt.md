# perf-musl-pgo-bolt: PGO and BOLT for the Linux musl binaries

Question: the musl npm packages (`@tsrs/linux-x64-musl`, `@tsrs/linux-arm64-musl`; what Alpine installs) were plain
release builds up to 7.1.0, while the glibc ones get PGO and BOLT. Can musl get both, and what does it gain?

Answer: yes. On eight catalog projects the new binaries retire 13.5% (aarch64) and 14.1% (x86-64) fewer instructions
than the plain ones and take 13.2% and 15.5% less wall time, with byte-identical output. Peak memory moves by +0.4%
and +0.5%. The binary grows from 20.7 to 32.0 MB on aarch64 and from 23.3 to 37.3 MB on x86-64.

trivikr worked this out first (https://github.com/trivikr/tsrs/pull/7), after a PGO-only version that kept zig
(https://github.com/oxc-project/tsrs/pull/983).

## How it differs from the glibc build

- **Own profile.** PGO matches functions by symbol name, and Cargo hashes the target into every Rust symbol. With the
  glibc profile, 29,548 functions of an aarch64 musl build find no data (`-Cllvm-args=-pgo-warn-missing-function`),
  and with its own 0. So the musl targets run the instrumented build and `pgo-train.sh` themselves.
- **gcc instead of zig.** BOLT needs `--emit-relocs`, which `zig cc` rejects. `musl-gcc` (Ubuntu's `musl-tools`)
  compiles mimalloc, and rustc links its own musl startup files and libc through gcc. The result is static: x86-64 as
  a static PIE (zig linked it at a fixed address), aarch64 at a fixed address as before.
- **BOLT's profile writer.** BOLT writes an instrumented program's profile from an exit hook that a static binary
  doesn't have. With `-instrumentation-sleep-time` it forks a process that writes the profile periodically instead.
  `bolt.sh` sets a period longer than any run plus `-instrumentation-no-counters-clear`, so the only write is the one
  after the program ends. That process inherits stdout, so piping the run into `cat` waits for it. The writer can
  hang: BOLT counts indirect calls in tables with a spin lock each, in memory it shares with the program. If the
  program ends while a thread holds one, nobody releases it, and the writer spins on it with all signals but SIGKILL
  blocked (`Lock` in LLVM 23.1.8's `bolt/runtime/common.h`). A static program with three threads making indirect calls
  at exit hung in 4 of 12 runs. tsrs's writer did not in 2,150 runs on a c7a.4xlarge, but it got stuck in the first
  practice release on GitHub's x86-64 runner, most likely for this reason (the log only shows that the writer outlived
  tsrs). So `bolt.sh` kills a run after 180 s and tries again, 5 times in all.
- **BOLT covers tsrs only** (`BOLT_TSRS_ONLY=1`). In a static `tsrs-test` the same process holds each worker's output
  pipe open, and trivikr found that the conformance run hangs (not retried here). The conformance and fourslash gates
  on BOLT-optimized binaries stay on glibc. The musl binary gets `bolt.sh`'s byte comparison, the emulated ARMv8.0 run
  and the installed-package smoke test in an Alpine container. The PGO training itself runs the static, instrumented
  `tsrs-test`: 14,133 of 15,854 variants pass and 1,721 are skipped, as on glibc.
- **`pgo-guard`** compared the glibc binaries with the plain musl one. That build is gone, so `build-reference` builds
  a plain glibc binary, the reference for all four Linux binaries. Median CPU ratios on aarch64 / x86-64 (limit 1.25):
  glibc 0.875 / 0.884, musl 0.829 / 0.844. The old plain musl binary gets 0.976 / 1.022, so a glibc reference is fair
  to musl too.

## Measurements

Source `4e41eb73e`, rustc 1.101.0, BOLT 23.1.8. aarch64: AWS `m8g.2xlarge` (Graviton4). x86-64: `m7i.2xlarge` (Xeon
Platinum 8488C). Both have 8 vCPUs. "Before" is main's `build-musl` job (cargo-zigbuild 0.25.1, zig 0.13.0), "after"
the new `build` job, its steps run as written in an `ubuntu:22.04` container. Runs alternate between the two binaries:
6 pairs with default checkers, 3 with `--singleThreaded`. Changes are medians of the per-pair ratios. webpack is in
the training set.

aarch64:

| project | instructions (1 thread) | wall | wall (1 thread) | peak memory |
| --- | --- | --- | --- | --- |
| vscode | 65.32 -> 54.90 G (-16.0%) | 3.33 s -> 2.78 s (-16.3%) | -16.0% | 1674 -> 1676 MiB (+0.2%) |
| date-fns | 2.70 -> 2.30 G (-14.9%) | 0.15 s -> 0.13 s (-13.7%) | -17.5% | 142 -> 148 MiB (+4.0%) |
| t3code-server | 31.49 -> 27.33 G (-13.2%) | 2.57 s -> 2.22 s (-12.9%) | -13.7% | 1109 -> 1112 MiB (+0.3%) |
| typeorm | 5.14 -> 4.33 G (-15.6%) | 0.27 s -> 0.22 s (-16.9%) | -18.7% | 198 -> 197 MiB (-0.8%) |
| mui-docs | 25.66 -> 23.10 G (-10.0%) | 1.51 s -> 1.38 s (-9.2%) | -12.5% | 954 -> 943 MiB (-0.4%) |
| mikro-orm | 44.04 -> 39.48 G (-10.4%) | 2.56 s -> 2.30 s (-9.9%) | -10.9% | 1370 -> 1371 MiB (+0.1%) |
| webpack | 8.35 -> 7.02 G (-16.0%) | 0.43 s -> 0.36 s (-16.1%) | -15.2% | 335 -> 333 MiB (-0.5%) |
| opencode-core | 19.18 -> 16.97 G (-11.5%) | 1.81 s -> 1.63 s (-10.4%) | -12.1% | 814 -> 816 MiB (+0.2%) |
| geomean | -13.5% | -13.2% | -14.6% | +0.4% |

x86-64:

| project | instructions (1 thread) | wall | wall (1 thread) | peak memory |
| --- | --- | --- | --- | --- |
| vscode | 72.22 -> 60.67 G (-16.0%) | 4.15 s -> 3.48 s (-15.9%) | -16.2% | 1674 -> 1678 MiB (+0.3%) |
| date-fns | 2.91 -> 2.49 G (-14.4%) | 0.21 s -> 0.18 s (-13.9%) | -15.4% | 144 -> 148 MiB (+2.6%) |
| t3code-server | 35.00 -> 29.93 G (-14.5%) | 3.03 s -> 2.52 s (-17.7%) | -14.5% | 1109 -> 1115 MiB (+0.5%) |
| typeorm | 5.62 -> 4.76 G (-15.3%) | 0.35 s -> 0.30 s (-15.5%) | -17.0% | 200 -> 200 MiB (+0.3%) |
| mui-docs | 28.21 -> 25.15 G (-10.9%) | 1.88 s -> 1.62 s (-13.8%) | -14.2% | 941 -> 944 MiB (+0.3%) |
| mikro-orm | 49.19 -> 42.84 G (-12.9%) | 3.07 s -> 2.64 s (-13.8%) | -14.6% | 1375 -> 1372 MiB (-0.0%) |
| webpack | 9.26 -> 7.76 G (-16.2%) | 0.56 s -> 0.46 s (-18.2%) | -16.8% | 337 -> 335 MiB (-0.5%) |
| opencode-core | 21.36 -> 18.67 G (-12.6%) | 2.31 s -> 1.97 s (-14.7%) | -13.6% | 814 -> 817 MiB (+0.4%) |
| geomean | -14.1% | -15.5% | -15.3% | +0.5% |

Five more projects on x86-64 (xstate-main, Compiler, Compiler-Unions, drizzle-orm, playwright) take 13.6-16.8% fewer
instructions, with identical output at 1 and 4 checkers.

## musl's `memmove` on aarch64

With musl's own `memmove`, 21 of the 22 catalog projects drop by 10-17% on aarch64 (instructions, 1 thread; identical
output with 1 and 4 checkers) and lobehub rises by 13.6%. Its wall time rises by about 2% (7.98 to 8.16 s, medians of
4 alternating rounds with default checkers), while glibc's PGO + BOLT binary takes 6.84 s. On x86-64 lobehub gains
like the rest: 12.4% fewer instructions, 10.30 to 8.84 s.

The cause is gcc in place of zig, not PGO or BOLT: without a profile, lobehub takes 172.5 G instructions linked by gcc
and 133.5 G linked by zig (151.6 G after PGO and BOLT). The musl that rustc bundles has a C `memmove` on aarch64 that
copies one byte at a time unless both pointers have the same alignment modulo 8. Inserting into a sorted list of
4-byte handles never does, and lobehub has unions with thousands of members. Before BOLT, `memmove` is 40 of 159 G
instructions there.

So the aarch64 musl binary exports its own (`crates/tsrs_cli/src/memmove.rs`), which copies 32 bytes per step. On an
m8g.4xlarge, against the same build without it, lobehub goes from 8.40 to 7.20 s (medians of 6 alternating runs) and
from 152.0 to 120.0 G instructions. The other 21 projects stay within 0.3%, and output is identical on all 22. It is
defined in `main.rs` because the linker takes an object out of a library only for a symbol that is already missing:
without LTO it can pass over ours and later take the one in libc.a.

## Reproducing

Run the `build` job's steps for a musl target in `ubuntu:22.04` with its `musl-tools`; `git show
a8d9f7c96:.github/workflows/release.yml` has the old `build-musl` job.
