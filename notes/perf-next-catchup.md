# Simple relations, narrowable references and the yield walk (on the 7.1 nightly catch-up stack)

Base: the top of the catch-up's PR stack (`d0a51fe5`: batch 1 plus the lookups, union-building, unmatched-property,
instantiation and link-store changes). Every change keeps the same algorithm and the same answers: diagnostics and exit
codes are byte-identical on the 22 catalog projects at 1 and 4 checkers in both modes, and default-mode
`--extendedDiagnostics` counts (types, instantiations, symbols) are unchanged.

How the work was found: exact `callgrind` profiles (release binary, one checker) of Compiler-Unions, typeorm,
t3code-server, mikro-orm, sentry, vscode, date-fns, drizzle-orm, xstate-main, playwright, nuxt, storybook and webpack,
plus a temporary counter of the flag pairs reaching `is_simple_type_related_to_worker`. Inclusive callgrind numbers
through inlined and recursive frames are unusable here; self costs, line costs and call counts are fine.

## What changed

1. `is_simple_type_related_to`'s inline test answers more pairs without the out-of-line worker, which tests ~25 flag
   conditions in Go's order and on most calls answers false at the end. On sentry the worker ran 28M times (about 4%
   of all instructions with its callers' share); a counter of its flag pairs showed `undefined` against a plain union
   (13.8M) and a template literal against a template literal (8.0M) dominate, and string literals against plain unions
   lead on lobehub (3.8M).
   - `TemplateLiteral` and `StringMapping` join the structured kinds: the only worker test a source of those kinds can
     pass needs a `string` target, which keeps the pair out of the inline test.
   - A target whose flags are exactly `Union` (no enum or boolean bits) with a source that is neither `any` nor `never`
     gets the structured answer (assignable or comparable relation and an unknown-like union). Every other worker test
     needs a target flag a plain union does not have, or an `any` / `never` source (the wildcard type is an `any`).
2. `get_narrowable_type_for_reference` (and its flow-walk twin) asked `is_generic_type_with_union_constraint` of every
   constituent of the reference's declared type through a function pointer. A union of primitives has no instantiable
   or intersection constituent, and other constituents are now filtered by their flags before the call
   (`some_generic_type_with_union_constraint`). Compiler-Unions made 2.4M such calls, mostly on unions of primitives.
3. `for_each_yield_expression` asked `is_part_of_type_node` of every node of a generator body before visiting its
   children. Identifiers, string / number / template literals and the `this` / `true` / `false` / `null` keywords have
   no children, so the answer cannot change the result; they now return at once. On t3code-server (many generator
   bodies walked once per return-type computation) the walk machinery was about 1.5% of instructions, mostly
   identifiers.

## Results (release, 22 projects, single-threaded instructions, m8g.4xlarge)

Finalist `10873f2d` against `d0a51fe5`: default 0.99504 geomean, every project better (sentry 0.97124,
Compiler-Unions 0.97917, Compiler 0.98547, t3code-server 0.99283, opencode-core 0.99606, mikro-orm 0.99682; least
xstate-main 0.99923); `--fast` 0.99488. Outputs identical at 1 and 4 checkers in both modes; extended counts identical in
both modes; peak RSS geomean -0.00% default (worst Compiler +0.25%), -0.03% fast (worst opencode-core +0.23%);
conformance 13732 passing with no new failure; integration tests no new failure; clippy and the source lint pass.
`rustfmt --check` reports two diffs in `checker_13.rs` that are already in the base.

## Measured and not kept

- A general early `false` at the top of the worker (target without any flag a test needs and a source that is not
  any / never / undefined / null / enum): -0.05% geomean on top of change 1, but Compiler and Compiler-Unions +0.07%
  (their remaining worker calls are enum pairs that pay the extra mask tests). Same idea before change 1's second
  part: Compiler +0.11%, Compiler-Unions +0.13%.
- Two same-kind non-enum literals answered false inline: sentry's pairs are not of that shape; Compiler-Unions +0.1%.

## Looked at, not built

- `has_relative_path_segment`: 0.4-1.2% of the small projects (date-fns, typeorm, nuxt, drizzle-orm, xstate-main),
  about 135k calls on date-fns at ~260 instructions each (paths of ~85 bytes, already scanned a word at a time). A real
  cut needs SIMD or fewer normalizations (a cache); neither fits the complexity bar for this size.
- `is_static_private_identifier_property` in the unmatched-property walk (9.7M calls on t3code-server, ~10 instructions
  each): a name-prefix test would skip the declaration read, but relies on a naming invariant for under 0.3%.
- `get_conditional_flow_type_of_type`'s walk to the enclosing statement (lobehub, mikro-orm, drizzle-orm): the sampled
  cost is a cache miss on the parent pointer, not instructions.
- `get_cannot_find_name_diagnostic_for_name` runs on every identifier resolution (3M calls on vscode, as in Go); the
  message's presence gates checks in `resolve_name`, and the cost is ~0.1%.
- `is_const_type_variable`, `get_normalized_type_worker`, `filter_type`: their apparent costs were callgrind
  attribution of inlined callees.
