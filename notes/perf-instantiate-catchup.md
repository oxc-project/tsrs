# Instantiation, type mappers and cache keys on the catch-up base (measured, below the bar)

Base: `max/ts-catchup-1` @ 2e2d53594cd9. Measured on an m8g.4xlarge, release builds, single-threaded user-space
instructions on the 22 catalog projects, December 2026. Exact means the same instantiations, types and cache hits in
the same order: `--extendedDiagnostics` counts and output identical.

## Sizing: the sampled profile overstates this cluster

The instruction-sampled profiles (`perf record -e instructions:u`) put `instantiate_type_with_alias_worker` +
`PackedMap::insert` + `TypeMapper::map` at 4.9-9.3% self on the generic-heavy projects. Most of that is skid: samples
land on the instructions after the hash table's control-group load and the first load of a cold type. callgrind
(exact counts, `valgrind --tool=callgrind` of the release binary, one checker) on the base:

| | mikro-orm (47.8 G) | formbricks-web (35.7 G) | cal-diy (25.7 G) |
| --- | ---: | ---: | ---: |
| worker, its own lines | 2.31% | 1.17% | 1.57% |
| worker, inlined `Vec` push/pop | 0.81% | 0.44% | 0.56% |
| worker, active-mapper scan | 0.55% | 0.27% | 0.35% |
| `TypeMapper::map` | 1.56% | 1.00% | 0.92% |
| `KeyBuilder::write_types` | 0.42% | | 0.28% |
| `get_conditional_type_instantiation_ex` | 0.12% | | |

The worker costs about 100 instructions per call (mikro-orm: 19.5M calls; 41% with a mapper that was not active,
44% a miss in an active mapper's cache, 16% a hit; when the mapper is active it is the top of the stack in 99.8% of
calls). 19 of those are its prologue and epilogue: its frame is large because `instantiate_type_worker` and
`get_object_type_instantiation` are inlined into it. `TypeMapper::map` costs ~23 per call, almost all prologue,
kind dispatch and epilogue: the simple and array arms themselves are a compare or a short scan.

## What changed (three commits)

1. `TypeMapper::map` is `#[inline]` and maps simple and plain array mappers itself (they call nothing, so no frame);
   the other kinds go to `map_other` (`#[inline(never)]`, the previous body).
2. `KeyBuilder::write_types` writes the length and the ids with one bounds check when the list fits the inline buffer
   (`as_chunks_mut::<4>`); the same bytes as before, so the same keys. Instantiation keys of long type-argument lists
   (mikro-orm: 502K keys, ~270 instructions each) were the main user.
3. The active-mapper caches stay in place by depth (`active_type_mappers_caches[i]` belongs to `active_mappers[i]`;
   the ones past the stack are cleared spares), as Go keeps them in the slice capacity, instead of moving each
   32-byte table between the active list and a free list on every push and pop of a mapper.

## Results (release)

`final.sh` on 4268ce26 (the three commits), against the base:

| | geomean | range |
| --- | --- | --- |
| default instructions | 0.99522 | 0.98548 (drizzle-orm) .. 0.99931 (Compiler-Unions); mikro-orm 0.98969, cal-diy 0.99209, lobehub 0.99220 |
| `--fast` instructions | 0.99489 | 0.98487 (drizzle-orm) .. 0.99931 (Compiler-Unions); mikro-orm 0.98596 |
| peak RSS (default, serial) | +0.01% | worst Compiler-Unions +0.28% (58.5 MB, +164 KB) |
| peak RSS (`--fast`, serial) | -0.01% | worst Compiler-Unions +0.50% |

All 22 projects below 1 in both modes. Output identical at 1 and 4 checkers in both modes; `--extendedDiagnostics`
counts identical in both modes. Conformance 13732 pass, 0 diffs, no new failures (base the same); integration tests
no new failures; clippy and the source lint pass. Per step (release A/B, default): change 1 alone 0.99732 (all gates
passed on its own), + 2 0.99672, + 3 0.99514; run to run the same binaries differ by about 0.02%.

callgrind on formbricks-web after the three: the worker is 1.16% + 0.30% (scan) + 0.30% (`Vec`), `map_other` 0.43%.

## Measured and rejected

All release A/B, single-threaded instructions, 22 projects, against the base (each "on top" is relative to the
stack below it):

- Type parameters under a mapper that needs no checker (simple, array, array-to-single, merged of those) skip the
  active-mapper and instantiation stacks (nothing can read them while such a mapper maps) and search the active cache
  once (`get_or_insert`): 0.99986 with the fast path in the worker, 1.00000 with it in its own function. Exact, and
  it removes ~50 instructions from ~30% of the worker's calls, but the bigger worker made LLVM stop inlining
  `get_object_type_instantiation` into it, and supabase-studio (71% of its instantiations are active-cache misses of
  non-type-parameters) lost 0.6%. Routed from the inline `instantiate_type_with_alias` wrapper to a small function on
  top of change 1: 0.99748 against 0.99732 (mikro-orm and drizzle-orm gain, lobehub and supabase-studio lose: the
  wrapper is inlined at hundreds of call sites). In the worker with `#[inline(always)]` on
  `get_object_type_instantiation`, on top of 1-3: 0.99745 against 0.99514.
- Mapping type parameters in the worker and `instantiate_type_worker` out of line, on top of change 1: 0.99967
  against 0.99732. Every other kind of instantiation pays a second frame.
- `map_other` for merged and composite mappers only, in a small frame, with the rare kinds in a third function, on
  top of 1-3: 0.99519 against 0.99507 (noise; lobehub -0.14%, others +0.01-0.08%).
- Not coded: an uninitialized `KeyBuilder` buffer (~8 instructions per key, ~2M keys on mikro-orm: 0.03%, needs
  unsafe); a per-mapper "active" bit to skip the active-mapper scan for new mappers (0.1-0.3%, a new invariant on
  mappers, and frozen shared-graph mappers cannot be written); packed union and intersection keys (lane unionbuild).

## Verdict

-0.48% default, -0.51% `--fast`, peak RSS unchanged, for about 40 lines of checker code with no unsafe and no new
cache or invariant (change 3 removes a field). Below the hunt's -1% bar. What is left in this cluster is the worker's
per-call bookkeeping (prologue, active-mapper scan, stack pushes, one or two cache searches), which Go does too, and
whose removal for the commonest calls is eaten by LLVM's inlining of the worker in this build. The three changes are
independent and each is exact; 1 and 2 are the cheapest to take.
