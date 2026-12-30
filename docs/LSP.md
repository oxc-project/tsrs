# The language server (`tsrs --lsp -stdio`)

tsrs provides diagnostics, hover, go to definition, references, rename, completions with auto-imports, code fixes
and formatting through the TypeScript 7 language-server protocol. At the current source pin 4,243 of 4,651 fourslash
groups pass and the other 408 are upstream's own skips; see [known gaps](#known-gaps) and the
[compatibility table](COMPATIBILITY.md#what-it-does-and-doesnt-do).

## Editor setup

`tsrs --lsp -stdio` speaks the same protocol as `tsgo --lsp -stdio` (Go's flag parsing: `-stdio` and `--stdio` both
work; only stdio is supported, like Go). Build it with `cargo build --profile dev -p tsrs_cli` (binary
`target/debug/tsrs`) or install the npm package (`tsrs`, binary `tsrs`). The configurations below follow the
editors' documented mechanisms.

**VS Code** — the TypeScript 7 extension (`TypeScriptTeam.native-preview`, source in
`ts-ref/packages/vscode-typescript`) starts `<tsdk>/tsgo --lsp --stdio` (`tsgo.exe` on Windows) when
`js/ts.tsdk.path` points at a directory that contains an executable named `tsgo` or `tsc` (`.exe` on Windows;
`src/util.ts`: `tsdkConfigSources`, `packagedExeBaseNames`).
Since 0.20.0, the package includes `tsdk/tsgo` for macOS and Linux. Install it with
`pnpm add -D tsrs@7.1.0-beta.tsrs3` and commit this `.vscode/settings.json` so each teammate's editor uses the
version in the project's lockfile:

```jsonc
{
  "js/ts.experimental.useTsgo": true,
  "js/ts.tsdk.path": "./node_modules/tsrs/tsdk",
  "js/ts.trace.server": "verbose"   // optional: protocol log in the "TypeScript 7" output channel
}
```

The native `tsrs` (`tsrs.exe` on Windows) and default libraries ship together at each `@tsrs/<platform>`
package root. The CLI and Node API resolve `tsrs[.exe]`. Version 0.20.1 adds an identical `tsgo.exe` to Windows
packages for VS Code's native SDK discovery.

On **Windows**, use the native platform package's root directory. The x64 example below uses
`@tsrs/win32-x64` as a direct optional dependency at the same version as `tsrs`, so npm and pnpm both expose
the project-local path. Keep both packages at the same version when upgrading:

```sh
pnpm add -O --save-exact @tsrs/win32-x64@7.1.0-beta.tsrs3
```

Use these VS Code settings on Windows:

```jsonc
{
  "js/ts.experimental.useTsgo": true,
  "js/ts.tsdk.path": "./node_modules/@tsrs/win32-x64"
}
```

On Windows ARM64, use `@tsrs/win32-arm64` (0.25.0 and later) in both places.

The extension asks for workspace trust and consent before running a workspace SDK. Its automatic workspace
discovery looks only in `node_modules/typescript`, `node_modules/@typescript/native` and
`node_modules/@typescript/native-preview` (since upstream `f1dfdaa8e`); pointing `js/ts.tsdk.path` at the native
package directory uses its executable discovery instead. The macOS/Linux `tsrs/tsdk` launcher delegates to the same platform binary, just like
`pnpm exec tsrs`. Neither layout adds a `tsgo` command to `node_modules/.bin`.

For an older npm release or a local build on macOS/Linux, create a symlink instead:

```sh
mkdir -p ~/.tsrs-tsdk && ln -sf "$PWD/target/debug/tsrs" ~/.tsrs-tsdk/tsgo
```

Then set `js/ts.tsdk.path` in user settings to that directory's absolute path, such as `/Users/<you>/.tsrs-tsdk`.
Run "TypeScript 7: Restart Server" (or reload the window); the output channel names the executable it started.
Content mappers (`js/ts.contentMappers.enabled`) run in trusted workspaces, as they do for `tsrs -p` and `tsrs -b`.
The language server loads a mapper package only when its directory (before symlinks) is inside a workspace folder it
was started with (the `file:` workspace folders, else the root URI or root path), such as a `node_modules` package or a
relative `package` path in the workspace; any other package is reported as TS18124 and not loaded.

**Neovim** (0.11+, built-in client):

```lua
vim.lsp.config('tsrs', {
  cmd = { 'tsrs', '--lsp', '-stdio' },          -- or the absolute path to target/debug/tsrs
  filetypes = { 'typescript', 'typescriptreact', 'javascript', 'javascriptreact' },
  root_markers = { 'tsconfig.json', 'jsconfig.json', 'package.json', '.git' },
})
vim.lsp.enable('tsrs')
```

Disable other TypeScript servers for the same buffers (e.g. `ts_ls`, `vtsls`) to avoid duplicate results.
Verified headless (Neovim 0.11.6, `nvim --headless --clean -u init.lua`, scratch HOME, no plugins): the client
attaches, the type error of the opened file arrives as a diagnostic, and hover returns the quick info.
`:checkhealth vim.lsp` shows the attached client; `vim.lsp.set_log_level('debug')` logs the protocol.

What to expect: diagnostics are pull-based (`textDocument/diagnostic`; both clients support it) and tsconfig errors
are pushed; see [known gaps](#known-gaps) for unsupported features and
[memory management](#memory-management) for program, checker and file-version lifetimes.

Editor integrations can obtain a TypeScript 7 Node API session through the language server:
`custom/initializeAPISession` returns a pipe (a private Unix socket or Windows named pipe), and `API.fromLSPConnection({ pipe })` from the package's
`tsrs/async` client connects to an API session over the server's projects, open files included
([NODE_API.md](NODE_API.md)).

## Implementation

Port of Go's language server: `tsgo --lsp -stdio` (`cmd/tsc/lsp.go` -> `internal/lsp` -> `internal/project` ->
`internal/ls`). Same rules as the rest of the port (PORTING.md): function-by-function from Go, same names in
snake_case, `// file.go:LINE` origin markers, Go quirks preserved, no redesign. This guide covers editor setup, the implementation contracts, validation and known gaps.
The [initial port log](history/LSP.md) records the completed phases and their measurements.

## Crate map

| Go package (`ts-ref/tsc/internal/…`) | Rust crate / module | notes |
| --- | --- | --- |
| `lsp/lsproto` (+ `jsonrpc`) | `tsrs_lsproto` | `lsp_generated.rs` is generated by `tools/gen-lsproto` (a port of `tools/scripts/lsp/generate.mts` that emits Rust) from the same LSP meta model (vscode-languageclient 11.0.0, meta model 3.18.0); `jsonrpc.rs`, `baseproto.rs` (Content-Length framing), `lsp.rs`, `util.rs` by hand |
| `lsp` | `tsrs_lsp` | `server.rs` (read / dispatch / write loops, handler table), `logger.rs`, `dynamic_queue.rs`, `progress.rs`, `lspwatcher.rs` (builtin in-process watcher) |
| `fswatch` | `tsrs_fswatch` | FSEvents (CoreServices through `extern "C"`, `unsafe` confined to `fsevents_darwin_ffi.rs`) and kqueue on macOS, inotify on Linux (`libc`), `ReadDirectoryChangesW` on Windows (`windows-sys`); `fanotify_linux.go` not ported (notes/lsp-robust.md) |
| `project` (+ `background`) | `tsrs_project` | session, snapshots, overlays, project collection builder, config file registry, parse cache, checker pool, auto-import registry host and cache warming; `ata` is out of scope for now |
| `project/dirty`, `project/logging` | `tsrs_projectutil` (re-exported as `tsrs_project::{dirty, logging}`) | leaf packages that `ls/autoimport` imports too |
| `ls` (+ `lsconv`, `lsutil`, `change`, `autoimport`) | `tsrs_ls` (`tsrs_ls::lsconv`, `::lsutil`, `::change`, `::autoimport`, …) | one Rust file per Go file, same base names |
| `astnav`, `format`, `sourcemap` | `tsrs_astnav` and `tsrs_sourcemap` (crates of their own, re-exported as `tsrs_ls::astnav` / `::sourcemap`), `tsrs_ls::format` | `tsrs_astnav` is also used by the checker and the API, `tsrs_sourcemap` by emit; `format` is used by the language service and by the API's `formatNodeForInsertion` (`tsrs_api/src/printing.rs`) |
| `fourslash` (+ the tests in `fourslash/tests`) | upstream Go, `tools/go-fourslash`, `tasks/fourslash_server` | unchanged Go assertions driving Rust LSP subprocesses |
| `checker/services.go`, `checker/exports.go` | `tsrs_checker` (`services.rs`, `exports.rs`) | the checker API the language service calls |
| `compiler` (program reuse, pluggable checker pool) | `tsrs_compiler` | `UpdateProgram` / `ReuseProgram`, `ProgramOptions.CreateCheckerPool`, the `CheckerPool` interface |
| `cmd/tsc/lsp.go` | `tsrs_cli` (`lsp.rs`) | `tsrs --lsp -stdio` |

The [Go fourslash subprocess runner](../tools/go-fourslash/README.md) keeps the upstream Go test bodies
and assertions and drives the Rust language server over a local LSP socket. It uses a test-only server entry point,
a filesystem bridge, and a read-only project-state bridge. Go content-mapper callbacks cannot cross the process
boundary, so the server serves the Rust port of the same in-process test mappers to the tests that set one. The
Go runner runs in Linux CI with zero failures and a floor of 4,243 exercised groups, including all 4,066 groups
that passed in the former translated Rust suite. Release verification and PGO/BOLT training also use the Go runner.

## Protocol types and JSON

Go generates `lsp_generated.go` from the LSP meta model with `generate.mts`; tsrs generates `lsp_generated.rs` the same
way (`tools/gen-lsproto/generate.mts`, run with node; the meta model JSON is committed next to it so generation is
reproducible offline). Mapping, chosen so that the `ls` and `lsp` code ports mechanically:

- structures -> structs, fields snake_case; Go `*T` optional field -> `Option<T>` (`Box` only where the type is
  recursive), `[]T` / `[]*T` -> `Vec<T>`, `map[K]V` -> `OrderedMap` / `FxHashMap` as Go's iteration order requires.
- enumerations -> newtypes over the base type with associated consts named like the rest of the port
  (`lsproto.SymbolKindFile` -> `SymbolKind::FILE`), because LSP enums are open sets (Go accepts any value).
- unions (`IntegerOrString`, `LocationOrLocationsOrDefinitionLinksOrNull`, …) -> structs of `Option`s with Go's
  field names, exactly like Go, so `if x.Integer != nil` ports as `if let Some(i) = &x.integer`.
- JSON goes through `tsrs_core::json::Value` (already Go-compatible: key order preserved, Go's number and string
  encoding). No serde. Every generated type implements `tsrs_lsproto::Json` (`to_json` / `from_json`), generated
  with the same required / optional / omitzero rules as Go's struct codec (`structcodec.go`), including Go's errors
  for missing required fields.
- No JSON-RPC or LSP framework crate: Go's transport is ~400 lines (`baseproto.go`, `jsonrpc.go`) and is ported.

## Threading model

Go runs the server as goroutines: a read loop, a dispatch loop and a write loop connected by queues; synchronous
handlers (document sync, `initialized`, configuration) run on the dispatch loop and change the session; language
service requests take a snapshot synchronously and run their work in a fresh goroutine. tsrs keeps the same
structure with OS threads:

- read thread: `Server::read_loop` (frames, `initialize`, responses to server->client requests, `$/cancelRequest`);
- dispatch thread: `Server::dispatch_loop`, runs `handle_request_or_notification`;
- write thread: `Server::write_loop`;
- async request work runs on worker threads with 512 MB stacks (the checker recurses as deeply as in the CLI). As
  with Go's goroutine per request, a job never waits for a thread: when every worker is busy (often blocked on a
  checker), another one starts. `max(4, available_parallelism)` workers stay and wait for jobs; one beyond that
  exits when it finds no job, handing back its thread arena and slab (`tsrs_core::ptr` `ReleaseAtExit`), so the
  thread count follows the requests in flight (notes/lsp-server.md has the numbers). As with Go's `GOMAXPROCS`, at
  most `available_parallelism` of them run at once (`tsrs_core::runslots`); a job gives its slot back while it waits
  for a checker, a client response, another thread forcing a lazy list, a context timeout or background tasks.
- session-level background work (Go's `background.Queue`, scheduled diagnostics refreshes, snapshot updates on
  timers) runs on a separate fixed pool of 6 background threads with 512 MB stacks (`tsrs_project::background`);
  Go's `time.AfterFunc` -> one timer thread with one ordered deadline per armed timer that dispatches the callbacks onto those workers.
  Auto-import cache warming waits for a 20 ms pause in edits. The pending work keeps a weak snapshot reference,
  and explicit completion requests prepare imports immediately. Waiting for background tasks also drains the
  pending warmup.

Shared data obeys the existing threading contract (PORTING.md "Threading"): source files are parsed and bound by one
thread and then read-only; programs are immutable after construction (Go's `Program` is too); a checker is used by
one thread at a time (the pool hands it out under a lock, Go's `heldBy`), and everything it allocates is
checker-owned. Snapshots are immutable and shared as `Arc<Snapshot>`; Go's explicit `ref` / `Deref` counts are kept
(they drive parse-cache releases), the `Arc` only keeps the memory alive.

The checker pool is Go's `project/checkerpool.go` (one diagnostics checker + N-1 query checkers per program, request
and file affinity, idle disposal after 30 s), behind the `tsrs_compiler::CheckerPool` trait that Go's
`compiler.CheckerPool` interface becomes; `Program` gets `ProgramOptions::create_checker_pool` as in Go. The CLI
keeps its own pool. `ls.LanguageService` borrows a checker exactly like Go (`program.GetTypeCheckerForFile(ctx,
file)` returns the checker and a release function -> a guard object that releases on drop).

Nested checker acquisition: Go's call hierarchy (and a few other ls paths) acquires a second
checker while holding one. The project pool (what the server uses) hands out a different query checker, as in Go.
The compiler's built-in pool (CLI, compiler-level tests) locks each checker, where Go's non-exclusive getter returns
it unlocked and aliases it; a nested acquisition on the same checker would deadlock there. Accepted: no language
service path runs on the built-in pool; aliasing a `&mut Checker` is not expressible soundly in Rust.

Cancellation (`$/cancelRequest`): as in Go, the read loop cancels the request's `Context`; the checker polls it at
Go's points (`checkSourceElements`, deferred nodes, contextual deprecations, the unused checks; `c.ctx` is set by
`checkSourceFile` and cleared when it returns) and records `wasCanceled`; a canceled checker panics on reuse
(`checkNotCanceled`), so the project pool disposes it on release (query, diagnostics and API checkers); the `ls`
functions and the handler registrations check `ctx.Err()` where Go does, and the dispatch loop answers
`RequestCancelled`. Polling a live context is one atomic load; the CLI's background context has no cancel node.

File watching: with a client that supports dynamic registration of `workspace/didChangeWatchedFiles`, the session
registers glob watchers with the client and the client's notifications invalidate programs. Without it, where the
default `fswatch` backend is fast-recursive (FSEvents on macOS, `ReadDirectoryChangesW` on Windows), the server runs the builtin
`lspwatcher` (Go's choice in `handleInitialized`): one `fswatch` subscription per registered glob, ancestor watches
for directories that do not exist yet, synthetic creates on promotion, 75 ms batching, then
`Session.DidChangeWatchedFiles` like a client notification. Elsewhere (Linux) watching is disabled, as in Go.

## Memory management

The standalone language server owns its file, configuration and checker
graphs. Embedded servers borrow storage from their callers. Each worker
allocates in its own chunks within a graph. Rust lifetimes tie a handle
and the strings and slices it exposes to the graph that owns those records.
See [borrowed compiler graphs](../notes/safe-storage-migration.md#borrowed-compiler-graphs).

| Object | Go lifetime | tsrs lifetime |
| --- | --- | --- |
| Parsed file version | Parse cache and live programs | The parse cache indexes the version. Its source text, AST, symbols, flow nodes and lazy data belong to the file graph. |
| Query or diagnostic checker | Reachable checker and results | The pool slot owns its types, signatures, link tables and caches. A request borrows them through `Program::with_type_checker`. Symbols, synthetic nodes and diagnostics borrow the file graph. |
| Direct checker handle | Handles can outlive the request | The API checker and other direct handles use the program checker graph for types and signatures. The pool replaces a callback-only slot on its first direct checkout. |
| Program | Reachable program | Projects and active requests keep a shared program alive. Dropping a program releases the collections that belong to it. Versions can share file handles. |
| Auto-import update | Working data for one update | An extraction checker borrows local semantic storage. Package extraction returns owned export data. The file graph owns the syntax it indexes. |
| auto-import registry versions | GC | Each directory shares its package.json entry with the versions that still use it. Dropping the last reference releases the entry. |
| package.json cache entries in resolution data | GC | Each cache clone copies the table and shares the entries through `Arc`. An entry owns its directory and shares parsed contents with entries for other spellings of that directory. |
| Symlinks in the program and project reference host | GC | Updated programs share their cache through an `Arc`. The project reference host owns its own cache. Each table owns the paths and shares directory links and reverse lookup sets with readers. |
| request-scoped results (lsproto values, strings) | GC | ordinary Rust ownership |

Each `SourceFileLease` holds one parse-cache reference. Its `source_file()`
method returns a `LeasedSource` view. Text, parse options and indexed nodes
borrow the lease. Callers can clone the cache key to request a second lease.
Dropping a lease releases its reference even if the request unwinds.

On a content-mapped parse cache miss, the caller supplies owned
`ContentMappedInputs`. The cache parses them in the file graph.
`ContentMappedFileView` borrows its lease and exposes text, file metadata and
diagnostic codes. A failed transform leaves the cache ready for a retry.

Two lifetimes matter when editing the server.

- A language service can still use an older project after the corresponding
  snapshot releases its cache references. Evicting a parse-cache entry
  removes the lookup. A file handle borrowed from the session remains valid.
- A request may convert diagnostics after returning its checker. A query
  callback can return file handles and owned values. It cannot return a
  borrowed type or signature. The slot stays warm for the next request.
  Cancellation or idle cleanup releases its semantic records, even while
  a request still holds its diagnostics. Direct handles keep their existing
  scratch regions and leases. A pinned or escaped region lives until pool
  teardown.

Scoped project checkers can reuse one set of merged standard library
symbols per session. Reuse requires the same bound library files in the
same order. A user script, a user global declaration, a module augmentation
or a library override forces a new merge. Each checker has its own links
and types. Direct handles and shared graph forks use their usual bindings.

A scratch region can release its own buffers independently. The file
and program graphs retain records even after the parse cache evicts an entry.
The standalone server can reopen configured and inferred projects between
requests once discarded syntax reaches two thirds of the live node count,
with a minimum of 12,288 nodes. The estimate counts declaration files twice
and excludes deferred library members. This estimate controls when to try
reopening. It does not limit resident memory. It waits for idle
workers, retains unsaved buffers and watches, and checks that the new
snapshot resolves the same files. If a replacement cannot preserve the
snapshot, the old graph stays live. Active API clients, project references
and content mappers can prevent replacement. Embedded servers keep their
caller's graph. Use `TSRS_MEM_SPLIT=1` to distinguish graph allocations
from the heap.

For the exact bundled library text and parse options the standalone server
can defer member lists. The first parse records the results of isolated
member probes. Replacement graphs can reuse those positions, flags and
counts while a version remains live. Each graph builds its own nodes and
binds its own symbols. Edited library buffers and host overrides keep the
ordinary parser. `TSRS_LAZY_DTS=0` or `off` disables this cache.

Run the [arena recycling checks](DEBUGGING.md#arena-recycling-checks) after changes to region ownership.

The memory notes record edit and completion measurements on xstate, including registry updates. The server
has also been run on a large private monorepo.

## Validation

- `tools/oracle/lsp`: drives `tsgo-ref --lsp -stdio` and `tsrs --lsp -stdio` with the same scripted session
  (initialize, open, edits, requests), answers server->client requests identically, drops `window/logMessage`
  and timing-dependent notifications, and diffs the JSON responses (and `publishDiagnostics` per URI and version).
- Conformance stays byte-identical (`tsrs-test run --suite all`, both lazy modes): the LSP work does not change
  checker semantics; any checker change made for the language service API is additive.
- Go Fourslash drives the production server implementation in separate Rust processes; its results and skips are below.

The [initial port log](history/LSP.md) includes the oracle results for diagnostics, navigation and watched-file
invalidation. `lsp_oracle.mjs --closed GLOB --disk-edits N [--disk-edit-at REGEX] [--watch-client]` tests a closed
file changing on disk through client notifications or the builtin watcher; fixtures are in
`tools/oracle/lsp/fixtures`.

## Auto-import ownership

The registry builds each project bucket with one lazily created checker.
Independent packages can run on scoped workers. The clone host lives for
the duration of `Registry::clone_registry`. Checkers borrow local semantic
storage for each extraction. Only the export data goes into the index.

A request's `View` holds the registry, program and importing file.
Operations that need the request's checker take a mutable borrow for
the call, including operations performed by the import adder. The
extraction checker's `compareSymbols` is not a total order (files outside the alias resolver's root files map to
index 0, as in Go), so `sort_symbols` uses Go's pdqsort port there (`checker::Program::source_files_complete`).

## Fourslash

The [recorded beta validation](STATUS.md#2026-10-25-0190-beta-refresh) passes **4,092 groups, with 0 failures and 470 skips**
through the Go subprocess runner.
Its state snapshots preserve the upstream project-state assertions. Go's `@tsc` setup helper builds fixtures for
eight groups unsupported by the former translated harness; their LSP requests run against Rust. See the
[runner guide](../tools/go-fourslash/README.md)
for commands and comparison results.

Run the suite with `.github/scripts/go-fourslash-gate.sh` after building
`cargo build --profile dev -p tsrs_fourslash_server`. To select cases, use
`node tools/go-fourslash/run.mjs -- -run '^TestQuickInfoAlias$' -v`.

The generated Rust suite and its translator have been removed. CI, PGO training, and BOLT release gates use
the Go harness against the appropriate Rust task binary. The [port log](history/LSP.md#fourslash)
retains the translated runner's historical results and verify-family breakdown.

## Known gaps

- A pending API session with no connected client is stopped by an explicit LSP `shutdown`, but EOF or context
  cancellation alone leaves its listener pending and its private Unix socket directory behind. This matches
  `handleInitializeAPISession` and `closeAPISessions` in the pinned Go source (`752806420946`).
- Automatic type acquisition, performance/project telemetry, profiling requests and localized messages are not
  ported. Request-failure telemetry, including flaky diagnostics, is sent when enabled.
- Eight `@tsc` fixture groups use Go's `tsctests.GetFileMapWithBuild` before the Rust LSP session starts;
  this verifies Rust LSP behavior with the resulting files, not Rust emit or build.
- The builtin watcher backend for Linux fanotify is not ported. Linux uses inotify, Go's fallback;
  the server enables builtin watching only with a fast-recursive backend, so Linux needs client watch support.

## Deviations from Go

Checked in the code on 2026-10-10; collected from the porting waves' notes.

- Go maps the language service iterates (change tracker `changes`, code-fix `fixIdSeen`, import adder `addToExisting`
  / `newImports`, rename `changes`) are `OrderedMap`s (insertion order) here, so the output order is fixed where Go's
  can vary.
- Unicode classes outside ASCII: Go's `unicode.IsLower` / `IsUpper` / `IsDigit` (categories Ll / Lu / Nd) are
  approximated by Rust's `char::is_lowercase` / `is_uppercase` (the Lowercase / Uppercase properties) and
  `is_numeric` (Nd, Nl, No). They differ for a few modifier letters, circled letters and non-decimal digits
  (`autoimport/util.rs` `go_unicode_is_lower`, `symbols.rs` `go_is_upper`, `completions_3.rs` `unicode_is_digit`).
- `typeToStringForDiag` truncation (codeactions_fixmissingtypeannotation.rs) replaces each byte of a cut multi-byte
  character with U+FFFD, as Go's byte slice does once the description is serialized.
- The class-implements-interface fix creates a missing-member fixer per member where Go keeps one; the fixer has no
  state of its own, so creations and insertions happen in Go's order.
- Document symbols: `mergeExpandos` / `mergeChildren` mutate symbols that several parents' child lists share; the
  port keeps the sharing with an `Rc<RefCell<…>>` tree (`DocSym`, symbols.rs). No test has a child shared by two
  expando targets, so that path is not verified against Go.
- Code lens resolve after a recovered panic returns an empty `CodeLens` where Go returns nil (the Rust response type
  is not nullable); the request was already answered with the recover's error.
- Cross-project orchestration (`handle_cross_project`, references / rename across projects) searches projects
  sequentially; Go fans out to goroutines. Results are merged in the same order, so responses are identical; only
  latency differs on multi-project workspaces.
- The `this` parameter that a JSDoc `@this` tag adds has a name without a source position (Go position -1). Go's name
  table stores -1 for it, which reads as "appears more than once"; tsrs stores the same. Go to definition and source
  definition on `this` point at the tag name (`definition.rs`, `get_file_and_start_pos_from_declaration`) where Go
  converts -1 to the start of the file.
- A line that ends in U+2028 / U+2029 ends before the line break (`get_line_end_of_position`, completions_2.rs). Go
  subtracts one byte, which ends the line inside the break's three-byte encoding: a `#region` / `#endregion` line's
  folding range then ends two characters later and its collapsed text ends in two U+FFFD, and a `/**` followed by
  the break gets JSDoc tag completions instead of the JSDoc template that `\n` gets.
- With the UTF-8 position encoding, a character offset inside a multi-byte character snaps back to the start of that
  character (`line_and_character_to_position`), as a UTF-16 offset inside a surrogate pair does. Go keeps the byte
  offset: an edit there splits the character and leaves invalid UTF-8 in the overlay, which Rust text cannot hold.
  Byte offsets that skip the converter snap the same way (`lsconv::snap_to_char_boundary`): `data.position` in
  `completionItem/resolve`, and the API's `getCompletionsAtPosition`, whose UTF-16 offset between the halves of a
  surrogate pair maps inside the character. Go slices its strings at those bytes; Rust panicked there.
- Signature help in JSX attributes: Go builds the attributes' argument span with the length as its end
  (`core.NewTextRange(attributeSpanStart, attributeSpanEnd-attributeSpanStart)`, ls/signaturehelp.go:1002), so the
  span rarely contains the position and Go walks on to an enclosing call. tsrs computes the real span
  (signaturehelp.rs `get_immediately_containing_argument_info`). Inside a JSX element that is itself in a call's
  argument (`wrap(() => <Comp href={…} />)`), tsrs shows the element's signature (none for an intrinsic element)
  where Go shows the enclosing call's; outside a call both show the element's signature.
- A `file:` URI whose percent-escapes decode to invalid UTF-8 (`latin%FF1.ts`) names a file with U+FFFD in place of
  each bad sequence (`DocumentUri::file_name`, lsp.rs `parse_file_url`); Go keeps the raw bytes. Responses for such an
  open document (definition, references, rename) then name `latin%EF%BF%BD1.ts`, a document the client never opened,
  where Go answers with `latin%FF1.ts`; and two open URIs that differ only in such bytes (`%FF` and `%FE`) share one
  overlay, as do `file:///%FF.ts` and `file:///%EF%BF%BD.ts` (an escaped U+FFFD) and their schemeless forms
  (`/%FF.ts`), which decoding turns into file URIs. Rust file names cannot hold the bytes; keeping the escape text
  would collide with a real file named `latin%FF1.ts` (URI `latin%25FF1.ts`), and mapping the bytes to other
  characters with a file that contains those characters, so only remembering each open document's URI would fix it.
  Go's handling is not lossless either: the file name in completion item data reaches the client with U+FFFD (JSON
  encoding), so its `completionItem/resolve` on that document fails with "no project found". On disk neither reads
  such a file: Go's and tsrs's directory reads both yield the U+FFFD name, and a file matched by `include` is reported
  as not found (TS6053).
