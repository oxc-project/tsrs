# perf-arm64-pgo-bolt: the linux-arm64 release binary and lobehub

Question: `tsrs@7.1.0-beta.tsrs6`'s linux-arm64 binary (PGO + BOLT) checks lobehub in 73 s, a plain
`cargo build --release` of the same commit in 23 s. Is lobehub an outlier, or do PGO and BOLT hurt ordinary projects
on aarch64 too? Which step causes it?

Answer: lobehub is an outlier. On five other projects, three of them outside the training set, the PGO + BOLT
binary is 12-19% faster than the plain build and retires 12-17% fewer instructions. lobehub without one i18next
expression is 8.6% faster. The slowdown is one copy loop, `to_vec` in `insert_type` (`checker_13.rs`). It comes from
PGO, not BOLT: the PGO binary before BOLT already has it. `-Cllvm-args=-pgso=false` doesn't change it, and nor
does training on the long lists that trigger it. `P` has a hand-written `Clone`, so std's `to_vec` clones it
element by element instead of using `memcpy`. A plain build vectorizes that loop. The PGO pipeline keeps a bounds
check in it, which stops the vectorizer, and it runs one 4-byte element per iteration. Copying with
`extend(iter().copied())` gives the same code with and without PGO. `.github/scripts/pgo-guard.sh` checks the
release binaries against a build without a profile before publishing.

## Host and binaries

One AWS `m8g.4xlarge` (Graviton4 Neoverse-V2, 16 vCPU, 64 GiB), Ubuntu 24.04, rustc 1.100.1 (LLVM 23.1.5), BOLT
from the LLVM 23.1.5 release. Each binary below was built from `a43e95ed` (the 7.1.0-beta.tsrs6 release commit) with
the release workflow's commands: `--target aarch64-unknown-linux-gnu --features tsrs_cli/noembed`, tsrs, tsrs-test
and fourslash_server built together, the full `pgo-train.sh` workload (conformance suite, Go fourslash suite,
xstate-main and webpack in default mode, with `--fast` and with `--lint`), then `bolt.sh` with `BOLT_TSRS_ONLY=1`.

| arm | build |
| --- | --- |
| plain | `cargo build --release`, no profile |
| pgo | `-Cprofile-use` + `--emit-relocs` (`tsrs.prebolt`) |
| pgo+bolt | pgo after `bolt.sh` (what the workflow ships) |
| ship | `@tsrs/linux-arm64-gnu@7.1.0-beta.tsrs6` from npm (sha256 `55160056…6329123`) |
| no-pgso | pgo with `-Cllvm-args=-pgso=false`, same profile |
| no-pgso+bolt | no-pgso after `bolt.sh` |
| fix | `insert_type` using `Vec::with_capacity` + `extend(iter().copied())` on `a43e95ed`, its own instrumented build and training, then the same steps as pgo+bolt |

Every run: `tsrs -p <project> --noEmit --incremental false --pretty false`, default checkers, `TSRS_LIB_PATH` set to
the same library directory for every arm, warm page cache, one process at a time. Arms alternate with the order
rotated each round. Instructions are `instructions:u` from `perf stat`. Ratios are medians of per-round ratios
against plain, with the range in brackets. Every arm printed byte-identical output on every project.

## Results

| project | plain wall s | pgo | pgo+bolt | ship | no-pgso+bolt |
| --- | --- | --- | --- | --- | --- |
| xstate-main (training) | 0.32 | 0.879x | 0.844x [0.812-0.875] | 0.844x | 0.844x |
| webpack (training) | 0.52 | 0.846x | 0.808x [0.808-0.840] | 0.827x | 0.827x |
| t3code-server | 3.88 | 0.876x | 0.861x [0.851-0.881] | 0.858x | 0.867x |
| vscode | 4.31 | 0.848x | 0.814x [0.807-0.829] | 0.833x | 0.821x |
| opencode-core | 2.50 | 0.900x | 0.878x [0.876-0.888] | 0.872x | 0.873x |
| lobehub without the expression | 12.40 | 0.931x | 0.914x [0.912-0.915] | 0.921x | 0.920x |
| lobehub, the one file (6-file program) | 18.97 | 3.644x | 3.634x [3.626-3.655] | 3.635x | 3.641x |
| lobehub | 23.39 | 3.143x | 3.125x [3.120-3.130] | 3.126x | 3.133x |

Instructions against plain: 0.834-0.877x on the five projects, 0.947x on lobehub without the expression, 2.58x on the
one file, 2.22x on lobehub. Peak RSS is within 1% of plain everywhere. Rounds: 5 for the five projects, 3 for
the one file, 2 for both lobehub runs.

- **BOLT on aarch64** (never measured before, notes/perf-build-level.md section 1): 1.7-4.5% less wall time than
  pgo on the five projects and on lobehub without the expression. Instructions move by 0.3% at most, so as on
  x86-64 the gain isn't less work. It helps and stays.
- **The shipped binary** matches the pgo+bolt rebuild within 2.5% wall on every project. It retires 5% fewer
  instructions on lobehub (991 vs 1,043 G). It was built on ubuntu-22.04-arm and linked by GNU ld 2.38, against
  2.42 here.
- "lobehub without the expression" replaces `t('agentConnectors.toolCount', '{{count}} tools', { count })` in
  `src/features/AgentSetting/AgentConnectors/index.tsx` with `String(enabledCount)`. "The one file" checks that
  file and lobehub's five global `.d.ts` files on their own.

## Cause

Not BOLT: the scalar loop shipped at `0x268eab8` (`ldr w13` / `str w13, [x20, x0, lsl #2]`, a bounds check
`cmp x0, x27; b.cs` and an end-of-slice `csel` per element) is in `insert_type` of `tsrs.prebolt`, unchanged. The
plain build's `insert_type` copies with NEON `ldp q0, q1` / `stp q0, q1`, eight elements per iteration.

Not `-pgso` (profile-guided size optimization of cold code): `-Cllvm-args=-pgso=false` changes the binary (+0.5 MB)
but not this loop, and its wall times equal pgo's. `insert_type` isn't cold anyway: in the merged profile its
blocks run up to 3.8 million times.

Not missing training: a 40-line reproducer (a `NonZeroU32` newtype with a hand-written `Clone`, `insert_type`'s
`to_vec` + `insert`) built with rustc 1.100.1, trained on 3-element lists, runs 4,000-element lists 4x slower
than the plain build (0.24 s vs 0.06 s user, aarch64). Trained on 4,000-element lists, it is still 4x slower.
`-vectorizer-min-trip-count=0` doesn't change that, and `-disable-preinline` (instrumented and final build) only
narrows it to 2.4x. x86-64 (the same program for `x86_64-apple-darwin`, run under Rosetta) shows 5.4x, so the
x86-64 release binary probably has the same loop; not measured on Linux.

What it is: `<[T]>::to_vec` copies with `memcpy` only for `T: TrivialClone`, which `#[derive(Clone, Copy)]`
provides. `P`'s `Clone` is written by hand (a derive would require `T: Clone`), so `to_vec`, `extend_from_slice` and
`Vec::clone` of `P` lists use std's element-wise clone loop, `for (i, b) in s.iter().enumerate().take(slots.len())
{ slots[i].write(b.clone()) }`. In the reproducer's IR before the loop vectorizer, the plain build has already
removed the `slots[i]` bounds check, and the vectorizer handles the loop. With `-Cprofile-use` the check is still
there, and the vectorizer gives up: "Early exit loop with store but no supported condition load" and "value that could not be identified as
reduction is used outside the loop" (`library/alloc/src/slice.rs:430:31`). The tsrs PGO build reports that remark for
1,302 inlined `to_vec` loops, and the plain build for none. Most of them copy short lists or never run. Training is
not the trigger. lobehub's i18next key unions are the trigger: `intersect_unions_of_primitive_types` calls
`insert_type` once per member, and each call copies a list of up to thousands of members, so the copying is
quadratic. One expression accounts for nearly all of it.

## Verification

Replacing `to_vec()` in `insert_type` with `Vec::with_capacity(len + 1)` and `extend(types.iter().copied())` removes
the bounds check from the loop, so it compiles to the same code with and without a profile (same elements in the same
order). PR #1131 (`6e021a5e`) then eliminated the copy altogether by mutating `insert_type` in place and using a
membership mask for primitive union intersections.

Before #1131, on the same box, a second alternating series (3 rounds, 2 for lobehub), wall against plain:

| project | plain wall s | pgo+bolt | fix, pgo+bolt | fix instructions vs pgo+bolt |
| --- | --- | --- | --- | --- |
| xstate-main | 0.32 | 0.844x | 0.844x [0.818-0.844] | 0.996x |
| webpack | 0.51 | 0.827x | 0.824x [0.808-0.843] | 0.999x |
| t3code-server | 3.88 | 0.856x | 0.856x [0.845-0.866] | 0.999x |
| vscode | 4.33 | 0.823x | 0.816x [0.814-0.820] | 0.999x |
| opencode-core | 2.50 | 0.876x | 0.875x [0.872-0.876] | 1.000x |
| lobehub, the one file | 18.89 | 3.643x | 0.713x [0.711-0.715] | 0.293x |
| lobehub | 23.33 | 3.132x | 0.745x [0.741-0.750] | 0.355x |

lobehub goes from 73.1 s to 17.4 s (CPU time 105.1 to 47.5 s, instructions 1,043 to 370 G), faster than the plain
build of the old code too, because the copy is now a `memcpy` call (`insert_type` in the fixed `tsrs.prebolt` calls
`memcpy` and has no 4-byte store loop) and the insert no longer reallocates. The other five projects don't
change: instructions within 0.4%, wall inside the round-to-round range. Peak RSS is within 1% everywhere. Every arm
printed the same output as plain.

## Release guard

`.github/scripts/pgo-guard.sh <release tsrs> <reference tsrs> <work dir>` generates 40 intersections of
4,000-member string-literal unions and checks them single-threaded with both binaries, alternating, 5 rounds. Both
must print the same output. It fails when the median CPU time ratio is above 1.25. The `pgo-guard` job in
`release.yml` runs it for every Linux binary, and `publish` waits for it. The reference was the musl binary until musl
got PGO and BOLT too (notes/perf-musl-pgo-bolt.md). Now it is a glibc build of the same commit with the release
profile and no PGO or BOLT (`build-reference`).

On this host, against the npm musl binary of 7.1.0-beta.tsrs6 (`@tsrs/linux-arm64-musl`):

| release binary | reference | median ratio | guard |
| --- | --- | --- | --- |
| shipped gnu 7.1.0-beta.tsrs6 | shipped musl | 5.39x | fails |
| pgo+bolt rebuild | plain gnu | 5.57x | fails |
| plain gnu | shipped musl | 1.007x | passes |
| fix, pgo+bolt | shipped musl (old code) | 0.76x | passes |

The plain-gnu row shows that musl (its libc, its `memcpy`, a static binary) doesn't move this workload, so one
reference serves both. Each check takes 0.2-1.6 s, so the whole guard runs in about 10 s.

Status 2026-12-01: once #1131 removed the copy from `insert_type`, the 40 intersections took 0.040-0.049 s per
check on the release runners, against 0.012-0.016 s for an empty program, so the ratio mostly measured startup
(0.854 aarch64, 0.875 x86-64 for 7.1.0-beta.tsrs7). The guard now checks every pairwise intersection of 64 such
unions (2,016 intersections) and stops once more than half the rounds are over the limit. On the 4-vCPU GitHub
runners the release uses, with the npm binaries (the reference is their musl binary, which had no profile then):

| binaries | target | per check, release / reference | median ratio | guard |
| --- | --- | --- | --- | --- |
| 7.1.0-beta.tsrs7 | aarch64 | 0.37 / 0.38 s | 0.971 | passes in 4 s |
| 7.1.0-beta.tsrs7 | x86-64 | 0.43 / 0.43 s | 1.005 | passes in 5 s |
| 7.1.0-beta.tsrs6 | aarch64 | 68.9 / 13.5 s | 5.10 (3 rounds) | fails in 261 s |
| 7.1.0-beta.tsrs6 | x86-64 | 77.0 / 13.7 s | 5.60 (3 rounds) | fails in 290 s |

The 40-intersection workload also fails 7.1.0-beta.tsrs6 on these runners (4.58 aarch64, 4.98 x86-64), so the
x86-64 release binary had the same loop.

Checked 2026-12-30 for the musl binaries and the glibc reference: an `m8g.4xlarge`, main at `60730892a`, all three
binaries built with the release workflow's steps (aarch64 only). The slowed binary is a wrapper that adds half of the
CPU time the musl binary spends beyond an empty program's.

| release binary | 40 intersections | 2,016 intersections |
| --- | --- | --- |
| glibc, PGO + BOLT | 0.884, passes | 1.004, passes |
| musl, PGO + BOLT | 0.818, passes | 0.996, passes |
| musl, PGO + BOLT, slowed by 50% | 1.114, passes | 1.465, fails |

The guard covers this loop and anything else on the union intersection path. Other paths that the training leaves
untouched and that do work on long lists can still regress. A held-out project in the guard (such as `lobehub` from
`bench/projects.json`) would cover more. That would add a prepare (pnpm install: about 70 s on an
`m8g.4xlarge`) and 17-23 s per binary per round on this 16-core host. The 4-vCPU runners were not measured and
will be slower. The generated workload needs seconds.

## Not done

- The other `to_vec`/`extend_from_slice`/`clone` calls on `P` lists. Most of the 1,302 copy short lists, and none
  of them showed up on the seven programs above. A helper or lint for `P` slices would remove the whole class.
- Finding the LLVM pass that removes the bounds check in the plain pipeline but not after `PGOInstrumentationUse`.
  `-print-changed` on the reproducer shows the profile-use pipeline's pre-instrumentation cleanup (SROA, EarlyCSE,
  SimplifyCFG, InstCombine before inlining) and a different inlining order. Turning off the pre-inliner
  (`-disable-preinline`) narrows the gap but doesn't close it.

## Reproducing

The box drivers, the reproducer and the raw logs are not in the repository. In short: the release workflow's build steps above with
`CARGO_PROFILE_RELEASE_STRIP=none`, then `llvm-objdump -d --disassemble-symbols=<insert_type>` on
`tsrs.prebolt`, and for the remarks, the final build with `-Cremark=loop-vectorize
-Cllvm-args=-pass-remarks-analysis=loop-vectorize` and `CARGO_PROFILE_RELEASE_DEBUG=line-tables-only`.
