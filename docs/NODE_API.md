# Node programmatic API (`tsrs --api`)

## JavaScript API

Install the beta with `pnpm add -D tsrs@7.1.0-beta.tsrs3`. `require("tsrs")` exports `version`, `typescriptVersion` and
`typescriptCommit`.

The package also ships TypeScript 7's programmatic API, copied from microsoft/TypeScript
`packages/typescript` under the same subpaths as the `typescript` 7 package. Both the compiler and SDK follow
`715a8bf8d11b` (`typescript@7.1.2`; published 7.1.0-beta.tsrsN releases follow the beta's
`3e9236361fa9`); [`UPSTREAM.json`](../npm/tsrs/UPSTREAM.json) records the copied SDK revision
and adaptations.

| subpath | contents |
| --- | --- |
| `tsrs/sync` | `API` with synchronous calls (MessagePack over the server's stdio) |
| `tsrs/async` | `API` with promise-returning calls (JSON-RPC) |
| `tsrs/ast` (`/is`, `/factory`, `/utils`, `/scanner`, `/visitor`, `/clone`) | AST types, guards, factory and traversal |
| `tsrs/fs`, `/proto` | filesystem callbacks/request filesystems, protocol types |
| `tsrs/path` | strongly typed path constructors and helpers |
| `tsrs/wasm` | `instantiateWasm` and `WasmTransport`, which run the API in browsers and workers ([below](#webassembly)); experimental, as upstream, and not in a release yet |
| `tsrs/vscode` | `createTypeScriptModuleLoader` and upstream editor SDK types; tsrs does not bundle the VS Code extension |

```js
import { API } from "tsrs/sync";

const api = new API({ cwd: process.cwd() });            // spawns `tsrs --api`; tsserverPath overrides the binary
const snapshot = api.createSnapshot({ openProjects: ["/abs/path/tsconfig.json"] });
const project = snapshot.getConfiguredProject("/abs/path/tsconfig.json");
console.log(project.program.getSemanticDiagnostics("/abs/path/src/index.ts"));
project.program.emit();                                  // follows the project's compiler options
api.close();
```

`createSnapshot` and `updateSnapshot` accept `userPreferences` for language-service behavior and
`prepareAutoImports` with the file to index in the new snapshot. Request that preparation before
`getCompletionsAtPosition` with `includeSymbol: true` when auto-imports may be needed: the API then returns
symbols owned by the requested snapshot. An unprepared snapshot reports a client error for that request.

The sync and async APIs expose `getSymbol(node)`, and each package exports a standalone `getSymbol`
that uses the remote node's owning API. It returns the binder symbol from the exact cached source file, or
`undefined` for a node without one (the server answers `null`; since upstream f15678d4a any node is accepted,
not only declarations); synthetic and configuration nodes have no cached file owner, and a released or replaced
file cannot be looked up after its cached result is gone.

The API reports `caseSensitivity` as TypeScript's enum in its `initialize` response.
Project responses carry a numeric `handle` next to the logical `id`; requests name a project by that handle,
which stays the same across snapshots for as long as the project lives and is never reused.
Inferred projects omit `configFileName`; snapshot program and transpile requests accept raw compiler
options, with relative option paths resolved from the API server's current directory. Document
identifiers must contain a non-empty file name or URI.

The code is TypeScript's, with two intentional differences. If the server process dies, the async API rejects
every pending and later request with an error starting `API server connection lost: ` instead of leaving them
pending forever (see [npm packaging](../npm/README.md)). And `tsrs/wasm` drives tsrs's own module
([below](#webassembly)).

The module loader accepts full `typescript/*` specifiers and resolves them through the
selected package manifest. Passing a `tsrs` installation's `package.json` loads `tsrs/*` from that
installation. This is a package-side helper; tsrs does not supply the upstream VS Code extension's SDK event,
API-pipe lifecycle, or in-place-upgrade restart handling.

The 0.20.0 beta uses the upstream beta entry-point names. It removes deprecated `openProject`,
`Project.rootFiles` / `.compilerOptions`, and the `Snapshot.internal` formatting alias; use `openProjects`,
`project.parsedCommandLine`, and `project.languageService.formatNodeForInsertion`. The server's project response
no longer sends the removed duplicate fields. The API is served by the `tsrs` binary (`tsrs --api`), whose
coverage of the protocol is still incomplete. [The method inventory](../npm/sdk/METHODS.md) records requests from
the pinned SDK suite, and the [coverage matrix](#coverage-matrix) records implementation status and gaps.

Sync API generators are single-use across `API.batch` calls. Reusing an instance, even after its first
batch completes, throws `Cannot execute the same generator instance more than once`, as in upstream TypeScript.
`TS_API_TIMING_DIR` set to a nonempty directory enables timing collection even with `collectTiming: false`.
Each sync or async API client writes one uniquely named JSON snapshot when closed, with client timing and either
server timing or a server timing error. Repeated `close()` calls do not write another snapshot. An external socket
server with timing disabled still yields the client's measured snapshot. After a synchronous filesystem callback
throws, later channel requests rethrow that error rather than reading an out-of-sequence response; closing still
writes the client snapshot.
TypeScript consumers need `esnext.disposable` (or a newer lib) for the declarations' `Symbol.dispose` and
`Symbol.asyncDispose` members. The async `Snapshot`, `Program`, and `BuildOrchestrator` use
`Symbol.asyncDispose`, so `await using` waits for the returned cleanup Promise. The CLI launcher runs on the
package's minimum Node (16.20). Since upstream `0b0aeb31e` the JS API loads Node's modules through
`process.getBuiltinModule`, so starting or connecting to the server needs Node 20.16 or later on 20.x, or 22.3 or
later (22.0 to 22.2 lack it); upstream's README says 20.16 or later; other runtimes can pass an object implementing the `tsrs/sync/transport` or `tsrs/async/transport` interface
as `transport`. Where Node lacks the disposal symbols, call `close()` / `dispose()` explicitly.

### WebAssembly

`tsrs/wasm` runs both API clients in one browser, worker or Node process, over files in memory:

```js
import { API } from "tsrs/sync";
import { instantiateWasm, WasmTransport } from "tsrs/wasm";

const module = await WebAssembly.compileStreaming(fetch("/tsrs-api.wasm"));
const transport = new WasmTransport({ instance: await instantiateWasm(module), cwd: "/" });
transport.setFile("/tsconfig.json", "{}");
transport.setFile("/index.ts", "export const n: string = 1;");
const api = new API({ transport });
const snapshot = api.createSnapshot({ openProjects: ["/tsconfig.json"] });
console.log(snapshot.getConfiguredProject("/tsconfig.json").program.getSemanticDiagnostics());
transport.setFile("/index.ts", "export const n = 1;");
const next = snapshot.update({ openProjects: ["/tsconfig.json"], fileNotifications: { changed: ["/index.ts"] } });
```

The module is not published yet: `tools/wasm/build.sh api` writes `npm/tsrs-wasm/tsrs-api.wasm`
([notes](../notes/wasm-build.md#the-api-module)). It answers the same requests as `tsrs --api`, on one thread.
`serverFS.useOS` means the files given to `setFile` plus the bundled libraries. Create instances with `instantiateWasm`
or `instantiateWasmSync`: the module also imports two functions that other WASI hosts lack. Differences from upstream's
module:

- A custom module resolver in `tsrs/async` must return its result, not a promise: the module cannot suspend a request.
- Some failures end the instance: that request and every later one throws. They are a panic, a filesystem callback that
  throws, returns an invalid value (such as a promise) or is `serverFS.error`, and closing the transport inside a
  callback. Create a new instance from the same compiled module. Upstream fails only the one request.
- Content mappers need processes, so they do not run (nor do they upstream).

## Implementation and status

Port of the TypeScript 7 native API through the workspace `Cargo.toml` pin
`715a8bf8d11b6ffac48be74167ea8caefa09e7a7`: server side `tsc/internal/api` + `tsc/internal/ipc`, client
side `packages/typescript/src/{api,ast}` exported as `sync` and `async`. The wire
format, method names, params and response schemas follow the ported Go revision; tsrs does not define its own
protocol or a one-shot CLI wrapper, and it is not compatible with TS5 `createProgram` objects.

Status: shipped (in the npm package since 0.3.0, docs/STATUS.md), with the gaps below. The matrix at the end is
the source of truth: `supported`
means a core Rust test against a real compiler session exercises it; `partial` means it is implemented
and dispatched but only covered by the upstream Node suites, component-level checks, or has a documented
divergence. Unimplemented methods return an explicit `api: unsupported: ...` error, never a fake success.

The [recorded SDK inventory](../npm/sdk/METHODS.md) has 1,254/1,254 passing tests on both tsgo and tsrs at the pin,
with successful responses for 205 of 212 methods. Methods absent from that suite need separate evidence;
passing client assertions alone does not establish byte-level response parity. See
[API validation](NODE_API_VALIDATION.md) for the oracle comparison and historical runs.

Historical evidence from the initial API merge (pinned upstream client, `node tools/node-api/run-upstream.mjs
--binary target/debug/tsrs --label tsrs --suite upstream --filter <file>`): `test/sync/api.test.ts` 339/339 (three
consecutive runs; one earlier run had a single unreproduced failure), `test/async/api.test.ts` 348/348,
`sync/ast` 111/111, `sync/astnav` + `async/astnav` 4/4 each, `sync/api-generators` 43/43, parity `rss` 2/2.
These are suite results, not byte-level response parity; the parity lane's Go-oracle comparison is the
authority for that.

Allocator-perturbation run (`MALLOC_PERTURB_=165 TSRS_ARENA_POISON=1 cargo test --no-fail-fast -p <pkg> --
--skip released_snapshots --skip create_and_release --skip repeated_transpile --skip repeated_config`; the four
skipped tests measure RSS, which poison mode makes grow by design), counted per test binary at `c2abd68`:
`tsrs_api` lib unit tests 27 (mostly the checker lane's), `batch_test` 1, `callbackfs_test` 2, `config_test` 7,
`module_resolution_test` 2, `program_test` 9, `requestfs_test` 6, `sourcefile_test` 3, `transpile_test` 2
(`tsrs_api` total 59); `tsrs_project` 102 (2 ignored); `tsrs_lsp` 41. "197"/"202" in earlier reports are these
three packages summed at different heads; a count restricted to core-owned `tsrs_api` integration binaries is
32. All pass, 0 fail.

## Areas

The API was developed in parallel lanes; the names stay in use below and in the matrix.

| area | code |
|---|---|
| core | `crates/tsrs_api` (except `src/checker.rs`, `src/checker/**`), `crates/tsrs_cli/src/api.rs`, `--api` dispatch in `main.rs` |
| runtime | `crates/tsrs_api_transport` (MessagePack tuple protocol, JSON-RPC framing, sync/async conns, stdio/pipe transports, timing) |
| codec | `crates/tsrs_api_codec` (AST binary encoder/decoder, string table, node index tables, source-file id) |
| checker | `crates/tsrs_api/src/checker.rs`, `crates/tsrs_api/src/checker/**`, necessary checker exports |
| sdk | `npm/**` (ported `sync` / `async` client, AST package, Node tests) |
| parity | `tools/node-api/**`, the `node-api-clients` job in `.github/workflows/ci.yml`; the older standalone `node-api.yml.bak` workflow is disabled |

## Integration contract (Rust)

### Session boundary (core, `tsrs_api::handler`)

```rust
pub enum Response { Json(String), Binary(Vec<u8>) }   // Go `any` result / `RawBinary`
pub struct ApiError { pub kind: ErrorKind, pub message: String } // Display == Go err.Error()
pub enum ErrorKind { InvalidRequest, ClientError, Unsupported, Internal }
pub trait Handler: Send + Sync {                         // Go ipc.Handler
    fn handle_request(&self, method: &str, params: &[u8]) -> ApiResult<Response>; // params = raw JSON bytes ("" = absent)
    fn handle_notification(&self, method: &str, params: &[u8]) -> ApiResult<()>;
}
pub trait ClientConn: Send + Sync {                      // Go ipc.Conn.Call (server -> client)
    fn call(&self, method: &str, params: &str) -> ApiResult<String>; // JSON text in/out
}
tsrs_api::Session::new(SessionOptions { cwd, default_library_path, fs, binary_responses, run_external_code }) -> Arc<Session>
session.set_connection(Arc<dyn ClientConn>); session.close();  // Session: Handler
```

- `binary_responses` is true for the sync MessagePack protocol (Go `UseBinaryResponses`); source-file
  responses are then `Response::Binary`, otherwise `{"data": base64}` JSON.
- `echo` and `ping` are handled before method lookup exactly like Go. Unknown methods are
  `InvalidRequest` (`unknown API method "x"`).
- Both protocols put errors on the wire as `jsonrpc.CodeInternalError` with `err.to_string()`.
- Handler panics are caught and returned as `panic: ...` errors (Go conn recovers too).
- Known differences: 15 malformed checker requests that make pinned Go panic get tsrs's earlier, non-panicking
  answers. Since upstream `f3a9375b5` (microsoft/TypeScript#64774, compact type metadata) Go answers 14 wrong-kind
  requests with `panic: Invalid type cast`: `getFreshTypeOfType` and `getRegularTypeOfType` on an object type, and
  `getObjectTypeOfType`, `getIndexTypeOfType`, `getCheckTypeOfType`, `getExtendsTypeOfType`, `getBaseTypeOfType`,
  `getConstraintOfType`, `getTypeParameterOfMappedType`, `getConstraintTypeOfMappedType`, `getNameTypeOfMappedType`,
  `getTemplateTypeOfMappedType`, `getTrueTypeOfConditionalType` and `getFalseTypeOfConditionalType` on a literal.
  tsrs checks the type's kind and returns Go's earlier first panic line as an error
  (`panic: interface conversion: checker.TypeData is *checker.LiteralType, not *checker.MappedType`). A
  `getSymbolAtPosition` request without `file` makes Go answer `panic: path must not be empty`; tsrs answers
  `api: client error: source file not found: `. The checker lane's Go goldens
  (`crates/tsrs_api/src/checker/testdata/go_probe`) keep these 15 answers; a fresh recording at the pin differs from
  them only there. Go also panics on some bad inputs to the checker methods that upstream `fdcfaff94` adds:
  `getPropertySymbolOfDestructuringAssignment` on a location without a grandparent (`runtime error: invalid memory
  address or nil pointer dereference`) or, once a destructuring pattern has a type, on a location whose kind
  `Node.Text` has no case for (`Unhandled case in Node.Text: Kind…`). tsrs computes the same pattern type at the same
  point and answers those with the same first line as an error, without the stack and without unwinding. Likewise
  `parseConfigFileTextToJson` (upstream `e68e56403`) roots `fileName` with `tspath.ToRootedFilePath`, which panics on
  an empty name (`path must not be empty`, also when `fileName` is absent) or a URL with a query or fragment (`path
  must not contain a URL query or fragment`); tsrs answers `panic: <that line>`. `createModuleResolver` keeps path
  options as sent, as Go's `core.CompilerOptions` decode does; the SDK clients root them first. A relative or
  `${configDir}` `pathsBasePath` or `typeRoots` makes the resolver's requests answer Go's
  `panic: vfs: path "<path>" is not absolute`, and a `createSnapshot` using that resolver crashes Go's server, where
  tsrs answers the same line as an error. Two such answers differ: a `./`-prefixed path is named without the `./`
  (`proj/lib` where Go says `./proj/lib`), and a relative `configFilePath` without `typeRoots` makes type reference
  requests answer `panic: vfs: path "proj/node_modules/@types" is not absolute` where Go answers
  `panic: cannot resolve from an empty directory name`.

### Runtime (`tsrs_api_transport`)

The transport does not depend on `tsrs_api`. It defines its own handler/conn traits with the same shape;
`crates/tsrs_cli/src/api.rs` (core) adapts them. Entry points:

- a sync conn running the msgpack `[type, method, payload]` tuple protocol over stdin/stdout or a pipe,
  supporting re-entrant `call` from inside a request (filesystem callbacks), with concurrent
  callbacks answering nested requests in stack order, and an async JSON-RPC conn
  with concurrent request dispatch and outstanding server->client calls;
- `RawBinary`-equivalent results written as msgpack `bin`; `getServerTiming`/`resetServerTiming`
  handled in the conn as in Go `ipc/timing.go`;
- deterministic shutdown: EOF on input ends `run` with `Ok`, malformed frames end it with an error
  without writing non-protocol bytes to stdout.

`--api --pipe <path>` creates a new private directory on Unix, with a socket at
`<path>/socket` (`0700` directory, `0600` socket); an existing path is an error. On Windows,
`<path>` is a named pipe restricted to the current user. The spawned sync client gives its
Windows pipe a random 128-bit suffix. LSP `custom/initializeAPISession` returns the same private pipe transport for an API session over the language
server's project session; an API-client disconnect releases its resources, and an explicit LSP shutdown stops pending
and connected sessions. Like pinned Go (`715a8bf8d11b`), LSP EOF or context cancellation alone does not stop a
pending API accept. Its listener remains until explicitly stopped or the process exits, and the private Unix socket
directory survives process exit. See the [LSP known gaps](LSP.md#known-gaps).
`getCurrentLanguageServerSnapshot` flushes pending editor changes and applies the API client's opens, closes and
program changes. Each client owns its open references and synthetic programs; closing it releases those resources.
Standalone API sessions reject this method with Go's client error.
Build orchestration is also available through this connection. As in Go, builds use the session host's filesystem
and current directory, reading saved files rather than editor overlays.

### Codec (`tsrs_api_codec`)

Protocol version 10 adds the `commonJsModuleIndicator` node index to the source file record.

- `encode_source_file(&'static SourceFile) -> Result<(Vec<u8>, NodeIndexTable), EncodeError>` (Go
  `encoder.EncodeSourceFile`) and
  `set_source_file_id(&mut [u8], u64)`;
- a per-file node index table (Go `encoder.GetNodeIndexTable`) mapping index <-> node so core can
  produce node handles `"<index>.<kind>.#<sourceFileID>.<path>"` and resolve request handles
  `"<index>.#<sourceFileID>"` (the source-file id is the file's node id, so a handle names one exact AST);
- `decode_nodes(&[u8])` (Go `encoder.DecodeNodes`) for `printNode` / `formatNodeForInsertion` and
  `createSourceFile` round trips, and `decode_nodes_with_callback` (Go `DecodeNodesWithCallback`), which reports
  each decoded node with its index so `printNode` can attach the client's emit flags and synthetic comments,
  and (since upstream b9f8778ca) the parsed node each one was created from, named by `originalFiles` and
  `originalNodes`.
- Positions: the encoder itself writes UTF-16 positions (as the pinned Go encoder does); request positions
  from the client are UTF-16 and are converted with the file's position map. Since upstream b9f8778ca the decoder
  maps a decoded source file's positions back to UTF-8 offsets through its text; a decoded subtree keeps them.

### Checker hook (checker lane, `crates/tsrs_api/src/checker.rs`)

```rust
#[derive(Default)] pub struct CheckerSnapshotState { .. }   // per-snapshot registries, dropped with the snapshot
pub(crate) fn handle(session: &Session, method: &str, params: &json::Value) -> Option<ApiResult<Response>>;
```

Core provides (stable API for the checker lane):

- `Session::snapshot_data(SnapshotID) -> ApiResult<Arc<SnapshotData>>` (pins the snapshot);
- `Session::setup_checker(SnapshotID, project::Handle) -> ApiResult<CheckerSetup>` with fields
  `sd`, `snapshot`, `project`, `program: &'static Program`, `checker: CheckerHandle`; the setup keeps the
  snapshot alive and holds the API-lifetime checker until dropped (not reentrant);
- `SnapshotData::get_project` / `get_program` (by project handle, Go `getProject` / `getProgram`),
  `SnapshotData::checker_state`;
- `session::parse_params`, `session::json_response`; node handles through `CheckerHost::node_handle` /
  `resolve_node_handle` (core wraps the codec's `node_handle` / `resolve_node_index`).

`handle` receives every method whose `methods::METHODS` owner is `Checker` (148 methods). `None` means
"not recognized" and becomes `ApiError::unsupported`.

## Lifetimes

- Snapshot handles map to `Arc<SnapshotData>`; `release` drops the registry reference and the project
  snapshot is dereferenced when the last in-flight request finishes.
- Region pointers (`P<T>`, `&'static Program`) never cross the wire and are only reached through a live
  `SnapshotData`. Handles from another session or from a released snapshot fail with `api: client error`.

## Coverage matrix

The pinned protocol has 212 `Method` constants (core 63, checker 149). TypeScript 7.1.2 adds
`getSymbolFlags` (microsoft/TypeScript#65930), including the option to exclude type-only meanings.
The table follows `crates/tsrs_api/src/methods.rs`.

Checker-scoped methods include `getMergedSymbol`, `getSymbolOfNode`,
`getSymbolOfDeclarationForChecker`, and `getParentOfSymbolForChecker`. All resolve handles in the requested
snapshot and project. The node/declaration and parent methods return `null` when no symbol exists; the
existing core `getSymbolOfDeclaration` instead retrieves a binder symbol (or `null`) from a cached source file.

| # | method | owner | status | evidence / gap |
|---|---|---|---|---|
| 1 | `release` | core | supported | program_test (refcounted; stale/cross-session handles rejected) |
| 2 | `releaseSourceFile` | core | supported | sourcefile_test |
| 3 | `retainSourceFile` | core | partial | descriptor validation tested; positive path via upstream suites |
| 4 | `getCachedSourceFile` | core | partial | via upstream suites only |
| 5 | `getSymbolOfDeclaration` | core | supported | sourcefile_test and upstream sync/async declaration-symbol, cache, and stale-descriptor cases |
| 6 | `batchRequests` | core | supported | batch_test (nesting error, pagination with continuation tokens); binary-in-batch base64 path untested |
| 7 | `initialize` | core | supported | config_test |
| 8 | `getDefaultFormatCodeSettings` | core | supported | config_test (the whole answer equals the pinned Go server's, payload ignored); upstream sync/async API cases, added with upstream `88071f4e8` |
| 9 | `createSnapshot` | core | supported | program_test, module_resolution_test, requestfs_test (full/layer request filesystems, removedPaths), session_snapshot_filesystem_test (snapshot filesystems with a nested layer or full filesystem, invalid descriptors) |
| 10 | `updateSnapshot` | core | supported | program_test, requestfs_test (layers compacted over full, retained base, release of base, fileNotifications expanded to request-symlink aliases), session_snapshot_filesystem_test and session_snapshot_filesystem_changes_test (snapshot filesystems rebased over the target snapshot: kinds, inactive sources, change summaries, program reuse, auto-imports), requestfs_rebase_test |
| 11 | `getCurrentLanguageServerSnapshot` | core | supported | session_apistate_test (port of Go's session_apistate_test.go: pending LSP changes, per-session open/close ownership, created programs released on close, standalone sessions rejected); tsrs_lsp server_apisession_test (`custom/initializeAPISession`, open-file overlays over the socket, shutdown) |
| 12 | `createBuildOrchestrator` | core | supported | tsrs_cli api_test and tsrs_lsp server_apisession_test (shared in-process build backend; fresh orchestrator per call instead of Go's recheckAllProjects reuse) |
| 13 | `disposeBuildOrchestrator` | core | supported | tsrs_cli api_test |
| 14 | `build` | core | supported | tsrs_cli api_test (references, up-to-date rebuild) |
| 15 | `buildReferences` | core | supported | tsrs_cli api_test |
| 16 | `cleanBuild` | core | supported | tsrs_cli api_test |
| 17 | `cleanReferences` | core | partial | ported Go clean(onlyReferences); no dedicated test |
| 18 | `createModuleResolver` | core | supported | module_resolution_test (default, static entries, callback; custom resolutions skip disk-layout import diagnostics under `rewriteRelativeImportExtensions`; path options kept as sent, with Go's answers for relative ones) |
| 19 | `releaseModuleResolver` | core | supported | module_resolution_test |
| 20 | `resolveModuleName` | core | supported | module_resolution_test (standalone, snapshot-scoped callback); inProgressSnapshot path exercised only via callbacks during program build |
| 21 | `resolveTypeReferenceDirective` | core | supported | module_resolution_test (type roots with a trace, Go's invalid requests); upstream sync/async API cases (conditional exports and modes, snapshot and in-progress snapshot file systems), added with upstream `8e8b07711` |
| 22 | `getEffectiveTypeRoots` | core | supported | config_test (paths kept as sent: session directory ancestors, config file directory ancestors, `typeRoots` returned unchanged, Go's panics for an unrooted result); predecode_test (Go's compiler option decode errors); upstream sync/async API cases, added with upstream `8e8b07711` |
| 23 | `getTsBuildInfoEmitOutputFilePath` | core | supported | config_test (incremental, composite and build options with `outDir`, `rootDir` and `tsBuildInfoFile` kept as sent, Go's panics for an unrooted result); upstream sync/async API cases, added with upstream `8e8b07711` |
| 24 | `parseCommandLine` | core | supported | config_test |
| 25 | `readConfigFile` | core | supported | config_test |
| 26 | `parseConfigFileTextToJson` | core | supported | config_test (comments and trailing commas, parse errors, non-object root, file name rooted at the session directory, Go's `ToRootedFilePath` panics answered as errors); upstream sync/async API cases, added with upstream `e68e56403` |
| 27 | `parseJsonConfigFileContent` | core | supported | config_test |
| 28 | `parseConfigFile` | core | supported | config_test |
| 29 | `createSourceFile` | core | supported | sourcefile_test, upstream sync suite |
| 30 | `createSourceFileFromFile` | core | partial | dispatches; exercised by upstream suites |
| 31 | `transpileModule` | core | supported | transpile_test |
| 32 | `transpileModuleFromFile` | core | supported | transpile_test |
| 33 | `transpileDeclaration` | core | supported | transpile_test (upstream api.test.ts expectations); observed: no TS9007 for `export function g() { return 1; }` under isolatedDeclarations, unverified against tsgo |
| 34 | `transpileDeclarationFromFile` | core | supported | transpile_test |
| 35 | `getDefaultProjectForFile` | core | supported | program_test |
| 36 | `getSymbolAtPosition` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 37 | `getSymbolsAtPositions` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 38 | `getSymbolAtLocation` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 39 | `getSymbolsAtLocations` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 40 | `getSymbolOfSourceFile` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 41 | `getSymbolsOfSourceFiles` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 42 | `getTypeOfSymbol` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 43 | `getTypesOfSymbols` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 44 | `getDeclaredTypeOfSymbol` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 45 | `getNonMissingTypeOfSymbol` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 46 | `getSourceFile` | core | supported | sourcefile_test (binary + base64, decoded by tsrs_api_codec), upstream sync/async suites |
| 47 | `getSourceFileNames` | core | supported | program_test |
| 48 | `getProgramStatistics` | checker | partial | checker lane: `session_program_test.rs` (the API checker's counts after a checker request, unknown project) and upstream sync/async API cases, added with upstream `ee71fb304`; no pinned-Go golden or byte-level response comparison |
| 49 | `getSourceFileMetadata` | core | supported | program_test |
| 50 | `getModeForUsageLocation` | core | partial | via upstream sync suite (Program resolved modules) |
| 51 | `getModeForResolutionAtIndex` | core | partial | via upstream sync suite |
| 52 | `getResolvedModule` | core | partial | via upstream sync suite |
| 53 | `getResolvedModuleFromModuleSpecifier` | core | partial | via upstream sync suite |
| 54 | `getResolvedTypeReferenceDirective` | core | partial | via upstream sync suite |
| 55 | `getResolvedTypeReferenceDirectiveFromTypeReferenceDirective` | core | partial | via upstream sync suite |
| 56 | `getConfigFileNames` | core | supported | program_test (extends chain, synthetic null) |
| 57 | `getConfigSourceFile` | core | partial | dispatches (root + extended configs); exercised only by upstream suites |
| 58 | `resolveName` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 59 | `getSymbolsInScope` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 60 | `getSignaturesOfType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 61 | `getResolvedSignature` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 62 | `getTypeAtLocation` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 63 | `getTypeAtLocations` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 64 | `getTypeAtPosition` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 65 | `getTypesAtPositions` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 66 | `getParentOfSymbol` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 67 | `getMembersOfSymbol` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 68 | `getExportsOfSymbol` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 69 | `getExportSymbolOfSymbol` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 70 | `getSymbolOfType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 71 | `getTargetOfType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 72 | `getFreshTypeOfType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 73 | `getRegularTypeOfType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 74 | `getOriginOfType` | checker | partial | checker lane: `union_origin_and_unique_symbol_escaped_name` (origin, null without one, Go's cast panic for a non-union) and upstream's sync/async SDK tests; dispatched through core Session |
| 75 | `getTypesOfType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 76 | `getTypeParametersOfType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 77 | `getOuterTypeParametersOfType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 78 | `getLocalTypeParametersOfType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 79 | `getThisTypeOfType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 80 | `getAliasTypeArgumentsOfType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 81 | `getAliasSymbolOfType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 82 | `getObjectTypeOfType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 83 | `getIndexTypeOfType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 84 | `getCheckTypeOfType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 85 | `getExtendsTypeOfType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 86 | `getBaseTypeOfType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 87 | `getConstraintOfType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 88 | `getTypeParameterOfMappedType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 89 | `getConstraintTypeOfMappedType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 90 | `getNameTypeOfMappedType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 91 | `getTemplateTypeOfMappedType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 92 | `getRootOfConditionalType` | checker | partial | checker lane: `conditional_type_root` (root fields, `inferTypeParameters`/`outerTypeParameters`/`alias` omitted when empty, `isDistributive`, the type response's `conditionalRootNode`, client error for a non-conditional type) and upstream's sync/async SDK tests; dispatched through core Session |
| 93 | `getTypeParametersOfSignature` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 94 | `getTypeArgumentsForResolvedSignature` | checker | partial | checker lane: real-session Rust tests (`checker_query_test.rs`) and upstream sync/async API cases, added with upstream `f5a247c0c`; no pinned-Go golden |
| 95 | `getParametersOfSignature` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 96 | `getThisParameterOfSignature` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 97 | `getTargetOfSignature` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 98 | `isOptionalParameter` | checker | partial | checker lane: real-session Rust tests (`checker_query_test.rs`) and upstream sync/async API cases, added with upstream `f5a247c0c`; no pinned-Go golden |
| 99 | `getTypeOfAssignmentPattern` | checker | partial | checker lane: real-session Rust tests (`checker_query_test.rs`) and upstream sync/async API cases, added with upstream `f5a247c0c`; no pinned-Go golden |
| 100 | `isValidPropertyAccess` | checker | partial | checker lane: real-session Rust tests (`checker_query_test.rs`) and upstream sync/async API cases, added with upstream `f5a247c0c`; no pinned-Go golden |
| 101 | `getSymbolsOfParameterPropertyDeclaration` | checker | partial | checker lane: real-session Rust tests (`checker_query_test.rs`) and upstream sync/async API cases, added with upstream `f5a247c0c`; no pinned-Go golden |
| 102 | `getContextualType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 103 | `getContextualTypeForArgument` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 104 | `getAwaitedType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 105 | `getBaseTypeOfLiteralType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 106 | `getNonNullableType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 107 | `getNullableType` | checker | partial | checker lane: real-snapshot Rust tests (`checker_test.rs`) and upstream sync/async API cases, added with upstream `fdcfaff94`; no pinned-Go golden or byte-level response comparison |
| 108 | `getStringLiteralType` | checker | partial | checker lane: real-snapshot Rust tests (`checker_test.rs`) and upstream sync/async API cases, added with upstream `fdcfaff94`; no pinned-Go golden or byte-level response comparison |
| 109 | `getNumberLiteralType` | checker | partial | checker lane: real-snapshot Rust tests (`checker_test.rs`) and upstream sync/async API cases, added with upstream `fdcfaff94`; no pinned-Go golden or byte-level response comparison |
| 110 | `getBigIntLiteralType` | checker | partial | checker lane: real-snapshot Rust tests (`checker_test.rs`) and upstream sync/async API cases, added with upstream `fdcfaff94`; no pinned-Go golden or byte-level response comparison |
| 111 | `getFalseType` | checker | partial | checker lane: real-snapshot Rust tests (`checker_test.rs`) and upstream sync/async API cases, added with upstream `fdcfaff94`; no pinned-Go golden or byte-level response comparison |
| 112 | `getTrueType` | checker | partial | checker lane: real-snapshot Rust tests (`checker_test.rs`) and upstream sync/async API cases, added with upstream `fdcfaff94`; no pinned-Go golden or byte-level response comparison |
| 113 | `getJsxIntrinsicTagNamesAt` | checker | partial | checker lane: real-snapshot Rust tests (`checker_test.rs`) and upstream sync/async API cases, added with upstream `fdcfaff94`; no pinned-Go golden or byte-level response comparison |
| 114 | `getPrivateIdentifierPropertyOfType` | checker | partial | checker lane: real-snapshot Rust tests (`checker_test.rs`) and upstream sync/async API cases, added with upstream `fdcfaff94`; no pinned-Go golden or byte-level response comparison |
| 115 | `getTypeFromTypeNode` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 116 | `getWidenedType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 117 | `getParameterType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 118 | `getTypeParameterAtPosition` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 119 | `isArrayLikeType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 120 | `isTypeAssignableTo` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 121 | `getShorthandAssignmentValueSymbol` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 122 | `getTypeOfSymbolAtLocation` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 123 | `typeToTypeNode` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 124 | `signatureToSignatureDeclaration` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 125 | `typeToString` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 126 | `symbolToString` | checker | partial | checker lane: real-session Rust tests (`checker_serialization_test.rs`) and upstream sync/async API cases, added with upstream `6d76d1307`; no pinned-Go golden |
| 127 | `symbolToEntityName` | checker | partial | checker lane: real-session Rust tests (`checker_serialization_test.rs`) and upstream sync/async API cases, added with upstream `6d76d1307`; no pinned-Go golden |
| 128 | `symbolToExpression` | checker | partial | checker lane: real-session Rust tests (`checker_serialization_test.rs`) and upstream sync/async API cases, added with upstream `6d76d1307`; no pinned-Go golden |
| 129 | `symbolToParameterDeclaration` | checker | partial | checker lane: real-session Rust tests (`checker_serialization_test.rs`) and upstream sync/async API cases, added with upstream `6d76d1307`; no pinned-Go golden |
| 130 | `symbolToTypeParameterDeclarations` | checker | partial | checker lane: real-session Rust tests (`checker_serialization_test.rs`) and upstream sync/async API cases, added with upstream `6d76d1307`; no pinned-Go golden |
| 131 | `typeParameterToDeclaration` | checker | partial | checker lane: real-session Rust tests (`checker_serialization_test.rs`) and upstream sync/async API cases, added with upstream `6d76d1307`; no pinned-Go golden |
| 132 | `indexInfoToIndexSignatureDeclaration` | checker | partial | checker lane: real-session Rust tests (`checker_serialization_test.rs`) and upstream sync/async API cases, added with upstream `6d76d1307`; no pinned-Go golden |
| 133 | `typePredicateToString` | checker | partial | checker lane: real-session Rust tests (`checker_serialization_test.rs`) and upstream sync/async API cases, added with upstream `6d76d1307`; no pinned-Go golden |
| 134 | `signatureToString` | checker | partial | checker lane: real-session Rust tests (`checker_serialization_test.rs`) and upstream sync/async API cases, added with upstream `6d76d1307`; no pinned-Go golden |
| 135 | `isContextSensitive` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 136 | `getReturnTypeOfSignature` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 137 | `getRestTypeOfSignature` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 138 | `getTypePredicateOfSignature` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 139 | `getBaseTypes` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 140 | `getPropertiesOfType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 141 | `getApparentPropertiesOfType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 142 | `getApparentType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 143 | `getReducedType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 144 | `getPropertyOfType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 145 | `getTypeOfPropertyOfType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 146 | `getIndexInfoOfType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 147 | `getIndexInfosOfType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 148 | `getConstraintOfTypeParameter` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 149 | `getDefaultFromTypeParameter` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 150 | `getBaseConstraintOfType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 151 | `getTypeArguments` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 152 | `getImportAdderEdits` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 153 | `getTrueTypeOfConditionalType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 154 | `getFalseTypeOfConditionalType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 155 | `getConstantValue` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 156 | `getSignatureFromDeclaration` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 157 | `getExportSpecifierLocalTargetSymbol` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 158 | `getAliasedSymbol` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 159 | `getSymbolFlags` | checker | supported | `symbol_types_aliases_and_imports` and sync/async SDK tests |
| 160 | `getImmediateAliasedSymbol` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 161 | `getTargetSymbol` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 162 | `getMergedSymbol` | checker | partial | checker lane: source 29 real-program Rust test and upstream sync/async API cases; no pinned-Go golden or byte-level response comparison |
| 163 | `getRootSymbols` | checker | partial | checker lane: real-session Rust tests (`checker_query_test.rs`) and upstream sync/async API cases, added with upstream `f5a247c0c`; no pinned-Go golden |
| 164 | `getSymbolOfNode` | checker | partial | checker lane: source 29 real-program Rust test and upstream sync/async API cases; no pinned-Go golden or byte-level response comparison |
| 165 | `getSymbolOfDeclarationForChecker` | checker | partial | checker lane: source 29 real-program Rust test and upstream sync/async API cases; no pinned-Go golden or byte-level response comparison |
| 166 | `getParentOfSymbolForChecker` | checker | partial | checker lane: source 29 real-program Rust test and upstream sync/async API cases; no pinned-Go golden or byte-level response comparison |
| 167 | `getExportSymbolOfSymbolForChecker` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 168 | `getFullyQualifiedName` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 169 | `getExportsOfModule` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 170 | `getMemberInModuleExports` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 171 | `getJsDocTags` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 172 | `getDocumentationComment` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 173 | `isArrayType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 174 | `isReadonlySymbol` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 175 | `isImplementationOfOverload` | checker | partial | checker lane: real-snapshot Rust tests (`checker_test.rs`) and upstream sync/async API cases, added with upstream `fdcfaff94`; no pinned-Go golden or byte-level response comparison |
| 176 | `getPropertySymbolOfDestructuringAssignment` | checker | partial | checker lane: real-snapshot Rust tests (`checker_test.rs`) and upstream sync/async API cases, added with upstream `fdcfaff94`; no pinned-Go golden or byte-level response comparison |
| 177 | `getAmbientModules` | checker | partial | checker lane: real-snapshot Rust tests (`checker_test.rs`) and upstream sync/async API cases, added with upstream `fdcfaff94`; no pinned-Go golden or byte-level response comparison |
| 178 | `getReferencesToSymbolInFile` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 179 | `getReferencedSymbolsForNode` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 180 | `getSignatureUsages` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 181 | `getCompletionsAtPosition` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 182 | `getSyntacticDiagnostics` | core | supported | program_test |
| 183 | `getBindDiagnostics` | core | supported | program_test |
| 184 | `getSemanticDiagnostics` | core | supported | program_test |
| 185 | `getSuggestionDiagnostics` | core | partial | dispatches; no fixture asserting a specific suggestion yet |
| 186 | `getDeclarationDiagnostics` | core | supported | program_test |
| 187 | `getProgramDiagnostics` | core | supported | program_test (empty case) |
| 188 | `getGlobalDiagnostics` | core | supported | program_test (empty case) |
| 189 | `getConfigFileParsingDiagnostics` | core | supported | program_test (client-supplied diagnostics round trip) |
| 190 | `printNode` | core | partial | upstream sync printNode/printFile tests pass; recovered printer panics use Go's `Kind…` names (`printing.rs` unit test); `emitNodes` (emit flags and synthetic comments by node index, upstream `5440a4cc3`): `printing_test` ports Go's session_printnode_test.go and checks malformed `emitNodes` against Go's decoder errors; `originalFiles`/`originalNodes` (upstream `b9f8778ca`) give updated and cloned nodes their parsed originals from cached source files, checked against Go's answers in `printing_test` |
| 191 | `formatNodeForInsertion` | core | partial | upstream sync formatNodeForInsertion tests pass |
| 192 | `emit` | core | supported | program_test (write-through, no TSRS_EMIT), requestfs_test (full filesystem returns emittedFilesContents, no disk write) |
| 193 | `emitToString` | core | supported | program_test |
| 194 | `getJavaScriptEmit` | core | supported | program_test |
| 195 | `getDeclarationEmit` | core | supported | program_test |
| 196 | `getAnyType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 197 | `getStringType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 198 | `getNumberType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 199 | `getBooleanType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 200 | `getVoidType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 201 | `getUndefinedType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 202 | `getNullType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 203 | `getNeverType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 204 | `getUnknownType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 205 | `getBigIntType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 206 | `getESSymbolType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 207 | `getNonPrimitiveType` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 208 | `getWellKnownSymbols` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 209 | `getWellKnownSignatures` | checker | partial | checker lane: real-snapshot unit tests + pinned-Go golden subset; dispatched through core Session; not byte-compared end-to-end |
| 210 | `startCPUProfile` | core | not implemented |  |
| 211 | `stopCPUProfile` | core | not implemented |  |
| 212 | `saveHeapProfile` | core | not implemented |  |

## Request-filesystem regression fixtures

`cargo test -p tsrs_api --test integration requestfs_differential` runs the production request filesystem against 11
pinned-Go scenarios (20 updates, 142 filesystem queries and every update's change summary), plus layering over
real files and symlinks. No Cargo feature is needed. Fixtures and their generator are in
`crates/tsrs_api/tests/fixtures/`: place `requestfs_gen.go.txt` in the pinned
`tsc/internal/api/requestfilesystem` package and run
`GOWORK=off SCENARIOS=<requestfs_scenarios.json> SCENARIOS_OUT=<out> go test -run ZZDump ./internal/api/requestfilesystem/`.

## Known gaps (core lane, tracked for follow-up)

- Request filesystems are ported (`crates/tsrs_api/src/requestfs.rs`) and enter the project snapshot as Go's
  layered, rebasable file system: overlays are rebased under them and client `fileNotifications` are expanded
  to request-symlink aliases (Go `ExpandFileChanges`; requestfs_test). Callback filesystems (`--callbacks`, Go
  `callbackfs.go`) are ported in `crates/tsrs_api_transport/src/callbackfs.rs`; like Go, invalid callback responses
  panic and become request errors (a panic on a worker thread can poison shared caches; not yet hardened).
- API builds differ from `tsrs -b` in how they run, not in what they write: each `build` call uses a fresh
  CLI orchestrator (the state Go's `recheckAllProjects` leaves; reuse across builds comes from the
  `.tsbuildinfo` files on disk, as for any rebuild), runs one project at a time on the request thread, and
  builds programs single-threaded, so `--builders` and checker parallelism do not speed up API builds and
  `singleThreaded` is forced on (it does not appear in outputs or build info). The output files, `.tsbuildinfo`
  included, and the exit status are byte-identical to `tsrs -b` on the same graph
  (`api_build_outputs_match_cli_build`), and up-to-date rebuilds build nothing (`api_test`). This is what
  makes per-build memory freeable; it trades build throughput for bounded memory.
- Build orchestration runs the `tsc -b` orchestrator in-process through `tsrs_api::build::BuildBackend`.
  Every API session installs this backend by default, including library and LSP-attached sessions; embedding hosts
  can replace it. Clean uses the last build's graph like Go; clean existence checks use the uncached filesystem.
- Profiling (`startCPUProfile`, `stopCPUProfile`, `saveHeapProfile`) is not implemented (no pprof
  equivalent).
- Node index tables are cached per live source file keyed by the file's address (lookups never assign the
  file's lazy node id) and evicted when the file's region is freed; Go stores them on the file itself.
- Re-entrancy attribution: snapshot builds read files through a `ScopedFs` that enters the creating
  request's transport `RequestScope`, so client callbacks from compiler worker threads are attributed to
  that request; API builds run their tasks on the request thread. Remaining divergence: a request whose own
  slow client callback holds a contended resource cannot be told apart from callback re-entry by attribution
  alone, so a waiter can still get the re-entrancy error after the transport's configurable grace period
  where Go would wait (or hang). Reads made later by a retained snapshot count against its finished request.
- Re-entrancy: nested requests from client callbacks are served; the build orchestrator lock uses the
  transport's `lock_for_request` (bounded error instead of deadlock); the checker lane gates its API checker
  lease the same way. Request params are validated with Go's strict JSON (unpaired surrogates, duplicate
  members) before decoding; `null` params decode to the zero-value struct. Field-type mismatches have Go's
  invalid-request class and `failed to unmarshal *api.<Type>` prefix, but not Go's exact jsontext wording.
  Every method's top-level params fields (generated from pinned `proto.go` into `paramfields.rs`) are
  checked in Go's field order before any lookup, for core and checker methods alike (`predecode.rs`);
  unknown keys are ignored. Integer fields are checked against the raw number lexeme and the Go type's range
  (`1e3`/`1.0` are invalid syntax; int32/uint32/int/uint64 bounds), array element kinds are checked, and
  null elements of `[]string`-like arrays are zero values, as in Go. Remaining wording differences (runtime
  matrix on f70371e): Go includes the number literal and `: invalid syntax`, reports the first invalid field
  in document order (this reports struct order), qualifies element types (`[]api.BatchRequest`) and prints
  alias names (`core.ModuleKind`). Nested api-package structs (program options, symbol references, import
  adder actions, module-resolution specs, diagnostics, file notifications) are checked the same way before
  any lookup, and `project.SyntheticProjectID` values go through Go's decoder rules (null and non-synthetic
  text are decode errors). Integer IDs are read from their own literal (by position in the parsed params
  tree), so values above 2^53 are exact at any depth; batch items keep their raw params bytes (Go
  `json.Value`). Structs from other Go packages are decoded from the parsed value with Go's rules, checked
  against runtime's c246 session review: integer fields of `core.CompilerOptions` (int32 enums, `*int`) and
  `core.BuildOptions.builders` need plain integer syntax (`1e1` is invalid). `target`, `module` and `jsx`
  are int32 newtypes (as in Go), so any number Go accepts is kept, echoed and compiled with Go's semantics:
  switch defaults and comparisons see the raw value (e.g. `target:12345` transforms maximally, `module:-1`
  emits CommonJS, `jsx:12345` keeps JSX without the "--jsx not set" error); checked against
  runtime-f2-review's cases. `moduleResolution` is an int32 newtype too: a number with no named kind is kept
  (createPrograms, createBuildOrchestrator, builds of import-free projects and their outputs/cleans work as
  in Go), and resolving a module with it reaches the ported resolver's `Unexpected moduleResolution` panic at
  the same point as pinned Go (resolver.go `ResolveModuleName`); Go's server crashes there, tsrs converts that
  panic to the stable client error `unsupported moduleResolution value N (not a ModuleResolutionKind)` and
  stays usable (orchestrator map lock poisoning is tolerated). Unknown `moduleDetection`/`newLine` numbers are echoed and
  compile like Go's fallback (runtime f552 review). Go `*int` options (`maxNodeModuleJsDepth`, `builders`,
  `checkers`) take any int64, exact from the request literal and echoed exactly (`json::Value::Integer`);
  above int64 is out of range. `checkers` is clamped like Go (`max(min(n, files, 256), 1)`; tsrs used to
  turn a negative count into the file count). Prior limitation, not API-specific: a tsconfig float far
  outside int64 (`9.3e18`, `1e19`) for these options saturates in Rust; Go's float-to-int conversion is
  architecture dependent there (amd64 gives MinInt64, arm64 saturates). Malformed
  tristates and unknown options are ignored, as in Go. Request filesystems are type-checked before any
  lookup (`kind`, `files`, `directories`, `symlinks.target/host`, `removedPaths`), with `null` values and
  elements as zero values. Pinned Go crashes on a relative, empty or null project reference path and on a
  missing referenced project; tsrs instead returns a client error for non-absolute paths and reports a
  missing project as a `File '…' not found` program diagnostic. Error wording is encoding/json v1 style.
- Response shapes from paired runs (parity f703): `updateSnapshot` omits an empty `changes` (json/v2
  `omitempty`); `cleanBuild` keeps Go's per-orchestrator existence answers until the next build, so a clean
  after a clean lists the project's outputs again.
- Unwinding builds (a panic while building a program that the API answers as an error, today the module
  resolver's `Unexpected moduleResolution`): a snapshot clone rolls back the parse-cache references its
  programs took (journal in `ProjectCollectionBuilder`), the file loader frees its project reference mapper,
  createSnapshot releases its root reference and an API build frees its fresh orchestrator, so repeated
  failures stay flat (codec d9be067 probe; `failed_program_builds_release_their_files`,
  `failed_builds_free_their_orchestrator`). Other state an arbitrary panic could leave is not audited.
- Memory: snapshots free their programs, checkers, emit allocations and a full build's shared data
  (processed files, project-reference mapper, loader and dts-faking resolution hosts) with the build's base
  region (createSnapshot+release cycles stay flat; `tests/memory_test.rs`). The first attempt at freeing
  the mapper exposed a pre-existing use-after-free in `tsrs_project` (`update_program` read the replaced
  program after dropping its owner); fixed, with a perturbation/ASAN-validated regression test
  (`inferred_project_rebuild_frees_safely`). Transpile frees its one-file program including the compiler
  checker pool's checkers (previously leaked; ~5 KiB/call of allocator retention remains), and config
  requests run in scratch regions. API builds allocate in per-task regions (one builder, tasks
  run on the request thread, programs single-threaded and freed after each project) and each build handle
  keeps only its last build (for cleans); 120 rebuilds retain no more than one (`memory_tests` in
  `crates/tsrs_cli/src/api.rs`; ~19 MiB per rebuild before). File texts parsed inside a freeable region are
  copied into it and unregistered with it instead of leaked. Still retained: the request thread's arena use
  outside these paths. Unregistered
  source texts free their memory but not their registry slot; slots are never reused, so a very long-lived
  session that parses more than 2^20 files in freeable regions falls back to the slower text lookup path.
