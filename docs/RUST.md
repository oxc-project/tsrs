# Rust practices

`docs/PORTING.md` says how Go becomes Rust. This file says what the Rust must not do, how that is checked, and which
performance techniques are in place, rejected or untried.

The Clippy baseline follows oxc's `all`, `pedantic`, `complexity`, `nursery`, and `cargo` groups, with the
remaining global exceptions documented in `Cargo.toml`. The port keeps the Go source's API structure, vocabulary, numeric
domains, and control-flow shape where changing them would obscure parity, so `Cargo.toml` documents the additional
active exceptions. The stricter rules below target costs and risks that a port can introduce: copies, allocations,
argument passing, hash iteration order, threading, and `unsafe`. They draw on Bun, oxc, Rolldown, rust-analyzer, Ruff
and ty, Biome, Turborepo, and swc. Where a rule copies one of them, it says which.

Rust naming lints are denied: types and traits use UpperCamelCase, functions and fields use snake_case, and constants
and statics use SCREAMING_SNAKE_CASE. Bitflags types and constants keep their upstream names. Upstream acronym spellings
remain (`ID`, `APIState`, `JSX`), with local reasoned Clippy expectations where needed. Serialized names, diagnostics
and native ABI symbols keep their upstream spelling.

## Clippy

```sh
cargo clippy --all-targets --config 'build.warnings="deny"'
```

`[workspace.lints.clippy]` in `Cargo.toml` and `clippy.toml` turn on the oxc baseline and the project-specific strict
lints, all at `deny`. The command also rejects ordinary compiler warnings. There is no findings baseline:
the command above must be clean before a change lands (CI runs it in the `lint` job).

When it fails:

- Fix the finding. `cargo +<toolchain> clippy -p <crate>` shows clippy's suggestion.
- If the flagged code is intended, put `#[expect(clippy::<lint>, reason = "...")]` on the smallest item or statement
  that covers it. The reason is for the next reader; for `inline_always` and the unchecked operations it cites the
  measurement. Use `#[expect]`, not `#[allow]`: it warns once the lint stops firing, so a suppression cannot outlive
  its cause. A bare `#[allow]` is itself a finding.

Details:

- Findings depend on the Clippy version, so `rust-toolchain.toml` pins it everywhere.
- Run from the repository root, where Cargo selects every workspace crate by default. The command covers all
  targets, including tests and examples. The Fourslash task package is included; the upstream Go suite runs
  through `tools/go-fourslash` without generating Rust fixtures.
- Also check `--all-features` when changing lint policy. It enables `plain-ptrs`, so check optional features with
  compressed pointers separately. These scopes include profiling tools and both pointer representations.
- Published crates inherit crates.io metadata from the workspace and declare a description. Benchmarks, test support,
  task crates and WebAssembly stay `publish = false`. See [crate releases](RELEASING_CRATES.md).
- Generated Rust is linted; fix its generator when Clippy finds something. When generated code intentionally needs
  an exception, emit the smallest reasoned `#[expect]` from the generator.
- `dead_code`, `unused_imports`, `unused_variables`, `unused_mut` and `unsafe_op_in_unsafe_fn` are ordinary compiler
  warnings, which `build.warnings=deny` rejects.

## Upgrading Rust

`Cargo.toml` declares the same MSRV that `rust-toolchain.toml` pins for local builds, CI, clippy, the bench and
releases; every workspace crate inherits it and every workflow installs it. Floating stable would change the
compiler under the bench every six weeks, and the regression flag would blame whichever pull request merged next.
An upgrade is a pull request of its own:

1. Change `rust-version` in `Cargo.toml` and `channel` in `rust-toolchain.toml` together.
2. Fix what the new compiler rejects (CI sets Cargo's `build.warnings=deny`).
3. Run the full Clippy command above on macOS and Linux and fix every new finding.
4. Measure the instruction and peak-memory change per project before and after the upgrade and put it in the pull
   request. Use the [benchmark workflow or local tools](../bench/README.md#ci-and-retained-data) to collect the
   measurements (`node bench/bench.mjs regressions` sees the rustc change and flags nothing).
5. Release builds use the same version; run the `Release` workflow by hand (`dry_run` on) to check them.

## Source checks

Compiler libraries forbid unsafe code at the crate root. Libraries that implement the allocator,
platform bindings or native transports deny unsafe code by default and mark their exceptions with
`#[expect(unsafe_code, reason = "...")]`. Keep the exception on the function that crosses the
boundary or on the module implementing the boundary. Each operation still needs its safety argument.

`tools/lint/source.mjs` (CI: the `lint` job; after Bun's `test/internal/source-lints/`) checks six things
clippy cannot express:

- **`unsafe impl Send` / `Sync`.** `tools/lint/send_sync.tsv` lists all of them. Adding or removing
  one fails until `tools/lint/source.mjs --update` records it, so every new cross-thread escape is a reviewed line in a
  diff. Sharing `P<'db, T>` requires `T: Sync`. Check any hidden payload as well as the header, and verify
  that the region outlives all readers (PORTING.md, "Threading").
- **Weakened atomic orderings.** A `Relaxed`, `Acquire`, `Release` or `AcqRel` needs a `//` comment on its line or in
  the three lines above saying why the ordering is enough (Bun: "default to seq_cst and comment any weakened
  ordering"). `tools/lint/atomics.tsv` limits the number of uncommented orderings per file.
- **Reusing arena records.** Keep an initialized record in its original allocator and use a private,
  typed token to identify it. Only a completed operation may return a token. Escaped and frozen
  records stay live. The allocator keeps the original destructor. The checkpoint and rewind
  operations and raw block and slice frees have been removed. Source lint still guards against
  freeing protected reference parameters. Miri checks scratch release, parser speculation and
  the lifetime of cached file indexes.
- **Borrowed fixtures.** Clippy rejects `Box::leak`, `String::leak` and `Vec::leak` in libraries and integration
  tests. Borrow the fixture for the test or share ownership with workers that can outlive the call.
- **Every `unsafe` site and lifetime escape.** `tools/lint/unsafe_sites.tsv` lists each `unsafe` block, `unsafe fn`,
  `unsafe impl`, `unsafe extern`, `Box::leak`, `Box::from_raw`, `mem::forget`, `transmute` and `assume_static`
  keyed by file, enclosing item, kind and the first line of its `SAFETY` comment. The inventory tracks
  a class (`boundary`, `core-allocator`, `ownership`, `logic`, `test`), a verdict (`keep`,
  `safe-api-possible`, `defect-risk`) and a note. Run `tools/lint/source.mjs --update` after adding or removing
  a site. It preserves existing reviews. New rows start with `unknown` and fail the check until reviewed.
  See `notes/unsafe-audit.md` (issue #646) and `notes/safe-storage-migration.md`.
- **Test layout.** Each crate has one test binary, `tests/integration/main.rs`, so `cargo test` compiles no unit-test
  harness per crate. A `[lib]` or `[[bin]]` without `test = false`, a `.rs` file directly under `tests/` (unless the
  crate's test target has `harness = false`), and `#[test]`, `#[cfg(test)]` or `cfg!(test)` in `src` fail: with
  `test = false` a unit test would never run. tsrs_wasm is exempt; it is cdylib only, so no integration test can
  link it.
- **Referenced-project content mappers.** A crate outside `tsrs_compiler` that uses `use_source_of_project_reference`
  must open content mappers through `tsrs_compiler::new_content_mapper_projects` instead of constructing a
  single-config `ProjectSpec` directly (issue #1429).
- **Core count.** `tsrs_compiler`, `tsrs_execute` and `tsrs_lint` must ask `tsrs_core::cores::available` how many cores
  there are, not `std::thread::available_parallelism`, which rounds a container's CPU limit down: the build's checker
  budget once counted one core where each project started a checker for each of two.

The other source checks cover `crates/*/src` and `tasks/*/src`. Test files and generated files are not scanned.

## What the lints check

| Group | Lints | Why |
| --- | --- | --- |
| Bugs | clippy's `correctness` and `suspicious` groups | Almost always real mistakes (`never_loop`, `mut_from_ref`, `uninit_vec`). rust-analyzer denies `correctness`. |
| Performance | clippy's `perf` group | Known slower forms: two hash lookups where `entry` does one, `Box<Vec<T>>`, a large `Err` type. rust-analyzer denies `perf`. |
| Clones | `redundant_clone`, `clone_on_copy`, `implicit_clone`, `clone_on_ref_ptr`, `assigning_clones`, `cloned_instead_of_copied` | Go copies pointers; a port turns many of those into `.clone()`. With these on, a `.clone()` that remains is a real copy, and a reference-count bump reads `Arc::clone(&x)`, which matters on the paths the checker threads share. Bun, oxc, Rolldown, Ruff, Biome. |
| Allocations | `format_push_string`, `inefficient_to_string`, `needless_collect`, `unnecessary_box_returns`, `rc_buffer`, `vec_box`, `stable_sort_primitive` | A temporary `String`, `Vec` or `Box` that the code did not need. Bun, oxc, Biome. |
| Arguments and stack | `needless_pass_by_value`, `trivially_copy_pass_by_ref`, `large_types_passed_by_value`, `large_stack_arrays`, `large_stack_frames`, `inline_always` | The signature table in PORTING.md, checked: `&str` and `&[T]` in, small `Copy` values by value. `#[inline(always)]` needs a measurement, as in oxc, where each one carries `#[expect(clippy::inline_always)]` and a comment. Bun, Biome. |
| Helper signatures | `unused_self`, `self_only_used_in_recursion`, `needless_pass_by_ref_mut`, `unnecessary_wraps` | Helpers only request the receiver, mutability and optional or fallible result they need; recursive helpers that never access instance state are associated functions. Required callback and interface signatures use a local, reasoned `#[expect]`. |
| Branches | `single_match`, `single_match_else`, `redundant_else`, `collapsible_match`, `if_same_then_else`, `return_and_then` | Simplify branches while preserving the Go source's evaluation order and side effects; propagate absent optional results with `?` at return sites. |
| Hashing | `disallowed_types` (`std::collections::HashMap` / `HashSet`), `set_contains_or_insert`, `zero_sized_map_values`, `iter_over_hash_type` | PORTING.md already requires `FxHashMap`; std's maps use SipHash. `iter_over_hash_type` flags iterating a hash map or set: the order must never reach a diagnostic or emitted text (sort, or use `OrderedMap`). oxc, Rolldown, rust-analyzer, Bun ban the std maps; Ruff uses `iter_over_hash_type`. |
| Locks and threads | `mutex_atomic`, `mutex_integer`, `rc_mutex`, `significant_drop_in_scrutinee`, `non_send_fields_in_send_ty` | A mutex around a flag or counter, a lock guard held across a whole `match`, and every new `unsafe impl Send` over non-`Send` fields (the "by decree" impls in PORTING.md "Threading") becomes a reviewed line. |
| `unsafe` | `undocumented_unsafe_blocks`, `missing_safety_doc`, `unsafe_op_in_unsafe_fn`, `ptr_as_ptr`, `ptr_cast_constness`, `ref_as_ptr`, `borrow_as_ptr`, `cast_ptr_alignment`, `as_ptr_cast_mut`, `transmute_ptr_to_ptr`, `mem_forget`, `disallowed_methods` | Every `unsafe` block states its invariant in a `// SAFETY:` comment. Pointer casts use the forms that cannot change mutability or type by accident. `clippy.toml` lists the unchecked operations (`get_unchecked`, `unwrap_unchecked`, `unreachable_unchecked`, `from_utf8_unchecked`): each needs a reason that cites a measurement. `tools/lint/unsafe_sites.tsv` lists every site with a class and a verdict ("Source checks"). Bun, oxc, rust-analyzer. |
| Leftovers | `dbg_macro`, `todo`, `unimplemented`, `disallowed_macros`, `allow_attributes`, `allow_attributes_without_reason` | Debugging output and placeholders do not land; suppressions are `#[expect]` with a reason. Bun, oxc and Rolldown have all of the first three; rust-analyzer, Ruff and Biome have `dbg_macro`. |
| Literals | `needless_raw_strings` | An `r` prefix means the text has a backslash or a quote. |
| Test assertions | `assertions_on_result_states` | `r.unwrap()` and `r.unwrap_err()` print the value a failed test got; `assert!(r.is_ok())` and `assert!(r.is_err())` do not. |
| Unused code | `dead_code`, `unused_imports`, `unused_variables`, `unused_mut` (rustc) | Clippy denies unused code in its scope; ordinary compiler warnings are denied in every CI build. Unused variables were not prefixed with `_` in bulk: in a port an unused parameter can mean the Rust code dropped something the Go code uses, so each was checked against Go. Bun denies `dead_code`. |
| Imports | `redundant_imports` (rustc) | An import of a name that a glob import or the prelude already brings in. |

Global exceptions beyond oxc's list are limited to active Go-port patterns documented in `Cargo.toml`: Go-shaped
visibility and signatures, checked numeric-domain crossings, source-order control flow and declarations, and names
that mirror Go or protocol APIs. `unwrap_used` remains off because Go's nil dereference is a panic too. `or_fun_call`
stays on oxc's allowlist: changing eager `unwrap_or(f())` evaluation can change type or symbol IDs and output order.
`print_stdout` and `print_stderr` remain allowed because compiler, CLI, and test-runner output is their interface.

## Rules that only review checks

1. **A performance claim comes with numbers.** Instructions retired and peak RSS, before and after, same machine,
   one checker and the default: `/usr/bin/time -l` on macOS, `perf stat` on Linux. Wall time on a shared machine is
   noise. Put them in the pull request. (Bun: "Performance claims need numbers ... must not regress ANY measured case".)
2. **Build settings are measurements, not defaults.** `[profile.release]` (fat LTO, one codegen unit, PGO:
   `notes/perf-pgo.md`), mimalloc, transparent huge pages for the arena on Linux (`notes/linux-perf.md`,
   `notes/linux-x86-round.md`), 32-bit handles (`notes/mem-pointer-compression.md`). Change one only with a
   measurement. (Bun: "Never change optimization levels,
   LTO modes, or tuning knobs assuming higher is better — existing settings encode prior measurements.")
3. **Arena struct sizes are pinned.** A type with one instance per node, symbol, type, signature or link has
   `const _: () = assert!(std::mem::size_of::<T>() == N);` next to it. A change that edits `N` states the old and new
   size and exercises the affected ownership paths (`docs/DEBUGGING.md`, "Arena recycling checks"). (oxc generates
   these for every AST type; ty pins `Type` at 16 bytes; rust-analyzer pins `TypeRef`.)
4. **Integers express their domain.** Source byte positions and offsets are `u32`, collection indexes/counts are
   `usize`, and bit sets use unsigned storage. An absent value is `Option`, directional or otherwise genuinely
   negative state is a named enum, and comparators return `Ordering`. Signed protocol/FFI integers stay signed only
   at the boundary and are validated before entering these internal domains.
4. **Return what is stored; allocate once.** Where Go returns a stored slice or string, return a slice
   or string borrowed from the owner (`notes/cpu-checker.md` changes 6 to 8 found such copies by profiling:
   304.9 G -> 296.3 G instructions; per-call copies of names and lists were found the same way). When a hot path changes,
   measure instructions retired and peak RSS. In a recursive collector, pass an accumulator instead of returning a
   collection per level (rust-analyzer style guide, "Premature Pessimization").
5. **Comparators are total orders.** Rust's `sort_by` may panic on a comparator that is not one; Go's does not.
   Where the Go comparator is not total, complete it with a tie-breaker (`notes/lsp-memfix.md`).
6. **Slow paths are split out.** The rare branch of a hot function goes into a `#[cold]` function so the common
   path does not pay for the rare one (`notes/perf-parse.md` changes 6 to 8; oxc builds parser diagnostics in a `#[cold]`
   function).
7. **A complexity claim is checked by doubling the input.** "Linear now" or "no longer quadratic" comes with the
   measurement at N and 2N and the ratio (Bun: "Verify complexity claims by doubling inputs and reporting the ratio").
8. **Preconditions are assertions, not prose.** A helper's documented precondition becomes a `debug_assert!` at its
   head (an `assert!` when breaking it would corrupt memory); a comment cannot fail (Bun: "Encode documented
   preconditions as debug assertions rather than prose").

## Techniques

The [fast preset](USAGE.md#performance-options) (`--fast` or `TSRS_FAST=1`) opts into adaptive scheduling, lazy
checker members, additional checker caches and eligible memory-saving modes. The table below records techniques
and their historical measurements; it does not mean every technique runs with the reference-default settings.
Build-level optimizations, arena layouts and behavior-preserving optimizations remain enabled in both modes.

In place:

| Technique | Evidence here | Also in |
| --- | --- | --- |
| Fat LTO, one codegen unit, PGO for release binaries | `notes/perf-pgo.md`: -13.5% instructions with PGO; fat LTO alone about -2% | oxc, Rolldown, swc (fat); Ruff (fat, PGO); Turborepo, rust-analyzer (thin) |
| ThinLTO for the PGO instrumented build, through RUSTFLAGS so Cargo's profile and symbol metadata stay identical to the final fat-LTO build | `notes/perf-pgo.md`, 2026-10-10: recording build -37.5%, paired PGO comparison pipeline -18.5%; matching metadata and test outcomes, no consistent runtime regression observed | Charlie Marsh's PGO training-build experiment |
| BOLT on top of PGO for the Linux release binaries (`.github/scripts/bolt.sh`, gates run on the BOLT-optimized glibc binaries) | `notes/perf-build-level.md`: -2.7% / -3.2% / -1.0% wall at 1 / 4 / 8 checkers on the 38k-file codebase, -3.4 to -4.0% on vscode; instruction-cache misses -20%. PGO and BOLT on musl: `notes/perf-musl-pgo-bolt.md` | rustc (its Linux toolchain builds), CPython (`--enable-bolt`) |
| mimalloc as the global allocator | `notes/perf-build-level.md`: mimalloc v3 beats mimalloc v2, jemalloc and glibc by 3-14% wall; `notes/perf-mimalloc-safe.md` | oxc, Rolldown, Turborepo, Bun |
| Borrowed graphs, typed writers and scoped workers | [Memory model](PORTING.md#memory-model-the-important-part), [migration measurements](../notes/safe-storage-migration.md) | oxc and Bun (arenas with no `Drop`) |
| Compressed handles with a niche (`Option<P<'db, T>>` is 4 bytes on compressed targets) | `notes/mem-pointer-compression.md`: -14 to -15% peak memory, +6.5% instructions | oxc and Ruff (`NonMax`/`NonZero` u32 ids), Bun (`StoreRef`) |
| Packed layouts with size assertions | `notes/mem-layout3.md`, `mem-round2.md`, `mem-round3.md`, `mem-small.md` | oxc, ty, rust-analyzer, Bun |
| Fx hashing everywhere | `notes/perf-checker-cpu2.md` | oxc, Rolldown, Ruff, rust-analyzer |
| Inline small vectors for the checker's temporary union filters, applicable index signatures and union-merge metadata | `notes/data-structure-review.md`: four buffers with four inline handles; `notes/data-structure-followups.md`: three merge buffers with four inline indexes, allocation census and paired catalog measurements. Wall time and RSS are mixed | smallvec in oxc, Rolldown, Ruff, Bun |
| Inline bit vector for temporary inference-match flags | `notes/data-structure-followups.md`: `smallbitvec` keeps up to 62 flags inline on 64-bit targets and spills larger lists; two catalog batches confirm instruction reductions, with mixed wall time and RSS | servo/smallbitvec |
| Lazy groups of eight concurrent-cache shards, retaining 64 logical shards and std RwLock poisoning; 64-value generic link-store chunks | `notes/data-structure-redesigns.md`: native empty SyncMap storage changes from a 16-byte header plus 3,072 eager heap bytes to a 128-byte header with no heap allocation. Combined catalog comparison: paired single-checker instruction reductions repeat on 16/18 fast and 15/18 reference projects; pooled default-checker RSS medians fall 1.16% / 0.51%, with mixed wall time. Stable arena addresses and shard distribution are preserved | std OnceLock, hashbrown |
| Fx-hashed ordered watcher event batches | `notes/data-structure-redesigns.md`: two reversed-order five-pair batches on public vscode paths reduce watcher instructions by 1.7–1.8%, preserving callback order; wall time and RSS are mixed | existing core OrderedMap/indexmap |
| Lazy members, line maps and rare-field tails | `notes/lazy-members.md`, `notes/mem-lazy.md` | |
| `#[cold]` slow-path splits | `notes/perf-parse.md` changes 6 to 8: parse instructions 16.66 G -> 15.07 G | oxc, Bun |
| Instruction counts and peak memory, with advisory Seabed reports | `bench/README.md` "Regression flag": single-threaded tsrs repeats to about 0.001% (instructions) and under 0.4% (peak RSS); local tools remain available, while `.github/workflows/benchmark.yml` gates measurements through Clef, builds release artifacts once, and shards Seabed instruction counts and estimated cycles alongside PR comparisons. Cross-compiler reports require manual dispatch and remain in workflow artifacts without opening update PRs. The saved `.yml.bak` regression workflows remain disabled | Seabed in oxc; CodSpeed in Rolldown, Ruff, Biome, swc (simulated counts); Ruff's PR memory report |
| Generated-code freshness check | `tools/gen-check.sh` (run locally) re-runs the eight generators and fails on a diff; it found two hand edits the generators no longer reproduced | oxc, Ruff, rust-analyzer |
| Unused-dependency checks in CI | `.github/workflows/autofix.yml` runs cargo-shear, updates the lock file after fixes, and rejects pending fixes in merge groups | oxc, Rolldown, Ruff, rust-analyzer |
| Debug assertions and overflow checks in CI's optimized `ci` profile | Workspace tests, conformance, regressions, determinism and ThreadSanitizer run with them. On an arm64 macOS host, the conformance gate took 77.1 s against 60.2 s without them and regressions 6.9 s against 5.2 s, with identical result lists | oxc (`[profile.coverage]`) |
| Differential parser fuzzing | `tools/fuzz/parser.mjs` mutates conformance files and compares the AST hashes of the Go and Rust oracles (`tools/oracle/ast`); the nightly 200,000-mutant workflow is disabled as [fuzz.yml.bak](../.github/workflows/fuzz.yml.bak), while the local tool remains available. First 320,000 mutants: no divergence, no crash (inputs kept valid UTF-8; invalid UTF-8 is read lossily on purpose) | Ruff (`cargo fuzz` on its parser) |
| Frame pointers for profiling | `docs/DEBUGGING.md` "Profiling": a `dist` build with `-C force-frame-pointers=yes` for samply / `perf` on Linux (Apple arm64 always keeps them) | Bun |
| Transparent huge pages for the arena and large one-shot heaps on Linux: large thread-arena chunks 2 MiB-aligned and advised with `MADV_HUGEPAGE`. `mimalloc-safe` is built without `no_thp` so startup never calls `prctl(PR_SET_THP_DISABLE, 1)`; every mimalloc binary installs `tsrs_core::install_mimalloc_heap_policy!`, keeping test/bench/oracle binaries, short commands, small and medium builds, `--watch`, `--lsp` and `--api` on 4 KiB heap pages (256 MiB starter arena in `tsrs`), while large one-shot CLI compiles switch `Arena 1+` to `allow_thp = 2` (`TSRS_HUGE_HEAP_PAGES=0` restores a 4 KiB heap everywhere without disabling arena THP; active huge heap pages add up to about 6% memory on large builds, and up to 10% for several builds at once). Lint runs (`tsrs --lint`, `tsrs-lint`) keep huge heap pages from the start as before | `notes/linux-x86-round.md`: 2-6% less wall time, 21-48x fewer page faults; `notes/linux-perf.md`: THP off costs 11-12%; `notes/mem-no-thp.md`: historical 64-vCPU baseline when heap THP added +1.2 GiB on vscode (since shrunk ~4x) | mimalloc (advises its own OS memory when `allow_thp > 0`) |
| Checking a heavy declaration file in statement ranges on several checkers (`crates/tsrs_compiler/src/splitcheck.rs`): stealing moves whole files, so a file costing more than a checker's share is the pass's tail; the type-check pass splits a checked declaration file of at least 40% of a share whose top-level statements are all declarations, and the owner merges the ranges' diagnostics | `notes/perf-next-heavy-files.md`: next-packages-next check phase 0.40 -> 0.12 s at 32 checkers, 0.40 -> 0.17 s at 16, 0.40 -> 0.29 s at 8 on 64 vCPUs, output byte-identical; +1.4-4.5% instructions on otherwise idle checkers, none single-threaded | |
| Historical leaf reclamation experiment. The compiler tracks candidates under a memory target or on explicit request. It keeps syntax and symbols until the file graph drops. See [safe storage](../notes/safe-storage-migration.md). | `notes/mem-free-leaf-files.md`, `notes/mem-leaf-regions-cost.md`: byte-identical output; vscode -13 to -16% peak RSS at 1-8 checkers on the 8-vCPU runner for 0-1.5% wall time, -11% at 16 checkers on 64 vCPUs for under 1%, -12 to -14% footprint on macOS; other projects -1 to -5%. At 32 checkers +2.4-3.9% wall time (each give-back flushes the TLB of every core running a checker), so off there by default; regions for every file cost 6-9%. Huge-page region slabs (half the memory win) and pre-faulted slabs measured and rejected; at 32 checkers, giving back from another thread, single-page-flush-sized calls, larger batches and holding short spans until the pass ends measured and rejected too (`notes/mem-leaf-regions-32.md`: the cost is the flush interrupts on every checker core, and freeing without any give-back already costs 0.3-2% there, against 0.9-3.8% with them) | Bun (`free_tree`) |

Measured and rejected (do not retry without new evidence): explicit huge pages on top of mimalloc's, pre-faulting and
mmap'd arena chunks without advice (`notes/linux-perf.md`; the compressed arena's reservation is not mimalloc memory and
needs the advice: `notes/linux-x86-round.md`); global identifier interning (`notes/mem-round2.md`: parse +9% time); rolling back whole
regions of speculative work (`notes/mem-overload-rollback.md`); bump regions per inference scope
(`notes/mem-scoped-arenas.md`: 25 to 50% of scopes keep something reachable). Restructuring generic
callbacks to cut monomorphization (`notes/monomorphization-audit.md`: closures are 3.6% of the checker's LLVM IR, the
largest tsrs generic `filter_type` 1.1%, on a hot path). A target CPU above the x86-64 baseline
(`notes/linux-x86-round.md`: `x86-64-v3` takes 1-2% more cycles, `v2` changes nothing). PGO hot/cold text grouping
(`-z keep-text-section-prefix`; `notes/perf-probes-2026-10-05.md`: about 0.5% more cycles on every project).
Identifiers that carry their hash (same note: all Fx hashing is 0.7-1.4% of instructions, not worth a hash field on
every name). Build-level options on top of PGO (`notes/perf-build-level.md`, Linux x86-64): text on 2 MiB pages (BOLT
`-hugify`; instruction page walks are 1.2-1.5% of cycles and it gains nothing measurable over BOLT alone);
`panic = "abort"` (it crashed until `notes/fix-arena-recycle-uaf.md`, and it would also need a CLI-only
binary); mimalloc v2, jemalloc and glibc malloc instead of mimalloc v3 (3-14% slower, 3-7% less peak memory);
THP off for the whole process (`MIMALLOC_ALLOW_THP=0`, which also drops the arena's huge pages: +4-10% check time at
4 checkers, `notes/mem-no-thp.md`); releasing memory before the exit to shorten the kernel's teardown (an arena
`munmap` cost 3 ms and moved the ~15 ms teardown within noise, `madvise` from 16 threads was slower than one
`munmap`; `notes/perf-front-end-fixed-costs.md`);
`opt-level = "s"` for the language-server, API and emit crates (`.text` -6%, speed unchanged); adding vscode at eight
checkers to the PGO training (-3% instructions, cycles unchanged).

Not tried. Each needs a measurement before it is adopted; none is applied yet:

| Candidate | Who does it | What it would give | What it needs |
| --- | --- | --- | --- |
| Allocation-count snapshot gate | oxc `tasks/track_memory_allocations` (`cargo allocs`, then `git diff --exit-code` in CI), Rolldown | A stray heap allocation on a hot path becomes a diff in a checked-in snapshot. Counts are exact on one thread. | A fixed corpus, one checker, and a new allocation-counting tool. |
| Miri on all of `tsrs_core` | oxc (strict provenance, allocator and AST crates), rust-analyzer (`intern`), Bun (tree borrows, 17 crates) | Soundness of the handle and region code, where a third of the `unsafe` is. The arena lifetime, parser ownership and strict-provenance checker payload checks run in `.github/workflows/miri.yml` (`notes/fix-arena-recycle-uaf.md`). | Nightly with strict provenance. Run both default and `--features plain-ptrs`. Miri uses an aligned backing allocation for the compressed reservation. |
| A symbol order file at link time | Bun (order file from a function-entry trace) | Part of BOLT's gain without a post-link step, on every platform. | A function-entry trace and `-Wl,--symbol-ordering-file` / `-order_file`. |
| Arena-backed temporaries | oxc (arena `Vec` and `HashMap`), Bun (hashbrown on its arenas through `allocator-api2`, the stable stand-in for the nightly `Allocator` API) | Scratch vectors and maps skip malloc and free. | A scratch allocator whose reset point is provable; scope regions were rejected (above), so per-call scratch is the experiment. |
| Inline small vectors beyond the measured checker buffers | `smallvec` in oxc, Rolldown, Ruff, Bun | No heap allocation for short temporaries. | A size/allocation profile and whole-project measurements for each additional site; `notes/data-structure-review.md` and `notes/data-structure-followups.md` cover the seven adopted buffers and rejected trials. |
| Call-graph lints | mordant, used by Bun with a per-file baseline, advisory there | `forbidden_reach` ("nothing reachable from this function may allocate"), `generic_body_not_generic` (code compiled again per type for no reason). | A nightly with `rustc-dev` that compiles the workspace. |
| Dependency policy checks in CI | cargo-deny (oxc, Ruff, Biome, swc) | `deny.toml` exists but no job runs it. | A CI step. |

Not pursued: a binary-size check (Bun fails a pull request that grows the binary by more than 0.5 MB); size is not a
goal here (owner decision, 2026-10-05).

Does not transfer: nightly-only flags (Bun's `-Zbuild-std`, `-Zlocation-detail=none`, `-Zshare-generics`; the release
toolchain is stable), a single borrow lifetime for the entire graph (edits share records across versions), oxc's
compile-time ban on `Drop` types in the arena (arena objects here own `Vec`s and maps on purpose).
