# Upstream checks tsrs does not run

What upstream's Go test suite checks at the source pin (`752806420946`, 7.1.1-rc) that no tsrs test or
gate checks yet. None of these is a known wrong result unless it says so; each is coverage tsrs does not have. When a
port lands, remove its entry.

## Compiler harness (`tsc/internal/testrunner`)

- Module-resolution `.trace.json` baselines (`DoModuleResolutionBaseline`, 163 variants with `traceResolution`). A
  one-off comparison on 2026-12-05 with Go's trace sanitizer ported matched all 162 that don't use content mappers.
- `TestTranspile` (`transpile_runner.go`): 25 files, 28 subtests, 41 baselines under `reference/transpile`. tsrs
  implements transpile (`crates/tsrs_api/src/transpile.rs`) but nothing compares it with these baselines.
- The per-variant union-ordering and parent-pointer checks Go runs on every non-skipped variant. A one-off run of the
  parent-pointer check on 2026-12-05 passed on all 14,076 variants tsrs runs.
- The 41 content-mapper variants (31 files) and their content-mapper baselines, skipped since #260; upstream runs and
  passes all of them. `crates/tsrs_contentmappertest` already ports the in-process test mappers.

## Go unit tests with no Rust port (compiler crates)

- `printer/printer_test.go`: 56 of 60 `TestParenthesize*` tests, `TestNoTrailingCommaAfterTransform`,
  `TestTrailingCommaAfterTransform`, `TestPartiallyEmittedExpression`; all 36 `printer/namegenerator_test.go` tests.
- `module/resolver_test.go`: 20 of 39 tests (for example `TestResolveModuleNameBlockedByNullExport`,
  `TestResolveModuleNameExportTargetWithTrailingSlashDoesNotResolveAsFile`, `TestNodeModulePackageRoot`, the
  dynamic-path entrypoint tests); `module/resolver_internal_test.go`: all 4.
- `checker/checker_test.go`: `TestGetSymbolAtLocation`, `TestGetTypeAtLocationOfTypeOnlyImportClause`,
  `TestTypeAllocationAcrossCheckerGrowth`.
- `execute/incremental/buildinfo_path_test.go`: 10 of 12; `execute/incremental/external_diagnostic_test.go`;
  `execute/watchmanager/watchmanager_test.go`: 12; `execute/build/graph_test.go`: `TestBuildOrderGenerator`,
  `TestBuildScheduling` (the scenario replay covers some of their behavior).
- `outputpaths/outputpaths_test.go`: 6; `transformers/tstransforms/importelision_test.go`: `TestImportElision`;
  `parser/parser_test.go`: 6, including `TestHeritageClauseElementKinds`, `TestJSDocImportTypeParentChain` and
  `TestSourceFilePositionMapWithNonASCIIStringLiteral`.
- `crates/tsrs_core/tests/integration/ordered_set_test.rs` shares a name with Go's `TestOrderedSet` but checks other
  behavior (not `Clear`, `Clone` or sorted order).

Ported tests that fail on tsrs are not listed here; they come with a fix or an explained expected failure.

## tsrs tests that never run in CI

- `crates/tsrs_core/tests/integration/links_test.rs`: two tests return early unless the `tsrs_core/shared-graph`
  feature is on, and no test job enables it. Both pass with `--features tsrs_core/shared-graph`.
