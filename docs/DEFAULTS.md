# Differences from pinned TypeScript

This page records known differences from the Go implementation of TypeScript at the commit pinned in
[`Cargo.toml`](../Cargo.toml), currently [`715a8bf8d11b`](https://github.com/microsoft/TypeScript/tree/715a8bf8d11b6ffac48be74167ea8caefa09e7a7/tsc)
(`typescript@7.1.2`). It covers changed defaults, unsupported features and
remaining parity gaps. These are comparisons with that pinned compiler, not with TypeScript 5/6 or a newer nightly.
The [compatibility table](COMPATIBILITY.md#what-it-does-and-doesnt-do) summarizes support and conformance.

Go paths are relative to `tsc/internal/` in a microsoft/TypeScript checkout, Rust paths to `crates/`.

## Shared defaults

The compiler, build, watch and type-acquisition option declarations match the reference, as do the named enum
maps and the 116 bundled library files. An option being declared does not mean its feature is implemented;
unsupported commands and API behavior are listed below.

The computed compiler defaults follow `core/compileroptions.go`: target, module kind and resolution, strictness,
JavaScript checking, class fields and declaration emit. CLI builds default to four builders, or one with
`--singleThreaded`; `--fast` picks the builder count from the machine (table below). Library selection follows
the target. Ordinary language-server formatting defaults remain
four spaces and `"\n"`; the limits below apply to explicit client settings.

TypeScript's checker caches make some diagnostics depend on checker count and file order. Default mode
preserves this upstream behavior. The [recorded cases](../notes/open-history-dependence.md) compare different
counts, assignments and visit orders; such differences alone do not establish varying diagnostics across
repeated default-mode runs with identical inputs and settings.

## Command line

Compilation defaults to the pinned TypeScript checker settings. Its opt-in fast preset is enabled
by `--fast` or `TSRS_FAST=1`, which refer to the same settings in this table.
The linter (`tsrs --lint` and `tsrs-lint`) enables the preset by default; `TSRS_FAST=0` disables it. See
[side effects and precedence](USAGE.md#side-effects) before enabling it.

| setting | tsgo | tsrs |
| --- | --- | --- |
| Checker count without `--checkers` | 4 | 4. `--fast` uses every core up to 16 (1 checker on 1 core; a container's CPU limit counts as cores, rounded up with Linux cgroup v2 and down with v1), then the greater of 16 and half the cores, capped at 32. Beyond 4 checkers it also needs 32 checked files per checker. `--build --fast` gives each project one checker per 32 checked files, at least one per 8 cores (1–4) and at most the count above, and starts a project only when the checkers estimated for the projects being built stay within twice the core count; `--build` without `--fast`, or with `--builders`, keeps 4 per project. Both compilers finally clamp to 1–256 and the file count |
| Builder count without `--builders` (`--build`) | 4 | 4. `--fast` uses the greater of the core count up to 8 and a quarter of the cores, from 4 to 16 (8 on 8–35 cores); with `--checkers` it keeps 4. `--singleThreaded` uses 1 in both compilers |
| How files are split across checkers | FENNEL association | The same by default. `--fast` uses directory-subtree groups with work stealing, file splitting and module affinity when eligible. Explicit `--checkerAssignment` / `TSRS_CHECKER_ASSIGNMENT` overrides the preset and disables stealing |
| Checker history | tsgo's: which file reports some diagnostics depends on check order | The same by default. `--fast` enables canonical history, a tsrs-only checker cache (indexed-access; the union-front and inference-walk caches are on in every mode) and shortcuts that can skip instantiations that count toward TS2589. These include subtype reduction's key-property search, a repeated contextual-type lookup, the const type-parameter check of a contextual type without type variables and [union traversal](USAGE.md#performance-options). `go` assignment restores tsgo's history ([details](../notes/fix-history-dependent-diagnostics.md)) |
| Lazy checker members | Member layouts: class, interface and tuple members are instantiated on first use | The same by default. `--fast` or `--lazyMembers` adds lazy `keyof` mapped-type members and other instantiation shortcuts; `--noLazyMembers` / `TSRS_LAZY_MEMBERS=0` overrides the preset. Reduced instantiation can change diagnostics near a depth limit ([known exceptions](../notes/open-history-dependence.md)) |
| Additional memory-saving modes | No corresponding tsrs switches | With a memory target, both modes track [leaf registrations](DEBUGGING.md#freeing-checked-leaf-files-tsrs_free_leaves) on eligible non-incremental `--noEmit` runs. Default mode can also track them on incremental checks. Other runs skip tracking unless explicitly enabled. The file graph retains syntax and symbols until it drops. With `--fast`, eligible batch or incremental checks and non-watch builds with `skipLibCheck` or `noCheck` parse `.d.ts` members lazily. `--maxMemory` remains an explicit target |
| Types, Symbols and Instantiations counters | Counts the work of its checkers | Counts tsrs's work; checker count, assignment, caches and lazy members can all change the values. Matching `--checkers` alone does not make these counters identical |
| Parallel parsing | Goroutines scheduled by the Go runtime | A thread pool of `min(available parallelism, 32)`, overridden by a positive `RAYON_NUM_THREADS`; `--singleThreaded` disables parallel parsing. With more than one builder, `--build` parses a loader round of fewer than 128 files on the builder thread |
| Incremental startup | Reads tsbuildinfo, then builds the program | Both at once on two threads, unless `--singleThreaded` |
| tsbuildinfo contents | tsgo's fields | tsgo's fields plus `tsrsVersion`, the tsrs build that wrote the file (release, TypeScript commit and tsrs commit). A cache from another build or from tsgo gets a fresh check, as tsgo does for another TypeScript version; a build that cannot name its tsrs commit checks everything every time, and `--build --verbose` says so instead of reporting TS6381. Opt-in modes add `tsrsPerformance`; canonical history also adds `tsrsCanonicalCheckSignature` and `tsrsInterfaceFiles`. Changing history or lazy members invalidates incompatible cached diagnostics |
| `--version` | `Version <TypeScript version>` | Appends `(tsrs <release>, microsoft/TypeScript@<commit>)`. Unstamped source builds use `7.1.2`; npm builds use the pinned package version on both sides |
| `--init` | Writes a tsconfig.json | `error: --init is not supported by tsrs.` on stderr, exit status 5, no file written |
| `--help`, `--all`, `-b --help` | Full option help | A version line and short usage, exit status 0 |
| No tsconfig.json and no files | Version and full help, exit status 1 | Version and one usage line, exit status 1 |
| `--locale` | Translates messages | Accepted; messages stay in English |
| `--locale` validation | Checks the tag against the language registry: `--locale zz` gives TS6048 and exit status 1 | Checks only that the tag is well formed: `--locale zz` is accepted |
| `--generateTrace` | Writes a trace | Warns `Failed to start tracing` and runs without it |
| `--pprofDir` | Writes CPU and memory profiles | Parsed and ignored. `--lsp -pprofDir` prints the "will be written" line but writes nothing |
| `Memory used` in `--diagnostics` | Live heap after two garbage collections | Process resident set size |
| `Memory allocs` in `--diagnostics` | Number of allocations | Always 0 |
| `Bind time` in `--diagnostics` | The bind pass | Near 0: the parallel loader binds each file right after parsing it, so `Parse time` includes binding. `--singleThreaded` binds in a separate pass and reports it |
| `--diagnostics`, `--extendedDiagnostics` output | Compiler statistics | Adds subphase timings, program-load counts and lazy-member counters. Filesystem-call, lazy-list and lazy member table counters have been removed |
| Uncaught panic during CLI compilation | Exit status 2 with a Go stack trace | The compilation thread's panic maps to exit status 5; unflushed output can be lost. Panics before that thread starts, in LSP or in API mode have different handling |
| Stdout | Unbuffered | Buffered, flushed at exit and on watch status lines, so stdout and stderr can interleave differently |
| Stack size | Growing goroutine stacks; `TS_GO_DEBUG_STACK_LIMIT` overrides the runtime maximum | Fixed stack reservations: 512 MiB for compilation, checker and API threads, 256 MiB for parse workers; no equivalent override |
| Concurrent filesystem calls | Separate limits of 128 blocking calls, 128 reads and 32 writes | No separate filesystem semaphore; worker concurrency still limits the calls in flight |
| Existence probes on Windows | One system call per path, then cached | One-shot compilations read each probed directory once and answer from the listing, including config globs; names a listing cannot decide still go to the system. The real path of a listed file that is not a link is its directory's real path and its name, also for a file that cannot be opened, whose path tsgo leaves as given. Off for `--build`, `--watch`, the language server and the API, and from the first write (notes/perf-windows-directory-listings.md) |
| Default lib location | Embedded source builds; npm builds require libs beside the executable | The same build-time choice since 0.17.0 (`noembed` for npm), plus the `TSRS_LIB_PATH` override. npm binaries have no embedded fallback |
| Case sensitivity detection | At startup | On first use (same test) |
| Realpath on Linux | `O_PATH` and `/proc/self/fd`, falling back to walking symlinks | Rust's `std::fs::canonicalize` |
| Memory management | Go garbage collection; honors Go runtime environment settings | Arenas and mimalloc. On Linux, huge pages are enabled for eligible arena allocations; `tsrs` starts mimalloc on a 256 MiB 4 KiB starter arena so short commands, small and medium builds, `--watch`, `--lsp` and `--api` stay on 4 KiB heap pages, while large one-shot compiles use 2 MiB transparent huge pages for subsequent mimalloc arenas (adding up to about 6% peak memory on large builds, and up to 10% for several builds at once; set `TSRS_HUGE_HEAP_PAGES=0` for a 4 KiB heap everywhere while keeping arena THP, or `TSRS_HUGE_HEAP_PAGES=1` for huge heap pages from the start). Large builds can need up to about 6% more memory, and several at once up to 10%; if a build is killed for memory after upgrading, set `TSRS_HUGE_HEAP_PAGES=0`. Lint runs (`tsrs --lint`, `tsrs-lint`) use huge pages for every arena allocation and restart once with `MIMALLOC_ALLOW_THP=1` for the heap unless `TSRS_LINT_HUGE_PAGES=0` or `TSRS_HUGE_HEAP_PAGES=0` is set. Go runtime variables have no effect |
| Arguments that aren't UTF-8 (Unix) | Kept as bytes for file lookups; diagnostics print each run of invalid bytes as U+FFFD | Each run of invalid bytes becomes U+FFFD before parsing, so diagnostics match but lookups use the replaced name: a file whose name isn't UTF-8 (possible on Linux) is not found |
| Source files that aren't valid UTF-8 | Read as bytes: each invalid byte is one invalid character, and emit copies it | Each invalid sequence becomes one U+FFFD when the file is read. Emitted JavaScript has U+FFFD where tsgo copies the bytes; a column after a multi-byte invalid sequence on the same line is one smaller for each byte after the first; and in a regular expression with the `u` or `v` flag, an invalid byte at the end of a character class range is a real U+FFFD to tsrs: `/[a-<0x80>]/u` (one raw byte) gets TS1516 and exit status 2 from tsgo but no error from tsrs, and `/[<0x80>-a]/u` gets TS1517 instead of TS1516 ([nightly port notes](../notes/typescript-7.1-nightly-ports.md), entry 54) |
| Names in `export { }` inside a nested namespace | Their order can decide whether an outer namespace counts as instantiated: looking up one name can make the lookup of the next search the wrong namespace ([microsoft/TypeScript#66115](https://github.com/microsoft/TypeScript/issues/66115)) | The order doesn't matter, as in TypeScript 6. TS2708 can be missing or extra compared with tsgo; in namespaces that aren't ambient, where such exports are an error (TS1194), the emitted JavaScript can also lack a namespace that tsgo emits |
| tsrs-only flags with `-b` | — | The tsrs-only flags (`--checkerAssignment`, `--checkerCostCache`, `--maxMemory`, `--lazyMembers`, `--noLazyMembers`) are rejected with TS5072 |

The preset is supported by ordinary compilation, watch and build mode. `--fast` works in response files and is
not a `tsconfig.json` compiler option. An explicit `--fast` value overrides `TSRS_FAST`; per-feature flags and
environment overrides take precedence over the preset. `--fast false` leaves those individual settings in effect.
Compiler checking options stay as configured. Internal optimizations that preserve compiler behavior, including
control-flow memoization, stay enabled in both modes. Memory targets, persistent cost caches and experimental
features still require their own settings; see [preset boundaries and eligibility](USAGE.md#performance-options).
Runtime/platform differences and unsupported features below are unchanged.

The tsrs-only flags are described in [Performance options](USAGE.md#performance-options). Sources:
[`checkerpool.rs`](../crates/tsrs_compiler/src/checkerpool.rs),
[`execute.rs`](../crates/tsrs_execute/src/execute.rs),
[`statistics.rs`](../crates/tsrs_execute/src/tsc/statistics.rs),
[`buildinfo.rs`](../crates/tsrs_incremental/src/buildinfo.rs) and
[`bundled.rs`](../crates/tsrs_vfs/src/bundled/bundled.rs).

## Watch mode

| setting | tsgo | tsrs |
| --- | --- | --- |
| Linux backend | fanotify when the kernel and filesystem support it, otherwise inotify | inotify (fanotify isn't ported) |
| Windows | `ReadDirectoryChangesW`, with a 1 MB buffer per watch | The same, with 128 KB for a watch that is not recursive (a waiting read keeps its buffer in memory). When the watched directory itself is deleted, a cycle always follows; tsgo can miss it when its previous cycle ends first |
| When a change starts a rebuild | First event after a quiet period | CLI watch waits for the writer to close the file (inotify), or while the file is empty (FSEvents, kqueue, Windows), for up to 1000 ms without writes or 2000 ms after the first write |
| FSEvents batch touching several files | Fires at once | Waits for 50 ms of quiet |
| FSEvents streams | A stream can watch multiple roots | Gives up to 256 roots their own streams; additional roots share streams. Uses a `USER_INITIATED` dispatch queue |
| When to watch a parent recursively | At least 10 watches under the parent | At least 10 distinct children of the parent with watches |
| kqueue descriptor limit | Raised by the Go runtime | Raised by tsrs, which reports when it isn't enough |
| Events that start a rebuild | Every relevant event; `--watch` skips the files its builds wrote | `-b --watch` also skips new directories that no project's wildcards match, that lead to no directory it watches, outside `node_modules` (`--watch` runs a cycle for them, as tsgo does); rescans files changed during the first build; watches directories reached through symlinks; rebuilds on case-only renames |
| Parsed files in `-b --watch` | Reparsed every cycle | Within each [watch graph](../notes/watch-memory.md) unchanged files can be reused without reading when no event names the file. A replacement reparses the files it needs. |
| Backend override | none | `TSRS_WATCH_BACKEND=kqueue` uses the macOS fallback |

Write settling is enabled for `--watch` and `-b --watch`, not the language server. The backends and consolidation
rules are shared, so other watcher differences can also affect the language server. Sources:
[`tsrs_fswatch`](../crates/tsrs_fswatch/src), [`watcher.rs`](../crates/tsrs_execute/src/watcher.rs) and
[`watchmanager`](../crates/tsrs_execute/src/watchmanager/mod.rs).

## Language server

| setting | tsgo | tsrs |
| --- | --- | --- |
| Automatic type acquisition | On by default for `--lsp` (the CLI passes a typings location and npm) | Not ported |
| Telemetry | Performance, project and request-failure telemetry when enabled | Request-failure events, including flaky diagnostics; performance and project telemetry are not ported |
| `trackFlakyDiagnostics` check | Runs a full emit (writing nothing) between the two diagnostic passes | Runs the passes back to back; does not exercise emit-induced changes |
| Indent, tab and base indent size | No limit | Capped at 100 |
| Trailing whitespace after the last token (formatting with `trimTrailingWhitespace`) | Re-trims lines between trailing comments, which can return the same delete edit twice; with CRLF line endings this also trims the spaces after a `//` comment followed by another comment | Trims each line once (clients reject overlapping edits) and keeps those spaces. The [formatter oracle](../crates/tsrs_ls/tests/integration/format/oracle_test.rs) lists the 2 of 13,198 corpus files this changes |
| Integer preferences (`tabSize`, `indentSize`, `baseIndentSize`, `maximumHoverLength`) | Go `int` (64-bit on 64-bit builds) | 32-bit storage; values within the 64-bit range can wrap when narrowed. Formatting `tabSize` is also narrowed to 32 bits |
| `locale` from the client | Parses BCP 47 tags and uses available translations | Accepts any non-empty string; messages stay in English |
| `GOMEMLIMIT` (from `js/ts.server.goMemLimit`) | Memory limit | No effect |
| Async request threads | A goroutine per request, scheduled by `GOMAXPROCS` | Starts workers as needed and retains up to `max(4, available parallelism)` idle workers. New work is limited by available parallelism; returning from a blocking wait can temporarily exceed it |
| Background queue | Unbounded goroutines | 6 workers |
| After the idle cache clean | `runtime.GC()` | No additional collection step |
| Profiling commands, `runGC` | Supported | `MethodNotFound` |
| Parent process watchdog on Windows | Supported | Not ported |

[Language server](LSP.md) has the threading model and other known gaps. Sources:
[`server.rs`](../crates/tsrs_lsp/src/server.rs), [`workerpool.rs`](../crates/tsrs_lsp/src/workerpool.rs),
[`runslots.rs`](../crates/tsrs_core/src/runslots.rs),
[`userpreferences.rs`](../crates/tsrs_ls/src/lsutil/userpreferences.rs) and
[`format/api.rs`](../crates/tsrs_ls/src/format/api.rs).

## API

| setting | tsgo | tsrs |
| --- | --- | --- |
| API build orchestrator concurrency | Requested builder/checker settings | Forces `singleThreaded`, so building, parsing and checking run serially |
| Callback re-entry that waits for a resource held by its caller | Can deadlock | Rejected immediately in sync mode; after a 10 s grace period in async mode. A slow async callback can also cause an unrelated waiter to be rejected |
| `-cwd=""` | Panics | Uses the current directory |
| `-useCaseSensitiveFileNames` after a non-flag argument | Ignored; the OS default remains | The parser stops, but a separate argument scan notices the flag and can replace the OS default with `false` |
| Unknown `-callbacks` name | Panics with a stack trace, exit status 2 | Error message, exit status 2 |
| Windows named pipes | Supported | Not ported |

[Node API](NODE_API.md) has the rest. Sources: [`api.rs`](../crates/tsrs_cli/src/api.rs) and
[`reentrancy.rs`](../crates/tsrs_api_transport/src/reentrancy.rs).

## Option parsing edge cases

- **`moduleDetection` number with no name, sent through the API.** tsgo keeps the raw value, which the parser treats
  like legacy detection. tsrs preserves the raw number for serialization but leaves the typed field unset and
  computes the default (`force` for `node16` through `nodenext`, otherwise `auto`), so files can become modules where
  tsgo leaves them scripts. This is a parity gap, not an intentional compiler default.
- **Enum option given as a number with no name** (reachable through tsbuildinfo options). tsgo converts any number to
  the enum (`"module": 42` gives `ModuleKind(42)`). tsrs looks the number up in the enum map and falls back to unset.
- **`watchInterval`** uses Go `int` (64-bit on 64-bit builds) and 32-bit storage in tsrs. Neither side implements
  polling with this option.
- **`builders` from the API below 1** queues nothing in tsgo; tsrs ignores it because API mode always uses 1.
- **Content mappers:** with `contentMappers`, tsrs leaves a mapped file's own `.d<ext>.ts` output out of wildcard
  includes when the mapped source is also included. tsgo includes it, which can give TS5055 on a later emit.

The numeric tsbuildinfo path is separate from API JSON decoding: API `target`, `module`, `jsx` and
`moduleResolution` retain arbitrary int32 values in both compilers. Sources:
[`gojson.rs`](../crates/tsrs_tsoptions/src/gojson.rs),
[`parsinghelpers.rs`](../crates/tsrs_tsoptions/src/parsinghelpers.rs),
[`compileroptions.rs`](../crates/tsrs_core/src/compileroptions.rs) and
[`tsconfigparsing.rs`](../crates/tsrs_tsoptions/src/tsconfigparsing.rs).

## Environment variables

tsrs reads the same `FORCE_COLOR`, `NO_COLOR`, `TERM`, `TS_WATCH_DEBUG` and `TS_CONTENT_MAPPER_DEBUG` as tsgo, and
`HOME` and `XDG_CACHE_HOME` for the typings cache location.

tsgo variables tsrs ignores:

- `TS_GO_DEBUG_STACK_LIMIT` (stack sizes are fixed).
- `OS`, `WT_SESSION`, `TERM_PROGRAM`, `COLORTERM` (tsgo uses them only to color `--help`).
- `TERMUX_EXEC__PROC_SELF_EXE` (Android).
- The Go runtime's `GOGC`, `GOMEMLIMIT`, `GOMAXPROCS`, `GODEBUG` and `GOTRACEBACK`.

tsrs-only variables that change behavior:

| variable | default | effect |
| --- | --- | --- |
| `TSRS_FAST` | on for linting; off elsewhere | Linting enables the fast preset unless set to `0`; elsewhere, only `1` enables it. An explicit `--fast` value takes precedence. `--lsp` and `--api` processes that inherit `TSRS_FAST=1` use lazy members and canonical history |
| `TSRS_CHECKER_ASSIGNMENT` | `go`; `locality` in fast mode | Explicit assignments override the preset and disable stealing; `go` uses tsgo's file split and checker history |
| `TSRS_MAX_MEMORY` | off | Same as `--maxMemory` |
| `TSRS_LAZY_MEMBERS` | off; on in fast mode | Same as `--lazyMembers` / `--noLazyMembers`; explicit CLI flags win |
| `TSRS_LAZY_DTS` | on for embedded libraries in watch and standalone LSP, and for eligible fast-mode compilations | `1` enables lazy declaration member parsing in batch and incremental builds with skipped declaration checking. `0` / `off` disables it everywhere. The API keeps eager parsing. |
| `TSRS_LIB_PATH` | unset | Directory to load the default libs from |
| `TSRS_HUGE_HEAP_PAGES` | on past 256 MiB | Linux only. `tsrs` starts mimalloc on a 256 MiB 4 KiB starter arena and enables 2 MiB transparent huge pages for later mimalloc arenas in large one-shot compiles (up to about 6% extra memory on large builds, and up to 10% for several builds at once). `0` keeps a 4 KiB heap everywhere without disabling arena THP and skips the lint restart; `1` enables huge heap pages from the start. Large builds can need up to about 6% more memory, and several at once up to 10%; if a build is killed for memory after upgrading, set `TSRS_HUGE_HEAP_PAGES=0` |
| `TSRS_LINT_HUGE_PAGES` | on | `0` keeps `tsrs --lint` / `tsrs-lint` region slabs and mimalloc heap on 4 KiB pages, as in the compiler, and skips the restart that sets `MIMALLOC_ALLOW_THP=1` (Linux) |
| `TSRS_LINT_BUILD_INFO_DIR` | `node_modules/.cache/tsrs-lint` | Same as `--build-info-dir`: where incremental linting keeps its results; the flag wins |
| `TSRS_LINT_INCREMENTAL` | off | Only `1` gives `tsrs --lint` / `tsrs-lint` `--incremental` ([usage](USAGE.md#incremental-linting)) |
| `TSRS_LINT_RUN_EXTERNAL_CODE` | off | Only `1` gives `tsrs --lint` / `tsrs-lint` `--runExternalCode`, so tsconfig `contentMappers` run under oxlint |
| `TSRS_LINT_TYPE_MEMO` | on | `0` makes every lint rule compute the types it asks for again |
| `TSRS_WATCH_BACKEND` | unset | `kqueue` uses the macOS fallback watcher |
| `TSRS_BINARY` | unset | Path of the binary the npm launcher runs |
| `RAYON_NUM_THREADS` | `min(available parallelism, 32)` | Parse thread count |
| `MIMALLOC_*` | Build-dependent; `tsrs` uses 2 MiB heap pages past 256 MiB in one-shot compiles and from the start in lint runs | Allocator settings; an explicit `MIMALLOC_ALLOW_THP` also controls whether tsrs gets THP for its own arenas. Do not use `MIMALLOC_ALLOW_THP=0` to turn off huge heap pages (it disables arena THP too and costs 10 to 17%); if a build is killed for memory after upgrading, set `TSRS_HUGE_HEAP_PAGES=0` |

The remaining `TSRS_*` variables tune or report on checker internals; [debugging](DEBUGGING.md) describes them.

## npm launcher

| setting | tsgo (`typescript`) | tsrs (`tsrs`) |
| --- | --- | --- |
| Command | `tsc` | `tsrs` |
| Binary package | `@typescript/<os>-<arch>` | `@tsrs/<os>-<arch>[-gnu\|-musl]`, chosen by libc |
| Launch | `execve` if available, else `execFileSync` | `execve` if available, else `spawn` |
| Child killed by a signal in the fallback launcher | `execFileSync` throws when there is no exit status | Forwards signals to the child and re-raises the child's signal. With `execve`, both launchers are replaced by the compiler |
| Binary override | none | `TSRS_BINARY` |

Sources: pinned TypeScript's `packages/typescript/lib/tsc.js` and
[`tsrs.js`](../npm/tsrs/lib/tsrs.js).

## Verification

The detailed defaults review compared tsrs 0.18.0 (main `470b1bdb`) with TypeScript `b85298b6a81f` on 2026-10-20. The compiler, build
and watch declarations were regenerated into scratch files and compared; all 174 enum-map entries and all 113
library files matched. Probes with source-built binaries on macOS covered help, version, unsupported commands,
locale handling, statistics, incremental metadata, tracing, profiling, non-UTF-8 arguments and API startup errors. Direct Go/Rust
probes confirmed the unknown `moduleDetection` and tsbuildinfo enum conversions. Platform-specific watcher
behavior, runtime scheduling and the remaining server/API details were checked in source. The current
source pin is `715a8bf8d11b` (`7.1.2`); its broader conformance evidence is in the
[recorded suite results](COMPATIBILITY.md#conformance), [source-upgrade log](../notes/typescript-623-ports.md),
[beta follow-up log](../notes/typescript-7.1-beta-ports.md),
[nightly catch-up log](../notes/typescript-7.1-nightly-ports.md) and
[stable port log](../notes/typescript-7.1-stable-ports.md).
