# Building unions and intersections on the 7.1 nightly catch-up (2026-12-03)

Base: `max/ts-catchup-1` at 2e2d53594cd9. Branch `max/perf-unionbuild`. Every change keeps Go's algorithm: the same
types are created in the same order, so default-mode `--extendedDiagnostics` counts are identical.

## Result

Release build, single-threaded user-space instructions, all 22 catalog projects, candidate / base, m8g.4xlarge:

| | geomean | range |
| --- | --- | --- |
| default | 0.98846 | lobehub 0.891 to next-root 0.998; all 22 below 1 |
| `--fast` | 0.99038 | |
| peak RSS, default / `--fast` | +0.13% / +0.06% | worst Compiler-Unions +0.63% (+370 KiB) |

Peak RSS is flat within noise: text grew 7 KB; on the small projects RSS repeats to +-40 KiB per binary, but screen
builds of the same commits move it +-300 KiB in both directions (build layout); sentry `--fast` reruns of the same
binary differ by 5 MiB.

Default mode by project: lobehub 0.891, mikro-orm 0.971, sentry 0.984, next-packages-next 0.987, drizzle-orm 0.990,
the rest 0.993 to 0.998. Gates: outputs and exit codes identical at 1 and 4 checkers in both modes; extended
diagnostics counts identical in both modes; conformance 13,732 passing with no new failure; `tsrs_cli` integration
tests with no new failure; clippy with warnings denied; `tools/lint/source.mjs`.

## Where the time went (base profiles)

- lobehub: `get_cross_product_intersections` was 10.3% of instructions. 50 million combinations, almost all
  `string literal & union of ~4,500 string literals` (a literal crossed with a large key union). Each combination
  built a one- or two-element intersection set to return the literal or never; nothing was created or cached.
- mikro-orm (3.3M combinations) and sentry (2.3M) cross unions of intersections, objects and literals; the cost is
  flattening operands into the intersection set.
- The reduction helpers in `get_union_type_worker_inner` copied the type set (`to_vec`) and returned the copy;
  `intersect_unions_of_primitive_types` copied the intersection's set even when it changed nothing.
- `get_regular_type_of_literal_type` was a call per intersection constituent for a field load;
  `add_type_to_intersection` probed the ordered set twice once it had a map.
- Union and intersection keys of two or three types went through the 192-byte key builder and xxh3.

## Commits (each exact)

1. `intersect_literal_types`: a cross-product combination of literal types is their common regular type, or never for
   two distinct ones; other combinations take the full path.
2. Inline the `Freshable` fast path of `get_regular_type_of_literal_type` (the union branch stays out of line);
   `CheckerOrderedSet::insert` does contains-then-add with one probe; small-set paths inlined.
3. Union reductions edit the set in place; `intersect_unions_of_primitive_types` in place; `merge_ascending_runs`
   keeps one copy of a type found in both merged runs (run bounds then come from the output length); the membership
   map starts with room for the largest union's members (one entry per distinct type; reserving the sum of the
   unions' sizes over-allocated when many unions share their members).
4. `remove_redundant_literal_types` computes the absorbed literal kinds once per union and returns at once when there
   are neither those nor literals.
5. One union among literal operands: the other operands' `intersect_literal_types` once, then one comparison per
   literal member.
6. `packed_type_list_key` (already used for instantiation and conditional keys) for alias-free union keys without an
   origin and for intersection keys without an alias or under NoConstraintReduction, at most three types.

Screen-build ranking (not release): 1 alone 0.9960 (lobehub 0.927), through 2 0.9932, through 3 0.9911, through 5
0.9896, through 6 0.9873. Release after 2: default 0.99421, `--fast` 0.99405, all gates passing.

## Looked at and not done

- Pooling the union type list: measured -0.04% before (research note); not redone.
- A cache of cross-product pairs before flattening (mikro-orm, sentry): a new cache.
- Stopping intersection flattening once the result must be never: it skips `is_empty_anonymous_object_type` calls,
  which taint the flow memo, so it is not obviously exact.
- `remove_subtypes_inner`'s per-pair key-type lookup (Compiler-Unions): a parallel array instead of the hash map is
  worth about 1.5% there and ~0.07% geomean, for more code.
- lobehub's remaining union sorting (indexed access over the large key union, `compare_string_literal_types` and
  `memcmp`) repeated in default mode because the union front cache was off there by policy. It has been on
  there since 2026-12-26 (notes/perf-union-cache-default.md).
- `create_union_or_intersection_property` (mikro-orm 10.9% inclusive) is mostly symbol-table search, another lane.
