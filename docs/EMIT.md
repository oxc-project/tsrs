# Emit: JavaScript, declarations, source maps, `--build`

Emit is enabled by default, as in tsgo. JavaScript and declaration emit, source maps, incremental builds and
project-reference builds are ported. The [compatibility table](COMPATIBILITY.md#what-it-does-and-doesnt-do)
records the current baseline counts and limitations.

`noEmit`, `emitDeclarationOnly`, `noEmitOnError`, `incremental` and `composite` control what is written. An
incremental `--noEmit` run can still write `.tsbuildinfo`, as in Go. The former `TSRS_EMIT` environment variable
has no effect; `crates/tsrs_cli/tests/integration/default_emit.rs` covers that behavior.

The [original port plan](history/EMIT.md) is kept separately. The rules for maintaining the port are in
[PORTING.md](PORTING.md); the reference commit and matching npm package are pinned in `Cargo.toml`.

## Emit pipeline

```
execute/tsc.go  performCompilation / performIncrementalCompilation (incremental/)  / build.Orchestrator (-b, build/)
  └ execute/tsc/emit.go  EmitFilesAndReportErrors
       ├ compiler.GetDiagnosticsOfAnyProgram          (tsrs_compiler)
       ├ Program.Emit(EmitOptions{WriteFile})         compiler/program.go:1875
       │   ├ HandleNoEmitOptions (noEmit / noEmitOnError)
       │   ├ getSourceFilesToEmit -> sourceFileMayBeEmitted        (emitter.rs)
       │   └ per checker group (files last first; per file when single-threaded): newEmitHost (acquires and
       │     locks the file's checker), outputpaths.GetOutputPathsFor, emitter.transform(), then emitter.print():
       │       ├ emitJSFile:  getScriptTransformers chain -> printer.NewPrinter -> printSourceFile
       │       │     metadata? -> typeEraser -> importElision? -> runtimeSyntax -> legacyDecorators?
       │       │     -> jsx? -> estransforms.GetESTransformer(target) -> useStrict -> module transformer
       │       │     -> constEnumInliner (unless isolatedModules)
       │       ├ emitDeclarationFile: DeclarationTransformer + SupplementalReferencesTransformer
       │       │     -> printer (OnlyPrintJSDocStyle, NoEmitHelpers, declaration map via MapSourcePosition)
       │       └ printSourceFile: sourcemap.Generator, //# sourceMappingURL, .map file, EmitBOM, writeText
       │   └ CombineEmitResults (input order)
       ├ SortAndDeduplicateDiagnostics, report, listFiles (TSFILE: lines for --listEmittedFiles)
       └ exit status from EmitSkipped + diagnostics
```

`GetESTransformer` (estransforms/definitions.go) picks a chain by target. `ESNext` selects
`esDecorator + classFields`, but both constructors return nil when `useDefineForClassFields` is on (the default from
ES2022), and `esDecorator` also returns nil under `experimentalDecorators`, so with default options no estransform
runs at ESNext. ES2021–ES2026 add `using`; every older target adds more, down to ES2015, which runs every
estransform. Each transformer returns early on `SubtreeFacts`, so files without the syntax pass through.

## Implementation

### Crates

`tsrs_transformers` holds the transform chain, visitor utilities, resolver, transform options and emit-host
trait. `tsrs_declarations` depends on it and re-exports the shared transformer and resolver interfaces.

Go keeps `EmitHost` in the printer package, but its resolver needs the checker. The trait therefore lives in
`tsrs_transformers`, allowing `tsrs_printer` to stay independent of the checker. `ReferenceResolverRef` represents
Go's choice between the emit resolver and a plain binder resolver.

### Transformer handles

Go returns `*transformers.Transformer`, whose visitor closes over the concrete
transformer. In Rust, `P<Transformer>` points at the `base: Transformer` field of an arena-allocated concrete
transformer: `tx.get().base.new_transformer(visit, Some(ctx))` returns `P::from_static(&tx.base)`, and the `visit`
closure captures the `P<XTransformer>` (`&self` methods, `Cell`/`RefCell` fields), exactly as
`DeclarationTransformer` does. Factories are `fn(&TransformOptions) -> Option<P<Transformer>>`
(`TransformerFactory`; `None` is Go's nil from `newClassFieldsTransformer` and friends). Go's package-level
`transformers.Chain(...)` vars are functions that call `chain(&[...])(opts)` (estransforms/definitions.rs).

### Checker access

Go's `newEmitHost` locks the file's checker while `emitter.transform()` runs the JS and declaration
transformers; `emitter.print()` prints and writes without it. Rust lends the checker to a `CheckerSlot` for the
whole transform, and `Resolver` borrows it per call, the mechanism `get_declaration_diagnostics` already uses.

### Threading

`Program::emit` (`tsrs_compiler/src/program_emit.rs`) transforms the files of each checker in one task, as Go does
(microsoft/TypeScript#64922): the groups run on the checker threads (`for_each_checker_group_do`, Go's
`groupFilesByChecker`), each in reverse program order, the order of Go's single-threaded work group, so that one
checker gives the same output whether or not the program is single-threaded. Each transformed file is then printed and
written on the worker pool. Single-threaded programs transform and print file by file, last first. Each file's
`EmitResult` goes into a slot indexed by its position in the emit list, and `combine_emit_results` runs in input
order, which is Go's observable order. With an external checker pool (the project system), files take their checker
from the pool one by one, as in Go. A fresh text writer is created per file (Go pools them; the output is the same);
emit contexts come from `get_emit_context()`. `EmitOptions.write_file` is a `&(dyn Fn(&str, &str, &mut WriteFileData)
-> Result<(), String> + Sync)`, since it is called from the checker threads.

### Arena and regions

Each file's emit (and each file's declaration-diagnostics transform) runs in a scratch
region of its own (`arena::Region::new_scratch` + `enter_scratch`), freed once the file is printed and written
([region design and measurements](../notes/mem-emit-regions.md)). Transformed and synthesized nodes, emit contexts, transformer objects, printer scratch
and the node builder's per-request state (its contexts, trackers, recovery boundaries, pseudo types, links, and
the nodes it makes through a per-file emit context's factory, `NodeFactory::scratch`) are allocated there. The
checker escapes to its own arena (`CheckerSlot::with` calls `escape_scratch`), and so do diagnostics and the
emit host's program calls; the checker caches keyed by nodes that can be synthesized (the referenced-import links of
JSX factory names, accessible-chain entries whose scope is a synthesized node) drop those keys when the file's
transform ends. At most 2,048 transformed files wait for the print workers. `TSRS_ARENA_POISON=1` fills freed
regions with poison and never reuses them.

### Writing files

Go's `emitHost.WriteFile` is `program.Host().FS().WriteFile`. Rust: the compiler's
`EmitHost::write_file` calls `program.host().fs().write_file` (`tsrs_vfs`): the CLI's cached FS over the OS FS,
which creates missing directories (iovfs `write_file_ensuring_dir`); the harness's recorder FS over the
in-memory test FS. `Program::emit` is called by the CLI (`tsrs_execute::tsc::emit`, unless `--listFilesOnly`;
under `noEmit` it returns early in `handle_no_emit_options`), by the incremental builder for shape signatures
(`EmitOnlyBuilderSignature`, `tsrs_incremental`), by the Node API (`emit`, emit to string / selected files,
`transpile`) and by the conformance harness, for every test.

### Source maps

`print_source_file` keeps Go's structure; the printer takes an
`Option<&mut SourceMapGenerator>` (`tsrs_sourcemap::Generator`) in `write` and implements Go's source-map paths
(printer_3.rs); `get_source_mapping_url`, `get_source_map_directory` and `get_source_root` are ported.

### Helpers

Go's helper definitions are `static`s in `tsrs_printer/src/helpers_defs.rs` (text copied byte for
byte), handed out as `SP<EmitHelper>` with `SP::from_static`, so identity comparisons behave like Go's pointers.
The rest of factory.go is `tsrs_printer/src/factory_2.rs` (`PrivateIdentifierKind` is an enum with `as_str`).

### Content mappers

Content mappers work in `tsc` and `tsc -b` ([content-mapper note](../notes/contentmappers.md)): a content-mapped file is not
emitted unless declarations are, and declaration maps point into the original text through the span map. The
`outputExtensions` map from a mapper manifest or project configuration sets the expected path of a mapper-produced
file, changes its declaration path, and rewrites matching import specifiers in JavaScript and declarations. The
compiler diagnoses rewrites that cannot be
made safely and output paths that collide with another input. The conformance runner still skips the
`runExternalCode` cases; source-79 behavior is covered by direct compiler and incremental/build tests.

### Checker history

Go's inferred declaration types can depend on checker assignment and cache history.
tsrs's default settings preserve that behavior. The opt-in fast preset removes several of those dependencies, with
known exceptions recorded in the [compatibility table](COMPATIBILITY.md#what-it-does-and-doesnt-do). For a strict
reference comparison, run tsrs with `--fast false` and no per-feature overrides, and give both compilers the same
checker count and input order; see [the remaining history dependencies](../notes/open-history-dependence.md).

### Incremental programs

The CLI runs `performIncrementalCompilation` for incremental
projects (reads and writes `.tsbuildinfo`, described below). The conformance harness wraps the `@incremental` test
variants in `incremental.NewProgram` like Go's `createProgram` (with `testBuildInfoReader`), through
`compiler.ProgramLike`.

## Incremental compilation and builds

### Crates

`execute/incremental` is `tsrs_incremental`, with one file per Go file. Project-reference builds live in
`tsrs_execute::build`, beside `tsrs_execute::tsc`, as in Go. `compiler.ProgramLike`, `HandleNoEmitOptions` and
`GetDiagnosticsOfAnyProgram` live in `tsrs_compiler`; `tsrs_incremental::emit` re-exports the shared emit helpers.

### JSON

`BuildInfo` is marshaled by building a `tsrs_core::json::Value` tree field by field in Go's declaration
order with Go's `omitzero` rules (nil vs empty kept where Go distinguishes them, e.g. `fileInfos: []`) and the
tuple encodings of the custom `MarshalJSON`s; unmarshaling follows the `UnmarshalJSON` fallbacks.

The default CLI format follows Go, plus `tsrsVersion`, the tsrs build that wrote the file: its release, the
TypeScript commit it ports and the tsrs commit, as in
`7.1.0-beta.tsrs9+ts.0b0aeb31e416.git.e892b722499b`. A different or missing `tsrsVersion` is handled like a different
`version`: the reader starts without the old state, and `--build --verbose` reports the two builds as the output's and
the current version. In a published or vendored crate, the tsrs commit comes from the `.cargo_vcs_info.json` that
`cargo package` writes (`crates/tsrs_incremental/build.rs`). In a checkout, only the executable's crate embeds it, so a
new commit does not recompile the library crates: the build scripts of `tsrs_cli` and `tsrs_wasm` read it from Git
(`crates/tsrs_cli/build/source_commit.rs`) and pass it to `tsrs_incremental::set_source_commit`. Another program that
builds from a checkout or a Git dependency has to do the same, or its `tsrsVersion` names no commit. Git counts only
when HEAD is a tsrs commit (it holds the executable's crate and the tsrs workspace), never in another project's
repository that holds a copy of the crate. Loose and packed refs, reftable, linked worktrees, detached HEAD,
shallow clones, submodules and separate Git folders all name their commit, and a new commit reruns the build script.
Uncommitted edits keep their commit's `tsrsVersion`. A build that cannot name its commit, or cannot tell when it
changes, ends `tsrsVersion` in `.unknown` and reuses no `.tsbuildinfo`, not even its own, since another such build of
the same release would write the same value: a source archive without Git or package metadata, a package of
uncommitted files, Git older than 2.31, and HEAD on a branch that is a symbolic ref to another branch.
`--build --verbose` then says the project is out of date because its `tsrsVersion` names no commit, instead of TS6381,
which would show that version as both the output's and the current one.

Incremental linting stores its results as build info too. `tsrs --lint` names its commit as above. The standalone
`tsrs-lint` does not read the commit from Git, because `tsrs_lint` would then recompile on every commit. A linter without
a named commit ends `tsrsVersion` in `.exe.` and a hash of its executable (`tsrs_incremental::identify_by_executable`), so
it reuses only the results of the same build.

Fast mode (`--fast` or `TSRS_FAST=1`) records its checker history, lazy members and
union traversal order in `tsrsPerformance`. Canonical CLI diagnostics also record `tsrsCanonicalCheckSignature`
for safe warm reuse, and `tsrsInterfaceFiles`, the files that declare an interface: editing a file that declares
none before or after keeps the other files' cached merged-interface diagnostics. The reader rejects caches with
incompatible settings in either direction, including in non-incremental `--build` projects. Switching modes can
therefore require a fresh check. API builds omit both. See
[the preset's scope and overrides](USAGE.md#precedence-and-scope) and
[the incremental diagnostic rules](../notes/fix-history-dependent-diagnostics.md).

### Version

The tsbuildinfo `version` is `core::version()` as in Go. Go's release builds stamp it with ldflags
(the matching npm package built from the pinned commit: `7.1.2`); tsrs reads `TSRS_TS_VERSION` at build
time for the same purpose (source default `7.1.2`). Matching versions allow reuse when the diagnostic policy is also
compatible; fast mode rejects untagged reference caches and tsrs with the reference defaults rejects fast-mode caches.
Different versions simply rebuild from scratch, as in Go. Release
builds stamp `[workspace.metadata.typescript] nightly` (Cargo.toml), which names the matching nightly package;
release.yml checks that it was built from
the pinned commit (or a later one that changes nothing under tsc/) and that the binaries report it.

### Default library path

Go's embedded build reads libs from `bundled:///libs`, the npm (noembed) tsgo from its
executable directory; the path sorts differently against project files, which reorders `referencedMap` keys. The
npm tsrs packages ship the libs next to the binary, and a binary with a `lib.d.ts` beside it reads them from there
like the npm tsgo (`bundled::default_lib_path`); a `cargo` build keeps the embedded ones. `TSRS_LIB_PATH=<dir>`
overrides both (the oracles set it to tsgo's directory).

### Concurrency

Go runs the per-file snapshot and affected-file work on work groups; tsrs runs it on the calling
thread in a deterministic order (sorted paths). The transforms run on the checker threads; each
transformed file is then printed and written on the rayon worker pool, at most 4 writes at a time
([emit measurements](../notes/perf-emit.md)), so the `WriteFile` callbacks only touch thread-safe state.

### Build concurrency

`--builders N` sets the builder count: four by default, one under `--singleThreaded`, with a minimum of one.
With `--fast` the default comes from the machine and each project's checker count from the cores and its size
(`fast_build_builders`, `fast_build_checkers` in `crates/tsrs_compiler/src/checkerpool.rs`); a builder then waits
to start a project until the checkers estimated for the projects being built fit in twice the core count
([measurements](../notes/perf-build-fast-defaults.md)). An explicit `--builders` or `--checkers` turns this sizing off:
the other count stays at four and no project waits.
Builders take projects from Go's `Order()`, wait for upstream tasks and buffer their output. The reporter
prints those buffers in the same order. Completion signals use a mutex and condition variable; task state,
host caches and reporter types preserve the cross-thread ownership contract. A panicking builder releases
its waiters before the panic resurfaces.

Concurrent programs share the host's cached declaration and JSON source files, bound once and then read-only.
`TSRS_CHECK_SHARED=1` checks for writes to shared objects in debug builds. The incremental oracle fixtures cover
builder counts 1, 4 and 8, dependency errors, cycles, `--stopBuildOnErrors`, `--dry`, `--clean` and `--force`;
[the measurement note](../notes/emit-incremental.md) records the results.

Non-watch CLI builds free each completed program and its private arenas, with at most four outstanding frees.
Diagnostics retain detached source text for later reporting, while shared declaration and JSON files remain
owned by their cache generations. API builds also free finished programs' heap data with `free_unshared_program`
and release their arenas with the orchestrator's task regions.

### Shape signatures

Shape signatures follow Go: `computeDtsSignature` prints the `.d.ts` through `Program::emit` with
`EmitOnlyBuilderSignature`; files that were never shape-checked keep their version as signature (so the first edit
of a file after a cold build rechecks its importers, exactly like tsgo).

### Scenario harness

The Go scenario tables are closures, so `tools/oracle/tsctests/dump.sh` runs the Go tests once
with a recorder (`runner.patch` + `tsrs_dump.go`) and writes every scenario as JSON: inputs plus the file-system
ops of every edit, both in the incremental run and replayed from scratch for the non-incremental comparison. The
harness (`crates/tsrs_execute/tests/integration/tsctests`, part of the crate's integration binary) drives
`execute::command_line_with_testing` and replays them with a fake clock, the FS differ, the readable buildinfo and the
output sanitizer of `tsctests/sys.go`. Watch scenarios (`tscWatch/`, `tsbuildWatch/`) drive the watcher through
Go's mock watch backend (`tsctests/mockwatch.rs`); content-mapper scenarios use the in-process test mappers of
`tsrs_contentmappertest`.

CI's workspace tests dump the scenarios first and set `TSCTESTS_REQUIRE_DUMP`, so the test fails without them. Every
scenario must give Go's reference baseline byte for byte, except those listed with a reason in
`tsctests/known-failures.txt`; the test also fails when a listed scenario passes, so the list cannot go stale. Each
scenario runs in a child process of the test binary: thread arenas are never freed, and the 772 scenarios in one
process ran out of the compressed-pointer address range on Linux. The Go unit tests of the same package (outside the
scenario tables) are ported in `watch_shallow_test.rs`, `watcher_race_test.rs`, `watch_test.rs` and
`cancellation_test.rs`, except the ones those files and [the content-mapper note](../notes/contentmappers.md#not-ported-recorded-not-silently-dropped)
list as not ported.

## Validation

Build the CLI and conformance runner as described in [CONTRIBUTING.md](../CONTRIBUTING.md), then run:

```sh
./target/debug/tsrs-test run --suite all --baselines types,symbols,js,jsmap,sourcemap
./target/debug/tsrs-test show <suite/name> --js
```

The emit harness mirrors Go's pre- and post-emit programs, output ordering, declaration recompilation and
`noCheck` repeat. Its `baseline.DiffText` uses the `similar` crate's patience algorithm and unified format.
Go's own nondeterministic emit-test skip list is preserved.

### Emit oracle

Build tsgo from the TypeScript commit pinned in `Cargo.toml`, then set `TSGO` to that binary. Set `TSRS` to the
binary under comparison; it defaults to `target/release/tsrs`.

```sh
TSGO=/path/to/tsgo-ref TSRS="$PWD/target/debug/tsrs" tools/oracle/emit/run.mjs /path/to/tsconfig.json -- --noEmit false
TSGO=/path/to/tsgo-ref TSRS="$PWD/target/debug/tsrs" tools/oracle/emit/run.mjs /path/to/project -- --noEmit false --declaration --sourceMap --declarationMap
TSGO=/path/to/tsgo-ref TSRS="$PWD/target/debug/tsrs" tools/oracle/emit/run.mjs /path/to/project --buildinfo -- --noEmit false
```

`run.mjs` redirects `outDir`, `declarationDir` and `tsBuildInfoFile` to separate reference and Rust trees under
`target/scratch/emit-oracle/<name>`. It compares diagnostics, exit codes and emitted files byte for byte;
`--buildinfo` includes the build-info files. It preserves the project's incremental setting and has no `-b`
mode. Extra compiler flags follow `--`; `--name`, `--go-out`, `--rs-out` and `--json` configure the oracle.

Match both the compiler version and library location when comparing build info. The npm packages read libraries
beside the binary; Cargo builds use embedded libraries unless `TSRS_LIB_PATH` overrides them.

`tools/oracle/emit/monorepo.sh <root> [-j N] [--filter RE] [-- flags]` compares workspace packages whose build
script runs `tsc`. It requires a clean worktree, redirects outputs and checks that the worktree remains clean.
It emits packages with `-p`, including packages whose normal script uses `--build`; it does not validate build
mode. Its summary requires exactly one identical result per selected package and fails on differences,
NotImplemented exits, signals, timeouts, malformed or missing results, and an empty selection. Matching
nonzero compiler statuses from 1 to 4 are accepted. `tools/oracle/emit/test_monorepo.sh` checks it on a disposable
two-package fixture.

## Known limitations

Content-mapper conformance cases that need `runExternalCode` are not run yet.

The const-enum inliner checks property accesses during emit, so emit can change where a diagnostic is first
reported, as in tsgo. A `--noEmit` run does not take that path. Match the pinned TypeScript source, compiler
version and library layout when investigating a porting difference.
