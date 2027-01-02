# String literals and template literals on the catch-up base (lane "literals", 2026-12-03)

Measured first alone on the catch-up's first batch (`2e2d5359`), then stacked on the lookups, union building,
unmatched-property, instantiation, link-store, flow-walk and simple-relation layers (`c46549ae`); see "Stacked" below.
The numbers in "Result alone" are from the first version, which also had a pair memo since removed. One m8g.4xlarge:
single-threaded user-space instructions, 22 catalog projects, release builds, default mode unless noted.

## What the profiles pointed at, and what exact counts showed

Instruction-sampled profiles put `get_string_literal_type` at 3.2% of lobehub and ~1.2% of sentry, mikro-orm and
formbricks-web, the substring searcher at 0.9% of lobehub, and `is_deprecated_symbol` at ~1.1% of vscode and Compiler.
Annotation showed most of those samples land right after cache-missing loads (the type record behind a table hit,
declaration node flags), so the sampled share overstates the instruction share. A temporary counter build gave the
real shape:

| project | string literal lookups / misses | union step pair checks / distinct pairs | template requests (direct) / distinct | union-placeholder expansions / distinct |
|---|---|---|---|---|
| lobehub | 17.4M / 211k | 5.10M / 25.6k | 5.61M / 97.9k | 11.9k / 690 |
| sentry | 3.43M / 150k | 31k / 86 | 868k / 16.0k | 23.1k / 2.3k |
| mikro-orm | 1.83M / 27k | 9.7k / 2.1k | 97k / 5.8k | 7.7k / 1.0k |
| vscode | 1.47M / 229k | 184 / 181 | 15k / 1.5k | 50 / 35 |

So the interning table itself was not the waste (misses are ~1% of lookups); asking the same question again was.

## The change

1. **`get_template_literal_type` remembers its result by its texts and types** (`template_literal_results`, keyed by
   the same `get_template_type_key` as `template_literal_types`). Go rebuilds the text, the spans and the key on every
   request, and for a union placeholder maps every combination and unions them again (~870 combinations per expansion
   on lobehub, 690 distinct expansions asked 11.9k times). The combinations recurse through an uncached inner function,
   so only the outermost result is stored. Results with `Any` flags (an error from a too-long or too-complex text, or
   the wildcard) are not stored, so a later request reports the error again exactly as before.

   A result is stored only when computing it had no side effect a repeat would skip and read no unfinished state: the
   rule of `indexed_access_union_memo`, now shared as `effect_mark` / `effect_free_since` (`checker_13.rs`): no type
   created but the result, no instantiation (`instantiation_count`, `total_instantiation_count`), no impure union
   reduction, no diagnostic added (`diagnostic_adds`, which also counts duplicates and diagnostics dropped while
   serializing), no TS2590 report, no in-progress resolution found by `find_resolution_cycle_start_index` (counter
   `resolution_cycles`), no members reset (`members_reset_epoch`), and no member resolution in progress
   (`members_resolving`). Two verifiers found where a weaker rule is wrong:
   - a mapped type with an `as` clause among the placeholders instantiates its name type each time
     `is_generic_index_type` asks about it, which counts instantiations and can report TS2589 or TS2590 while the
     template's result is still `string`; a stored result skipped the repeat's error and instantiations, and with two
     files 1- and 4-checker output differed (`testdata/regressions/template-literal-mapped-as-too-complex`);
   - reducing a union relates string literals to `string & T` placeholders, which can read an interface whose base
     types are still being resolved: it looks base-less (the cycle is only reported, and its members reset, when the
     outer resolution ends), and an answer stored from it dropped TS5115 and 146 instantiations
     (`testdata/regressions/template-literal-union-base-cycle`, three lines).
   This memo also stores nothing while any base types are being resolved (`base_types_depth`): a cycle's base types
   stay provisional until `canonicalize_base_type_cycles` runs, after the inner `get_base_types` has returned.
   Otherwise unfinished state can only be read through the resolution stack's cycle check or while a member table is
   being built, so the rule does not need an empty resolution stack (which would refuse stores under every variable's
   type resolution). The rule holds under Go-compatible history as well: a stored call is a function of finished state and
   caches that only grow, and Go has none of these memos.
2. **One-byte template delimiters are found with a char search** instead of setting up the two-way substring
   searcher (lobehub: 5.6M of 6.0M delimiter searches were one byte).
3. **`is_deprecated_symbol` looks up the parent only for symbols with more than one declaration** (the only case that
   reads it) and does not re-check a sole declaration that is the value declaration (4.8M of vscode's 6.3M calls).
   Go calls `getParentOfSymbol` first; its only side effect is late binding of a computed-name class member parent,
   and the default-mode counts stayed identical on all 22 projects.

Types are created in the same order: the first request does exactly Go's work; a later request returns what an
earlier one built only if that one created nothing else, so in Go the later request would only hit the interning
tables.

## Result alone on the catch-up base

Release build, `final.sh 07cf1caf` with `RSS=1` on the lane box:

- Default mode: geomean **0.99143** (-0.86%) over 22 projects; lobehub 0.92112 (-7.9%), sentry 0.96523, nuxt 0.97063,
  supabase-studio 0.99106, cal-diy 0.99351, Compiler 0.99704, mikro-orm 0.99735, vscode 0.99796; no project worse
  (the least helped, drizzle-orm, 0.99956). Outputs byte-identical at 1 and 4 checkers.
- `--fast`: geomean 0.99211 (lobehub 0.92049, sentry 0.97578, nuxt 0.97581).
- `--extendedDiagnostics` counts identical to the base in default and `--fast` (22 projects).
- Conformance 13,732 passing, no new failures; `tsrs_cli` integration ok; clippy ok; `tools/lint/source.mjs` ok.
- Peak RSS: default -0.01% geomean (worst nuxt +0.28%), `--fast` -0.06% (worst sentry +0.26%).
- After the change the template memo answers 98% of requests (lobehub 5.52M hits, 98.6k misses; sentry 873k / 18k).

Reproduce: on a lane box, `bash ~/lane/final.sh 07cf1caf295606a43d82502719f605ae94d0cb83` (add `RSS=1` for peak RSS).

## Stacked on the simple-relation layer (`c46549ae`)

Union building had made `remove_string_literals_matched_by_template_literals` edit the list in place. Release builds
on one m8g.4xlarge (`run-stack-check.sh`, code head `b6a45795` vs `c46549ae`):

- This layer alone: default geomean **0.99258** (lobehub 0.94349, sentry 0.96100, nuxt 0.97062; least helped
  drizzle-orm 0.99972, none worse); `--fast` 0.99342 (lobehub 0.94528; least helped opencode-core 0.99961).
- The whole stack vs the catch-up base: default 0.94390 (lobehub 0.81617, sentry 0.83118; least helped date-fns
  0.98573), `--fast` 0.94890. Outputs byte-identical at 1 and 4 checkers; `--extendedDiagnostics` counts identical in
  default and `--fast`; conformance 13,732 passing, no new failures; integration, clippy, rustfmt and source lint ok.
  Peak RSS default +0.11% geomean (worst Compiler-Unions +0.63%), `--fast` +0.06% (worst sentry +0.68%).
- Wall time at the default checker count, 4 pairs per project against the base: whole stack -4.16% catalog geomean.

## Not in this change: the indexed-access memo during base-type resolution

A verifier found that `indexed_access_union_memo` (on under `--fast`, off under Go-compatible history) stores
`B["a" | "b"]` while a base-type cycle through `B` is being resolved: `TSRS_IA_MEMO=shadow` panics on the program
in testdata/regressions/indexed-access-during-base-cycle, and a three-file script variant of it printed a TS2322 under
`--fast` single-threaded but not at 4 checkers. The base of this stack does the same. Adding the `base_types_depth`
guard to that memo's store rule as well was tried and reverted: tsgo-ref reports that TS2322 at 1 and 4 checkers, and
with the guard `--fast` lost it (the memo's early answer happens to be the one Go computes; `--fast` without the
memo, `TSRS_IA_MEMO=0`, misses the error too). The memo was fixed separately: it is emptied when members are reset
and neither read nor written during a member resolution. `--fast` now enters that cycle at `A`, its member declared
first, as it does every cycle (notes/fix-history-dependent-diagnostics.md), so it reports nothing there: the fixture
keeps tsgo-ref's TS2322 in expected.txt for default mode and `--fast`'s output in expected.fast.txt, both checked at
1 and 4 checkers (`indexed_access_during_base_cycle.rs` in tsrs_cli's integration tests).

## Measured and dropped

- A pair memo in union reduction (whether a string literal is matched by a template literal; lobehub asked 5.1M times
  about 25.6k pairs). It read interfaces whose base types were still being resolved and dropped TS5115 (the
  base-cycle fixture). With it and the weaker rule, the layer measured 0.99090 on the flow-walk layer (lobehub
  0.91063); without it and with the full rule, 0.99258 (lobehub 0.94349). The ~3.3 points of lobehub were not worth
  a guard around every relation the pair test makes.

- Hashing a new string literal once (one probe on a miss instead of two): misses are ~1% of lookups, at most 230k per
  project, so ~0.006% at best. Removed from the finalist.
- A memo for string-mapping unions (`Uppercase<...>` over a union): counted 592 union calls on nuxt (9 distinct) and
  under 10 elsewhere; nothing to save. Not built.
- `compare_string_literal_types` (64M compares on lobehub, union sorting) belongs to union building and is already
  out of line and cheap per call; not touched.
- An inline surrogate guard for `combine_surrogate_pairs`: it is already a `memchr` early return; after the memos it is
  below 0.4% of lobehub (sampled). Not touched.
