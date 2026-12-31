# perf-pgo-tovec-audit: the other PGO copy loops over `P` lists

Question: [perf-arm64-pgo-bolt.md](perf-arm64-pgo-bolt.md) ([#1132](https://github.com/oxc-project/tsrs/pull/1132)) found that `P`'s
hand-written `Clone` keeps `to_vec`, `Vec::clone` and `extend_from_slice` of `P` lists off std's `memcpy` path, and
that the PGO build leaves 1,302 of those element-wise loops unvectorized. `insert_type` was the one that mattered on
lobehub. Are any of the others hot, and is a helper or lint for the whole class worth it?

Answer: no. With every copy of a `tsrs_core::ptr` type turned into a `memcpy`, the PGO + BOLT build retires 0.4%
fewer instructions at most (type-fest) and no project's wall time moves. In profiles the copy loops take 0.11-0.45%
of samples, spread over dozens of call sites, and none copies quadratically the way `insert_type` did. Stable Rust
has no way to give `P` the `memcpy` path, and the safe idioms that keep it under PGO don't cover appending to a
non-empty `Vec`. Nothing changed. The `pgo-guard` release check from
[#1132](https://github.com/oxc-project/tsrs/pull/1132) is the backstop for a new quadratic copy.

Checked again on 2026-12-30 against main 60730892: the answer stands, with less left to win. Union building now edits
its lists in place ([#1238](https://github.com/oxc-project/tsrs/pull/1238), 2026-12-03), so
`remove_redundant_literal_types` and `remove_string_literals_matched_by_template_literals`, the top sites on lobehub
and sentry below, no longer copy. `TrivialClone` is still unstable in Rust 1.101.0. On arm64 Linux, appending to a
non-empty `Vec` keeps its speed under PGO (see the idioms below). The project timings and sample shares were not
measured again.

## Which types and copies

std copies a slice with `memcpy` only when the element type is `TrivialClone`, a nightly-only marker trait. Stable
code gets it only from `#[derive(Clone, Copy)]`. A derive on `struct P<T: ?Sized>` adds a `T: Clone` bound, so
`P<Node>` would not be `Clone` at all. `Copy` types with a hand-written `Clone` (all in `tsrs_core/src/ptr.rs`):
`P`, `SP`, `ThinSlice`, `PackedSlice`, `PackedOptionSlice`, so also `Option<P<_>>` and tuples holding them. Derived
`Copy` structs that hold a `P` are `TrivialClone` and not affected. `RequestInfo`/`NotificationInfo` in
`tsrs_lsproto` have the same shape; they are language-server request descriptors and appear in no profile below.

Under `-Cprofile-use`, measured with a 4-byte `Copy` handle that has a hand-written `Clone`, rustc 1.100.1 on
aarch64 macOS (fat LTO, one codegen unit). The PGO build was trained on 3-element lists, then each idiom ran on
4,000-element lists:

| idiom | PGO vs plain |
| --- | --- |
| `to_vec()`, `Vec::clone`, `Box<[P]>::from(&[P])`, `to_vec` of `Option<P>` or `(P, u32)` | 5-12x slower |
| `extend_from_slice`, `extend(&slice)` | 5x slower |
| `extend(iter().copied())` onto an existing `Vec` (with or without `reserve`) | 5x slower |
| `resize` then `copy_from_slice` | 5x slower |
| `iter().copied().collect()`, `Vec::with_capacity` + `extend(iter().copied())` into an empty `Vec` | same as plain |
| `copy_from_slice` | same as plain (`memcpy`) |

2026-12-30, the same kind of test on arm64 Linux (Graviton4), with rustc 1.101.0 and 1.99.1: `to_vec()` is 19x slower
and `resize` then `copy_from_slice` 5-6x, but `extend_from_slice`, `extend(&slice)` and `extend(iter().copied())`
onto an existing `Vec` run as fast as in the plain build. The 5x in those two rows, and the next paragraph, are about
macOS.

`extend(iter().copied())` onto a `Vec` that already holds elements has no bounds check. It stays scalar for a
different reason: trained on short lists, the vectorizer judges the loop not worth it. So the safe fixes cover
`to_vec` and `clone` but not appending. A source lint can't tell a `P` slice from any other (315 `.to_vec()` and
226 `.extend_from_slice(` calls in `crates/*/src` on 2026-12-30), and Clippy's `disallowed_methods` can't select on
the element type.

## Upper bound: every copy a `memcpy`

Arm B adds `unsafe impl TrivialClone` for the five types above (`#![feature(trivial_clone)]`, built with
`RUSTC_BOOTSTRAP=tsrs_core`; an experiment, not shippable on stable). No call site changes, and every `to_vec`,
`clone`, `extend_from_slice` and `clone_from_slice` of those types becomes a `memcpy`. Arm A is the same commit
without the patch. Both arms ran the release workflow's full pipeline on `6fdd5f14` (#1131's head; the same
`crates/` as `6e021a5e`): their own instrumented build and `pgo-train.sh` training, PGO final build with line
tables, then `bolt.sh` with `BOLT_TSRS_ONLY=1`. Host: one AWS `m8g.4xlarge` (Graviton4, 16 vCPU), Ubuntu 24.04.
Every run was `tsrs -p <project> --noEmit --incremental false --pretty false` with default checkers, alternating
A/B with the order rotated each round, one process at a time. Values are B/A medians of per-pair ratios, with the
range in brackets. Every pair printed byte-identical output.

| project | pairs | A wall s | A instructions G | wall | CPU | instructions | peak RSS |
| --- | --- | --- | --- | --- | --- | --- | --- |
| xstate-main | 7 | 0.26 | 6.49 | 1.000 [1.000-1.000] | 1.003 [0.994-1.009] | 1.000 [0.998-1.000] | 1.004 |
| webpack | 7 | 0.42 | 11.90 | 1.000 [0.977-1.000] | 1.003 [0.998-1.010] | 1.000 [1.000-1.001] | 0.999 |
| t3code-server | 7 | 3.14 | 84.01 | 1.006 [0.997-1.016] | 1.004 [1.001-1.009] | 1.000 [0.999-1.001] | 0.998 |
| vscode | 7 | 3.36 | 89.95 | 1.006 [0.997-1.012] | 1.001 [0.999-1.007] | 1.000 [1.000-1.000] | 1.000 |
| opencode-core | 7 | 2.00 | 49.66 | 1.000 [0.990-1.015] | 1.002 [0.999-1.006] | 0.999 [0.999-1.000] | 0.997 |
| lobehub | 5 | 10.31 | 341.40 | 1.000 [0.995-1.005] | 1.001 [0.996-1.002] | 0.998 [0.997-0.998] | 1.000 |
| sentry | 5 | 3.64 | 114.80 | 1.003 [0.997-1.006] | 1.003 [1.000-1.004] | 0.998 [0.998-0.998] | 0.997 |
| type-fest | 5 | 2.44 | 66.45 | 0.996 [0.992-1.004] | 0.997 [0.995-0.999] | 0.996 [0.996-0.996] | 0.999 |

The instruction counts drop by 0.2-0.4% on lobehub, sentry and type-fest and stay within 0.1% elsewhere. CPU and
wall time move by under 0.6%, in both directions. Fixing only the hottest sites below would save less than this.

type-fest is `sindresorhus/type-fest` at `fb6bf5f0` after `npm install`; the other projects come from
`bench/projects.json`.

## Where the remaining copies run

`perf record -F 1999 -e cycles:u` on arm A's `tsrs.prebolt` (the same loops as the BOLT output), one run per
project. Each sample was symbolized with its inline chain (`llvm-symbolizer --inlining`). A sample counts when an
inlined std frame is `to_vec`, `extend_from_slice`, `clone_from_slice`, `spec_extend` or `extend_trusted` over a
plain or `Cloned`/`Copied` slice iterator, and its element type is one of the types above. Its site is the first
tsrs frame above it.

| project | copy-loop share of samples | top sites |
| --- | --- | --- |
| vscode | 0.11% | `instantiate_list` 0.02% |
| webpack | 0.14% | `instantiate_list` 0.05% |
| xstate-main | 0.18% | `append_declarations` 0.07% |
| t3code-server | 0.21% | `instantiate_list` 0.07%, `get_reference_member_type_arguments` 0.03% |
| sentry | 0.27% | `remove_redundant_literal_types` 0.08%, `instantiate_list` 0.06%, `append_index_info` 0.04% |
| opencode-core | 0.29% | `instantiate_list` 0.09%, `get_reference_member_type_arguments` 0.03% |
| lobehub | 0.41% | `remove_redundant_literal_types` 0.19%, `remove_string_literals_matched_by_template_literals` 0.09% |
| type-fest | 0.45% | `normalize` (tuple element spreads) 0.10%, `get_reference_member_type_arguments` 0.09%, `remove_redundant_literal_types` 0.06% |

Each of these copied a list once per call: `remove_redundant_literal_types` and
`remove_string_literals_matched_by_template_literals` took one `to_vec` and then `remove` (a `memmove`), until #1238.
`instantiate_list` copies when no element changes. Swapping the to_vec sites for `iter().copied().collect()`
would remove at most the shares above, less the `memcpy` that replaces them.

## Revisit when

A profile shows a `P` list copy repeated per element of a long list (the `insert_type` shape), or a copy loop
above about 1% of samples on a catalog project. Then fix that site with `iter().copied().collect()`, or with
`Vec::with_capacity` + `extend(iter().copied())` into a new `Vec`. Or `TrivialClone` (or a derive that grants it
without the `T: Clone` bound) becomes stable.
