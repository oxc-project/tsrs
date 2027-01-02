# Property and symbol lookups by name on the 7.1 nightly catch-up

Base: `max/ts-catchup-1` at 2e2d53594cd9. Measured with release builds, single-threaded user-space instructions, all
22 catalog projects, on one m8g.4xlarge, at 95a71cec (the four commits below).

| | default | `--fast` |
|---|---|---|
| instructions, geomean candidate/base | 0.99326 | 0.99526 |
| sentry | 0.92384 | 0.92150 |
| t3code-server | 0.95942 | 0.99891 |
| opencode-core | 0.99058 | 0.99709 |
| worst project | next-root 1.00007 | xstate-main 1.00013 |
| peak RSS geomean (worst) | +0.06% (sentry +0.40%) | -0.00% (sentry +0.60%) |

Output identical on all 22 at 1 and 4 checkers in both modes; `--extendedDiagnostics` counts identical in both
modes; conformance 13,732 passing with no new failure; integration tests, clippy and the source lint pass.
mikro-orm's count varies by up to 0.2% between identical runs (one single run read +0.42%; repeats 1.0008, 0.9989,
0.9995).

## What the lookups were

`SymbolMap::search` was the largest self-time symbol on several projects (sentry 8.6% of samples, Compiler-Unions
7.4%, t3code-server 6.0%). Counting calls on a build with temporary counters showed the table itself is not the
problem (an indexed search examines under one candidate entry on average) and the volume comes from callers that
look up a name whose answer is already known:

- sentry: contextual discrimination of JSX attributes asked 14.4M (discriminant, union member) property types; 13.1M
  were on intersection members, and 99% were in unions of fewer than 8 members, which the discrimination memo
  skipped. Of the memo's probes, 1.9M of 5.4M rebuilt the entry because `members_reset_epoch` had moved:
  `get_base_types` bumped it for every type whose base types it resolved, though its members were almost never
  resolved yet.
- t3code-server: inference's unmatched-property walk (`match_discriminant_properties`) looked each target property up
  in the target again, 7.5M times; 5.3M on indexed-access targets that reduce to a union, where the lookup returns
  the property already in hand.

## Changes (all exact: same types, instantiations, symbols and diagnostics)

1. The discrimination memo covers unions of two or more members, intersections that are their own reduced apparent
   type and already hold the property in their augment-free property cache, and mapped properties with a resolved
   type; members unknown when the entry was made are filled in after their full lookup. Each entry keeps its own copy
   of the name: a property name can be stored in a checked file's region, which is freed once that file is checked
   (notes/mem-free-leaf-files.md), and later lookups compare against the stored name.
2. The JSX discriminant-member filter tests the union's own property symbols instead of looking each name up in the
   union again (`is_discriminant_union_property`).
3. `get_base_types` bumps `members_reset_epoch` and drops the augment filter only when it cleared resolved members.
4. The unmatched-property walk skips the target re-lookup when the target reduces to a union or intersection.
   The unmatched-property change stacked on this one (notes/perf-regress-catchup.md) replaces that skip with an
   exact check on the union's own property list, and extends it to object targets.

## Measured and dropped

- Same-layout source lookups by position (two instantiations sharing one member layout): at most 145K such lookups
  per project.
- Target re-lookup by layout position on lazy-layout object targets: 0.5M-2.1M lookups per project, about 50
  instructions each, under 0.1% anywhere.
- The JSX/object-literal `matches` step (assignability of each discriminant value to each member's property type) is
  the remaining discrimination cost on sentry; it is the same work Go does.
