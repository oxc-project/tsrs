# perf-indexed-access-actual-type

## 2027-01-01: memoize `actual_type_variable_without_interning` on indexed access types

Issue #1658: linting a 17-line recursive mapped type
(`typescript/no-unsafe-class-instance-assignment`) took 22 s in fast mode
against 6 s with `TSRS_FAST=0` in the reporter's release build, with the same
diagnostics (none). A sample of the fast-mode checker thread had about 70% in
`actual_type_variable_without_interning` and most of the rest in
`get_recursion_identity_target_worker`.

### Cause

Go's `getSimplifiedConditionalTypeWorker` (`checker.go:29151`) calls
`getActualTypeVariable` only inside the two `never`-branch simplification
guards. The fast preset's `get_simplification_branch_types`
(`checker_14.rs`) calls `actual_type_variable_without_interning(check_type)`
for every conditional it visits (and on `false_type` when that branch is not
`never`) to decide whether the true branch can be skipped. On an indexed-access
chain such as `V[string][number][string]...`, the helper recursively resolves
both the object and index of every indexed access, so each conditional walks
the whole chain. Temporary instrumentation on the report's file, removed before
the fix, counted about 62,255 top-level calls and 1.293 billion recursive
invocations at a maximum depth of 41,520 in fast mode, and zero calls with
`TSRS_FAST=0`.

### Change

For an indexed access type, `actual_type_variable_without_interning` returns
either `None` or the indexed access type itself, and it depends only on the
object and index types, which are fixed when the type is created. The checker
now keeps those answers in `actual_type_variable_memo` (a
`FxHashMap<P<Type>, Option<P<Type>>>`) instead of walking the chain again. The
ordinary `get_actual_type_variable` path and the default (Go-compatible) mode
are unchanged.

A checker-owned map avoids growing `IndexedAccessType` from 20 to 24 bytes for
every indexed access type and keeps the memo out of frozen shared-graph types;
the map is created per checker and is not shared across forks. The answer
cannot change after creation: substitution base types and indexed access
object/index types are written once, and `get_non_distributed_type_parameter`
only returns a distributed type parameter's constraint, which is set when that
type parameter is created.

### Measurements

`tsrs-lint headless` on the report's `a.ts` with the issue's V2 payload,
`--profile dev --locked`, Linux x86_64 triage runner, three rounds interleaved,
wall time and peak RSS from `/usr/bin/time -f`:

| `TSRS_FAST` | before | after |
| --- | --- | --- |
| 0 | 11.73-11.92 s, 144-152 MB | 11.83-11.94 s, 145-151 MB |
| 1 | 30.80-31.27 s, 150-155 MB | 11.87-12.09 s, 145-148 MB |

Fast mode is now the same as `TSRS_FAST=0` on the reproduction (about 2.6x
faster than before) and its peak RSS is slightly lower. Instruction counts
were not available on this runner: `perf_event_paranoid` is 4 and `perf record`
cannot open events. The bench catalog was not run in the triage environment.

### Checks

- `cargo test --profile dev --locked -p tsrs_checker`: 28 passed.
- `cargo test --profile dev --locked -p tsrs_lint`: 347 passed.
- `tools/regressions.sh target/debug/tsrs`: all cases passed in default and
  fast mode.
- `cargo clippy --all-targets --config 'build.warnings="deny"'`: clean.
- `node tools/lint/source.mjs`: ok.

No timing regression test was added: the change does not alter diagnostics,
and a wall-time assertion would be machine-dependent. The existing
`testdata/regressions/simplified-conditional-mapped-never` fixture and the
conformance suite cover the fast-mode lazy branch behavior.

## Follow-up to #1659

The indexed access itself now records both possible answers in two existing
`ObjectFlags` bits. Other type kinds use the same bits for their own caches.
This removes the per-checker hash map and keeps the indexed access payload
at 20 bytes. On frozen types, `object_flags_lazy` and `ObjectFlagsCell::set`
read and write the checker's shared-graph overlay.

The compiler integration test
`indexed_access_prefixes_cache_both_actual_type_variable_outcomes` checks
that visiting a nested access caches its prefix, including the case where
a substitution requires the checker to fall back to Go's evaluation order.
