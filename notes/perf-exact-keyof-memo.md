# An exact memo for `keyof` in the default mode

Measured 2026-12-26 against `91359a19` on a 10-core Apple M4 (macOS). Goal: less check time in the default mode, where
output must be tsgo's.

## Finding

mikro-orm took 54.4 G instructions on one checker in the default mode and 40.0 G with `--fast --noLazyMembers`, for
nearly the same number of instantiations. Switching the parts of the preset one at a time showed that the `keyof` memo
of #1368 made most of the difference. That memo was limited to `--fast`, because its rule for reusing a result (two
runs with the same instantiation count) does not prove that a hit does what tsgo would have done.

MikroORM's `RequiredEntityData` is an intersection of two mapped types with `as` clauses, distributed over a union of
entities. `keyof` instantiates the name type for every key each time it is asked, and it is asked for the same types
about 190,000 times.

## Change

`crates/tsrs_checker/src/keyofmemo.rs` memoizes `keyof` of mapped types with an `as` clause and of unions with at least
16 constituents under Go-compatible history. An entry is used once two runs agreed and the second one created nothing
and touched nothing outside itself; the module comment has the full list. Three conditions are not in the `--fast` memo:

- **Active mappers.** An instantiation found in the cache of a mapper that is active further out is not counted. Almost
  every run instantiates with the mapped type's own mapper, so refusing such runs left 158 hits. The entry now keeps
  the escaped mappers its run used, and a hit needs all of them inactive.
- **Depth.** A hit is taken at most as deep in the instantiation stack as the stored run, so it cannot hide the limit
  of 100.
- **Caller state.** Pushes on the type resolution stack, variance reliability flags and flow memo taint each keep a run
  out of the memo.

When a cached value is replaced (`forget_answers`: a relation result flips, or a resolved type or subtype reduction
changes), the memo drops every entry and trusts no run in progress. That costs mikro-orm 62 of its 190,156 hits.

A hit adds the run's instantiations to both counters. mikro-orm has a real TS2589 at the 5,000,000 limit
(`target-key-edge-cases.sqlite.test.ts`), which stays at its place.

## Numbers

Fat-LTO release builds with the same settings, interleaved after a warm-up. Instructions are single-threaded (median of
3), wall time and peak RSS use the default checkers (median of 5).

| project | instructions | change | wall | change | peak RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| mikro-orm | 54.19 -> 45.96 G | -15.20% | 1.64 -> 1.34 s | -18.3% | +0.10% |
| vscode | 70.98 -> 69.82 G | -1.63% | 1.79 -> 1.80 s | +0.6% | +0.16% |
| mui-docs | 30.88 -> 30.63 G | -0.82% | 0.98 -> 0.98 s | 0% | +0.05% |
| lobehub | 150.69 -> 149.53 G | -0.77% | 4.91 -> 4.93 s | +0.4% | +0.18% |

The other 18 projects are within -0.24% to +0.24% instructions and -1.15% to +0.66% peak RSS. Their wall times were read
to 10 ms, which is up to 7% of the small ones. vscode, mui-docs and lobehub have few hits, so part of their change may be
code layout. Geomean over 22 projects: -0.88% instructions, +0.03% peak RSS. Linux was not measured.

## Checks

- All 22 catalog projects: output and exit status identical to `main` with one checker, with the default checkers and with
  `--fast --singleThreaded`; files, symbols, types and instantiations identical with one checker.
- `TSRS_KEYOF_MEMO=shadow` on the same projects with one checker and with the default: every hit was computed again (more
  than 190,000 per mikro-orm run) and none differed. The conformance suite in shadow mode has no crash.
- Conformance with `--baselines all`: no failure. `fast_type_memos.rs` compares the memo with `TSRS_KEYOF_MEMO=0` and
  with shadow mode on its fixtures, two of which cross the TS2589 limit.

## Not done

The other two memos of #1368, measured in the default mode on mikro-orm with a non-LTO build: `is_generic_mapped_type`
-2.0% alone and -1.8% on top of the `keyof` memo; alias instantiations during member resolution -3.3%, but it changes the
number of types created.
