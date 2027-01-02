# Using tsrs

Install 7.1.0-beta.tsrs3 in your project, then run it in place of `tsc`:

```sh
pnpm add -D tsrs@7.1.0-beta.tsrs3
pnpm exec tsrs -p path/to/project           # compile
pnpm exec tsrs -p path/to/project --noEmit  # type check only
pnpm exec tsrs -p path/to/project --fast    # opt into tsrs performance modes
pnpm exec tsrs -p . --extendedDiagnostics   # counters and timings
pnpm exec tsrs --version
```

You can also run it without installing it in the project: `pnpm dlx tsrs@7.1.0-beta.tsrs3 -p .`.
Your existing `tsconfig.json` controls compilation. tsrs emits JavaScript and declarations according to those
options by default, just like `tsc`; pass `--noEmit` when you only want type checking.

See [TypeScript compatibility](COMPATIBILITY.md) for supported features and known gaps, including unsupported
commands such as `--init`, and [differences from pinned TypeScript](DEFAULTS.md) for detailed
comparisons.

`tsrs --watch -p .` and `tsrs -b --watch` rebuild when files change, like `tsc`. On Linux a rebuild starts when the
editor closes the saved file, so it never checks a half-written file and adds no fixed delay. macOS (FSEvents) reports
no close, so there a rebuild starts when the save's event arrives (about 13 ms after it), and waits while the file is
still empty (a save that truncated it and has not written yet) or while a tool is writing several files (a formatter,
a checkout). A program that writes one file in several pieces with pauses between them can still start two rebuilds;
the second has the right result. When FSEvents is unavailable the watch uses kqueue, which needs a file descriptor
per watched file; tsrs raises its descriptor limit as far as the system allows and says so if that is not enough.

## Performance options

**7.1.0-beta.tsrs3** defaults to pinned TypeScript's four checkers, file assignment and checker history, with
eager members. Internal optimizations that preserve compiler behavior, including control-flow memoization and
parallel parsing, remain enabled in both modes.

TypeScript itself can report different diagnostics when checker count or file order changes. Default mode
preserves this upstream behavior; see the [known cases](../notes/open-history-dependence.md).

`--fast` or `TSRS_FAST=1` enables the fast preset for compilation, watch and `--build`:

| Setting | Default | Fast preset |
| --- | --- | --- |
| Checker count | 4, capped by file count | Adapts to CPU and project size, up to 32; `--build` gives each project one checker per 32 checked files, at least one per 8 cores (1–4) |
| `--build` builders | 4 | The core count up to 8 or a quarter of the cores, whichever is greater, from 4 to 16 |
| Scheduling | Go's file assignment and visit order | Directory locality, work stealing, and file splitting/module affinity when eligible |
| Checker history | Go's behavior | Canonical handling of selected history-dependent cases |
| Additional checker caches | Indexed-access cache off (the union-front and inference-walk caches are on in both modes: they skip only work that creates and instantiates nothing); an exact `keyof` cache that keeps the instantiation counts; key-property search, contextual-type lookups and const type-parameter checks instantiate as tsgo does | That cache on, plus steady-state caches for `keyof` over mapped/union types, remapped-type generic checks and verified top-level alias instantiations during member resolution; skips the instantiations of subtype reduction's key-property search, of a repeated contextual-type lookup, of the const type-parameter check of a contextual type without type variables and of union members a distributive conditional type's literal tag rules out, which can leave a statement under the TS2589 limit where tsgo reports it |
| Union traversal | Check members in Go's order | When a union pairs an indexed access with a conditional type, try the conditional first if the check can stop on failure. This can avoid recursive instantiations and change whether TS2589 fires. Checks that report errors, match union members by position or use `--checkerAssignment go` keep Go's order. |
| Return-type inference | Go's walk, run to the end | A walk from a call's contextual type to a declared return type that names none of the call's type parameters can infer nothing; it stops after 100,000 steps and the call reports TS2589. tsgo runs it to the end, which took 10.2M steps and 6.6 s on one call in elysia. A call that needs more steps gets this TS2589 even where tsgo stays under its own limits ([`TSRS_DEAD_RETURN_INFERENCE`](DEBUGGING.md#return-type-inference-that-cannot-add-a-candidate-tsrs_dead_return_inference)) |
| Shared results | Off | One-shot compilations with more than one checker (not watch mode or `--build`): a checker builds an unannotated top-level variable's type from another checker's finished result instead of computing it again ([`TSRS_SHARED_RESULTS`](DEBUGGING.md#shared-declaration-results-between-checkers-tsrs_shared_results)) |
| Type members | The reference's member layouts: class, interface and tuple members are instantiated on first use | The same, plus lazy `keyof` mapped-type members and shortcuts for conditional/inference mappers and tuple literal indexes |
| Declaration parsing | Eager | Lazy `.d.ts` member parsing in batch/incremental compilation and non-watch builds when declaration checking is skipped |
| Finished leaf files | Freed on eligible one-shot `--noEmit` runs, including cold and warm incremental checks | Freed on eligible non-incremental one-shot `--noEmit` runs |

The preset keeps compiler options such as `strict`, `skipLibCheck` and `noCheck` as configured. Lazy declaration
parsing requires `skipLibCheck` or `noCheck`; in build mode every built project must qualify. Memory targets and
persistent cost caches require their own size or path. Experimental shared type graphs remain off; see
[internal switches](DEBUGGING.md#fast-mode-and-reference-defaults).

Leaf freeing requires a Unix build with compressed pointers and a one-shot `--noEmit` run
without declaration output or `--explainFiles`. With `--incremental`, only the default mode can free leaves,
and only when the build info file is absent. By default, the checker upper bound
computed before files are loaded must be at most 16; reducing the count later for a small program does not
enable it. `TSRS_FREE_LEAVES=1` bypasses that count limit only. Lint requests free a leaf once its rules have
run, with the request's thread count as the checker upper bound, unless they report type errors for a project
with declaration output. See the
[full eligibility rules](DEBUGGING.md#freeing-checked-leaf-files-tsrs_free_leaves).

### Side effects

- TypeScript's own checker-count and file-order sensitivity also applies to tsrs. Fast mode additionally changes
  scheduling, checker history and lazy instantiation. Known check-order, recursive-type and instantiation-limit
  cases can add or remove diagnostics, change their locations or message text, and change the exit status;
  see [known cases](../notes/open-history-dependence.md) and the
  [compatibility table](COMPATIBILITY.md#what-it-does-and-doesnt-do).
- Fast mode reduces memory use through lazy type members and lazy declaration parsing. Additional checker threads
  and caches can offset those savings; the overall speed and peak-memory impact depends on the workload.
- In one-shot compilations, whether a checker computes a shared declaration's type or reuses another checker's
  result depends on which got there first, so the order in which types are created varies between runs. Type ids only
  break ties in a union's printed member order and in the recursion cutoff for deeply nested types; in principle a run
  could print such a union in another order or report a diagnostic at that cutoff differently. No tested project has
  shown it ([notes](../notes/design-shared-results.md)). `TSRS_SHARED_RESULTS=0` turns sharing off.
- Type, symbol and instantiation counters reflect different work. Work stealing can make counters vary between
  runs even when diagnostics match.
- Changing checker history or lazy-member settings rejects incompatible `.tsbuildinfo` caches. Switching the
  preset on or off can therefore require a fresh check on the next incremental compilation or build. Upgrading tsrs,
  or switching to a build from another commit, does the same in every mode: a `.tsbuildinfo` written by another tsrs
  build, or by tsgo, is checked again, as tsgo does after a TypeScript upgrade.

### Precedence and scope

For compilation, `--lsp` and `--api`, only `TSRS_FAST=1` enables the environment preset; unset, `0` and other values
leave it off. An explicit `--fast` value overrides the environment. The flag accepts `true` or `false` and works
in response files; it is a CLI option, not a `tsconfig.json` compiler option.
`--lsp` and `--api` have no `--fast` option, but they read `TSRS_FAST` too: a language-server or API process that
inherits `TSRS_FAST=1` uses lazy members, canonical checker history and its additional caches. Declaration parsing
stays eager there, and finished files are not freed.

The linter (`tsrs --lint` and `tsrs-lint`) enables the fast preset unless `TSRS_FAST=0`; all other values keep it
enabled. Individual feature environment overrides still apply.

```sh
TSRS_FAST=1 pnpm exec tsrs -p .                 # enable the preset
TSRS_FAST=1 pnpm exec tsrs -p . --fast false    # disable the environment preset
pnpm exec tsrs -p . --fast --noLazyMembers     # fast preset without its lazy-member shortcuts
```

Individual feature flags and their environment overrides take precedence over the preset, regardless of where
`--fast` appears. `--fast false` disables the preset; it does not clear explicit settings such as `--lazyMembers`,
`--checkerAssignment locality` or `TSRS_LAZY_DTS=1`. For a comparison with the reference defaults, leave those overrides unset
and use `--fast false`. Match any explicit `--checkers` or `--singleThreaded` option on the reference compiler too.

### Individual controls

Alongside the supported `tsc` flags, tsrs offers these controls:

- `--checkers N` sets the number of checker threads (default 4). In fast mode, tsrs uses one per core up to 16 cores
  (a container's CPU limit counts as cores, rounded up with Linux cgroup v2 and down with v1), then the greater of 16
  and half the cores, capped at 32. Beyond 4 checkers, a program with fewer than 32 type-checked files per checker
  gets fewer, down to 4. There are never more checkers than files. `--build` defaults to 4 per project in both
  modes. Go's default history can produce different diagnostics at different checker counts.
- `--singleThreaded` uses one thread and avoids duplicating state across checkers.
- `--fast --checkerCostCache <file>` remembers how long each file took to check and uses that to balance threads on the next
  run (up to ~15% faster on repeated runs).
- `--fast --maxMemory <size>` (for example `12G`; `--noEmit` checks only) keeps the process near that much memory: above it,
  tsrs replaces its largest checker with a fresh one, trading CPU for memory. The diagnostics are the same.
- `--checkerAssignment go` selects the default tsgo file assignment and checker history; `locality` opts into static
  locality assignment and canonical history. Explicit assignments disable work stealing.
- `--lazyMembers` opts into the fast preset's lazy-member shortcuts alone (lazy `keyof` mapped-type members and the
  conditional-mapper, inference-mapper and tuple literal-index shortcuts); `--noLazyMembers` disables
  them even in fast mode. `TSRS_LAZY_MEMBERS=1` / `0` provides the environment equivalent; the explicit CLI flags win.
  Class, interface and tuple members use the reference's lazy member layouts with either setting.
- `TSRS_LAZY_DTS=1` enables lazy declaration parsing in eligible modes; `TSRS_LAZY_DTS=0` disables it even in fast
  mode. This is separate from lazy checker members.

`--fast`, `--checkers` and `--singleThreaded` work with `--build`. The other tsrs-only flags listed above are
rejected with `--build`; use the supported environment overrides where applicable.

## Native packages

The launcher installs the appropriate optional `@tsrs/<os>-<arch>[-<libc>]` dependency for your platform.
See the [compatibility table](COMPATIBILITY.md#what-it-does-and-doesnt-do) for platform support and limitations.
Set `TSRS_BINARY=/path/to/tsrs` to run a locally built binary through the same launcher.

On Linux, the `-gnu` packages need glibc 2.34 or newer (Ubuntu 22.04, Debian 12, RHEL 9). On an older system, install the
static `-musl` package next to `tsrs` and point `TSRS_BINARY` at it:

```sh
pnpm add -D @tsrs/linux-x64-musl
TSRS_BINARY=$PWD/node_modules/@tsrs/linux-x64-musl/tsrs pnpm exec tsrs --version
```

npm needs `--force` to install that package on a glibc system, also with `npm ci`.

The package version starts with the TypeScript version it ports: `7.1.0-beta.tsrs3` is the third tsrs release
following TypeScript `7.1.0-beta` ([versioning](RELEASING_CRATES.md#versioning)). For a source checkout, `Cargo.toml`
records the exact TypeScript commit. Follow
[the reference compiler workflow](../CONTRIBUTING.md#reference-compiler) when reproducing bugs or checking fixes.

## Incremental linting

`tsrs-lint headless --incremental` type-checks and lints the files that the changes since the last run can affect, and
reports what the last run found in the others. The output is that of a full run. Oxlint passes no flags of its own, so
the environment can turn it on:

```sh
TSRS_LINT_INCREMENTAL=1 TSRS_LINT_BUILD_INFO_DIR=.cache/tsrs-lint oxlint --type-aware --type-check
```

`--build-info-dir <directory>`, or `TSRS_LINT_BUILD_INFO_DIR`, is where the results are kept; without it, they go to
`node_modules/.cache/tsrs-lint`. Each tsconfig has two files there. Changes are found by content, not by modification
time, and paths are relative to the tsconfig, so CI can save the directory and restore it in another checkout.

- A change is followed by name, to the files that import what it changes. An edit inside a function lints one file. An
  edit of an exported type also lints the files that import that name, and those that see the type through other names.
  A new export, or a deleted file, lints the files that import it.
- A change of a global declaration or an ambient module (`declare module "name"`) lints every file, and so does one that
  reaches more than a fifth of the project, which takes longer to follow than to lint.
- A change of the rules, their order or their options lints the files that they apply to. A change of a tsconfig, or another build of
  tsrs, lints every file.
- With `--fix`, a file with a report is linted again, because the edits are not stored.
- The first run takes longer than a run without the flag, because it computes the declarations of each module.
- A partial request that asks for fewer than 1/64 of a large tsconfig's root files (512 or more) reuses an existing
  cache, but skips creating a new one so overlapping superset tsconfigs do not write oversized caches for a handful of
  files.
- A project with `contentMappers`, or that references one, is always linted in full.

`TSRS_LINT_INCREMENTAL_STATS=1` prints how many files of each tsconfig were linted.

## Incremental stat cache

Standalone `tsrs --noEmit --incremental` keeps a small stat-cache sidecar outside the project directory (leaving the
project tree and `.tsbuildinfo` identical to `tsc`) so repeated unchanged runs skip opening and parsing source files
once every source, config, watched directory, symlink, and negative resolution probe matches its recorded metadata and
racy-clean window.

- Default directory: `$XDG_CACHE_HOME/tsrs/statcache`, or `~/Library/Caches/tsrs/statcache` on macOS,
  `~/.cache/tsrs/statcache` on Linux, and `%LOCALAPPDATA%\tsrs\statcache` on Windows. Writes to the default directory
  opportunistically prune sidecars older than 14 days and keep at most the 512 most recently updated entries.
- Override directory: set `TSRS_STAT_CACHE_DIR=/path/to/dir`.
- Disable completely: set `TSRS_STAT_CACHE_DIR` to `""`, `0`, `off`, or `none`.

## Other ways to use tsrs

- [Editor setup](LSP.md#editor-setup): run the language server with `tsrs --lsp -stdio`.
- [Type-aware linting](../tools/tsgolint/README.md): `tsrs --lint headless`, or the npm `tsrs-lint` command, is the
  backend `oxlint --type-aware` runs (`OXLINT_TSGOLINT_PATH=node_modules/.bin/tsrs-lint`).
  `oxlint --type-aware --type-check` also reports TypeScript diagnostics for the files Oxlint selects and global
  diagnostics on each configured program's tsconfig
  ([details](../tools/tsgolint/README.md#type-checking-in-the-lint-run)). It can also
  [reuse the results of the last run](#incremental-linting).
- [JavaScript API](NODE_API.md#javascript-api): TypeScript 7's synchronous and asynchronous APIs.
- [WebAssembly](../npm/tsrs-wasm/README.md): single-threaded compilation in Node and browsers.
- [Build from source](../CONTRIBUTING.md#build): native and WebAssembly builds and the development workflow.
