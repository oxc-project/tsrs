# Asking once whether `undefined` is assignable to a union

Measured 2026-12-26 against `91359a19` on a 10-core Apple M4 (macOS).

To discriminate a contextual union by JSX attributes or object literal members, the checker asks for every optional
discriminant that the literal leaves out whether `undefined` is assignable to that property in each constituent. sentry's
component props have many such properties, and every element asks again: 4.8% of its single-threaded CPU time went
into `is_type_assignable_to(undefined, union)`. The property types themselves were already kept
(`discriminant_property_types`).

`is_undefined_assignable_to` (`checker_15.rs`) keeps the answer per union. It does so only for unions whose constituents are all
object or primitive types (no template literal or string mapping), where the answer follows from the kinds of the constituents and
cannot change. The first question still runs the whole comparison, because it writes the relation cache entry that tsgo
writes, whose number counts towards the comparison budget.

## Numbers

Fat-LTO release builds with the same settings, interleaved after a warm-up.

- sentry: 69.55 -> 66.06 G single-threaded instructions (-5.01%). Full check with the default checkers 1959 -> 1900 ms, median paired
  change -2.9%, faster in 21 of 21 pairs. Peak RSS +0.15%.
- The other 21 catalog projects: -0.15% to +0.09% instructions, peak RSS -0.30% to +1.26% (drizzle-orm; median of 5 runs).
- Linux was not measured.

## Checks

Output, exit status and the files, symbols, types and instantiations counts are identical to `main` on all 22 projects (one
checker; output also with the default checkers and with `--fast --singleThreaded`). Conformance with `--baselines all`: no failure.
