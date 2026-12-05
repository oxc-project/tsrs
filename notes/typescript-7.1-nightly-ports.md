# TypeScript 7.1 nightly catch-up ports

This log records the move from the `v7.1-beta` tag (`3e9236361fa97a9e6c685f4833ac457ae2d8c50a`) to the
`typescript@7.1.0-dev.20261202.1` nightly (`23091b541b898c22c9695f72b417bdb631261c37`): 241 upstream commits, ported in
upstream order with one tsrs commit per upstream commit, as in [the source-upgrade log](typescript-623-ports.md), and
then to the `typescript@7.1.1-rc` release candidate (the `v7.1-rc` tag, `75280642094620aaa7fa01077be1f456d0178655`):
16 more. Each tsrs commit carries an `Upstream-Commit` trailer; upstream changes that need no Rust code get an
evidence-only commit that adds their entry here. The work lands in eight batches, each ending on a published build so
its output can be checked against Microsoft's compiler build for that day:

| Batch | Ends at | Upstream end commit | Commits |
| --- | --- | --- | ---: |
| 1 | `7.1.0-dev.20261030.1` | `0b0aeb31e416c280bcbef7d7734aa21e7d999cdd` | 36 |
| 2 | `7.1.0-dev.20261103.1` | `042e0fb9574980bd67964165df295e629f834fe3` | 27 |
| 3 | `7.1.0-dev.20261106.1` | `a59fafb8e7b5b2efef0568149fea03caad02356a` | 33 |
| 4 | `7.1.0-dev.20261113.1` | `056d69edb807d4cd4351059f084a7f191c6aea0f` | 28 |
| 5 | `7.1.0-dev.20261117.1` | `68672025cc6f01c845051d9f9b04200b0382942c` | 27 |
| 6 | `7.1.0-dev.20261120.1` | `f5a247c0ca4e85f1f6ed304c71f149c9f6b3290e` | 45 |
| 7 | `7.1.0-dev.20261202.1` | `23091b541b898c22c9695f72b417bdb631261c37` | 45 |
| 8 | `7.1.1-rc` | `75280642094620aaa7fa01077be1f456d0178655` | 16 |

Within a batch the published pin (Cargo metadata, npm dependency, benchmark snapshots) stays on the previous nightly;
only the ignored `ts-ref` checkout advances to each ported commit. The batch's last commit moves the pin.

## Per-commit gate

Every commit that changes a compiler input runs the same gate at its exact upstream source, on a Linux arm64 build
machine (32 cores) with the `ci` profile:

- the full compiler and conformance suites with every baseline kind (`tsrs-test run --suite all --baselines all`),
  once in Go's single-threaded checker history and once in fast mode (canonical history, parallel checking);
- a comparison of all twelve complete pass lists (six baseline kinds, two modes) with the preceding commit's gate:
  no pass may be lost, except for upstream fixtures that the commit removes or renames;
- `tools/regressions.sh`, source lint and script checks, generated-code freshness (`tools/gen-check.sh`),
  warnings-denied Clippy on all targets and the full workspace test suite;
- for language-service changes, the Go fourslash gate; for API and SDK changes, the vendored SDK check and the upstream
  Node API suites against both the Go server built from the same commit and tsrs.

An entry below gives the counts only where they change. Evidence-only commits whose compiler inputs are identical to
the preceding commit's reuse its gate.

## Batch 1: `v7.1-beta` → `7.1.0-dev.20261030.1`

### 01. `6b2907c54b` — [api] Client performance optimizations

Upstream `6b2907c54b37f867f26346cddfbfc033be537cb0` (#64823) changes the Node API protocol for a faster client:
projects get a numeric `handle` (kept across snapshot clones, new when a project is recreated) that requests send
instead of the logical project ID; response node handles become `index.kind.#sourceFileID.path` and requests send
`index.#sourceFileID`, resolved with the new `Program.GetSourceFileByNodeID`, so a handle names one exact AST; and
type `objectFlags`, `isTupleType`, `value` and `isThisType`, symbol `checkFlags` and signature `flags` become
`omitzero`. The SDK client is rewritten around these. tsrs follows without deviation: `tsrs_project` adds `Handle`,
`Project::handle` and `ProjectCollection::get_project_by_handle`; `tsrs_compiler` adds
`Program::get_source_file_by_node_id`; `tsrs_api_codec` writes the new response handle and parses the request form
(with Go's `strconv.ParseUint` error text); `tsrs_api` decodes `project` as a uint64 (params table and checker lane),
keys its registries by handle, adds `handle` to project responses, passes the logical ID only to the language service
and the auto-import registry, and omits the `omitzero` fields. `npm/tsrs` is synced to the commit; no patch changed.

Go's new `nodehandle_test.go` and the API `projecthandle_test.go` are ported (`nodehandle_test.rs`,
`projecthandle_test.rs`, a second session standing in for Go's separately parsed AST), with the new handle assertions
in `session_apistate_test.rs`; `project/projecthandle_test.go` reads unexported collection fields and has no
integration home (the API tests cover its clone, removal and recreation cases). Existing API tests now send handles.
The checker lane's Go goldens were re-recorded from this commit with `regen.sh`, its probe now sending handles and
request node handles: `go_probe_6b2907c5.jsonl` and `go_flags_6b2907c5.jsonl` replace the b85298b6 files, and the 23
shape responses this commit changes (against a recording at its parent) are a new override file,
`go_shapes_6b2907c5_handles.jsonl`. The comparisons normalize project handles and the file id inside node handles,
both per-process counters. A full shapes re-recording also differs in 15 responses that already changed before the
pin (wrong-kind casts now panic `Invalid type cast` since upstream f3a9375b5, and an absent `file` panics
`path must not be empty`); those stay on the old recording and are left for a separate fix. Node API parity:
`lifecycle` sends handles (its soft golden re-recorded from the Go oracle), and `async-export-symbol` normalizes the
file id and is re-recorded. The published pin is unchanged.

Gate `c01-6b2907c54-r2` passes (the first run failed only Clippy on an inlinable format argument in the Linux-only
memory test). Both conformance histories keep 13,700 diagnostic, 12,998 type/symbol, 13,626 JavaScript, 149
JavaScript-map and 156 source-map passes; all twelve pass lists equal the base gate's (`base-5ba55790`, compared
with the gate's rule because the box had no accepted run linked yet). The workspace runs 1,531 tests (the three new
ones included); the upstream and parity Node API suites pass 947 of 950 tests with 3 todo on both the Go server built
from this commit and tsrs, and the SDK copy matches the commit.

### 02. `28534d7609` — Make LSP server load content mappers only from node_modules inside workspace folders

Upstream `28534d7609062699a68b1b66e2367f8d95dbf290` (#64837) stops the language server from loading a content mapper
package that is not installed in a `node_modules` directory inside one of the workspace folders it was initialized
with: such a mapper is dropped with the new error TS18124 ("The content mapper package '{0}' is outside the open
workspace and will not be loaded."). The server takes its roots from the `file:` workspace folders, else the root URI,
else an absolute root path, so a client that sends none loads no mappers; the check uses the package's logical path
(before symlinks), so a workspace `node_modules` entry that links outside is allowed and an outside one that links
inside is not. Config parsing gains a `ParseConfigHost` (file system plus `IsContentMapperPackageAllowed`); every
other caller (the compiler and build hosts, `tsc`, watch, the API's config requests, the test harness) passes a
default host that allows everything, leaving trust to `runExternalCode`, and so do API sessions, whose
`InitialWorkspaceRoots` stay nil. The Go fourslash harness sends root URI `file:///` for its external-code tests.
tsrs already had a `ParseConfigHost` trait (file system and current directory); it gains
`is_content_mapper_package_allowed`, whose provided body is Go's default host. `tsrs_tsoptions`
`resolve_content_mapper_manifest` asks the host after resolution, `tsrs_project` adds
`SessionOptions::initial_workspace_roots` (`Option`, as Go distinguishes nil from empty) and the registry builder's
check, `tsrs_lsp` adds `get_initial_workspace_roots` and passes its result, and the diagnostic is generated. One
tsrs-only difference: a workspace folder or root URI that names a file URI without a file name adds no root, where Go
panics (the server already treats such URIs as client errors).

Go's new `TestParseConfigHostContentMapperAuthorization`, `TestContentMapperPackageMustBeInWorkspace` (all six cases,
symlinks included) and `TestGetContentMapperWorkspaceRoots` are ported; with the check disabled, the project test
fails on its first denied case. The Go message count test moves to 2,230. The one-line change to
`server_contentmapper_test.go` (a root URI) has no counterpart: that test was never ported. The published pin is
unchanged.

Gate `c02-28534d760-r3` passes. Both conformance histories keep their passes and all twelve pass lists equal
`c01-6b2907c54-r2`'s; the workspace runs 1,534 tests; Go fourslash passes 4,149 groups and skips 413, the same
passing set as the base. An earlier run (`-r2`) lost the 57 `TestContentMapper*` fourslash groups because the
fourslash runner extracted the Go harness and tests at the Cargo pin, whose harness does not yet send the
`file:///` root URI this commit adds; the gate now extracts them at the ported commit, like the conformance stages
(the first run, `c02-28534d760`, also failed the message count test fixed above).

### 03. `5733ab05f5` — [api] Remove package.json "imports"

Upstream `5733ab05f5a56c5a70b8e5493e788abf89a4b40b` (#64879) drops the `"imports"` map (`#getExePath`, `#enums/*`,
`#vscode-jsonrpc/node`) from the JS API package. The generated enum modules move from `src/enums/*.ts` and
`*.enum.ts` to a top-level `enums/` directory of plain `*.js` and `*.d.ts` files that the package publishes (`files`
gains `enums`), and every SDK source and test imports them, `lib/getExePath.js` and the vendored vscode-jsonrpc by
relative path; upstream's enum, AST, options and protocol generators change to emit those paths. No Go compiler code
changes. tsrs follows in its SDK copy: `npm/sdk/sync-upstream.mjs` also copies `enums/`, `npm/tsrs` is synced to the
commit (no patch changed: the connection-loss patch still applies to the reordered `async/client.ts` imports), and
`npm/tsrs/package.json` drops the same `"imports"` map and adds `enums` to `files`, as upstream's manifest does. No
tsrs generator writes SDK TypeScript, so nothing is regenerated. Tooling that read the old layout follows: the Node
API harness copies `enums/` into its work tree (`tools/node-api/run-upstream.mjs`), the codec oracle loads
`enums/syntaxKind.js` and `enums/tokenFlags.js` from the compiled `npm/tsrs` (its usage now names that package, as
the codec README already did), the sparse-checkout hints in `CONTRIBUTING.md` and the transport round-trip test add
`packages/typescript/enums`, and the `npm/build.mjs` comment that relied on the import map now names the relative
imports. `npm/README.md` still lists the copied directories without `enums/` (README edits wait for an explicit
request). The published pin is unchanged.

The SDK copy matches the commit (194 files); `node npm/build.mjs --sdk-only` compiles it and passes its declaration
checks; the SDK's own tests pass from source against tsrs (978 of 978); a packed main package carries the 76 enum
files and no `imports` map, and `npm/sdk/smoke-consumer.mjs` passes all 25 steps, including the nodenext typecheck of
the declarations and sync and async use of the `tsrs/ast` enums; the transport round trip passes against the clients
at this commit. Gate `c03-5733ab05f` passes: both conformance histories keep their passes, all twelve pass lists equal
`c02-28534d760-r3`'s (none lost or gained), the workspace runs 1,534 tests, the SDK copy check matches the commit, and
the upstream and parity Node API suites pass 947 of 950 tests with 3 todo on both the Go server built from this commit
and tsrs.

### 04. `538671d3cc` — Handle missing release tags correctly

Upstream `538671d3cc2dc1fa292dbb00185d3cdbef9aa73b` (#64887) changes only the Azure publish pipeline
(`tools/pipelines/typescript-publish.yml`): its release-tag lookup uses `git/matching-refs` and an exact ref match, so
a missing tag no longer fails the publish step. tsrs has no corresponding pipeline; this is an evidence-only entry.
The upstream `tsc/` tree (`715eca7addd2`) and `packages/typescript/` tree (`5bacbe1cb2d4`) are identical before and
after the commit, so no compiler, SDK, fixture or generated input changes, and gate `c03-5733ab05f` applies
unchanged. The published pin is unchanged.

### 05. `b8657191f1` — Restore index signature details in property hovers

Upstream `b8657191f1ccf97f333923867a98f3435db3c66d` (#64586) makes quick info on a property that resolves through an
index signature show the signature instead of a bare type: `(index) Dictionary[string]: number` (the owning symbol,
then every key type of that index symbol joined by ` | `), where it showed only `number` (issue #64582). The checker
gains `GetIndexInfosOfIndexSymbol`, which collects the index symbol's parent's members, sorts them with `sortSymbols`
and calls `getIndexInfosOfIndexSymbol`; `getQuickInfoAndDeclarationAtLocation` writes the new prefix for symbols
with `CheckFlagsIndexSymbol`. tsrs follows without deviation: `tsrs_checker` adds
`Checker::get_index_infos_of_index_symbol_exported` (`exports.rs`), and `tsrs_ls` `hover.rs` writes the `(index)`
prefix, the parent symbol (no enclosing declaration) and the key types in the same branch. The two JSX intrinsic
quick-info baselines upstream changes, the four new `quickInfoIndexSignature*` Fourslash tests and the four it
un-skips (`jsDocPropertyDescription1`, `4` and `7`, `quickInfoOnPropDeclaredUsingIndexSignatureOnInterfaceWithBase`)
run from `ts-ref`; no tsrs skip or overlay list named them. The published pin is unchanged.

Gate `c05-b8657191f` passes. Both conformance histories keep 13,700 diagnostic passes and all twelve pass lists equal
`c03-5733ab05f`'s (none lost or gained); the workspace runs 1,534 tests. Go Fourslash at this commit passes 4,157
groups and skips 409 (4,149 and 413 at `c02-28534d760-r3`): the eight gained groups are exactly the four new
`TestQuickInfoIndexSignature*` tests and the four un-skipped ones, with none lost; the two changed JSX intrinsic
baselines (`TestQuickInfoOnJsxIntrinsicDeclaredUsingCatchCallIndexSignature` and `...TemplateLiteralTypeSignatures`)
keep passing against the updated reference baselines. The capability table's Fourslash count follows the Cargo pin
and changes when the batch moves it.

### 06. `98add1bbed` — Avoid repeated root scans in no-op builds

Upstream `98add1bbed1c814e97457587c2da407dc3f78330` (#64898) makes the `tsc -b` up-to-date check cheaper: for every
non-root file in an incremental build info, it decided whether the file is a content mapper's virtual output of a
root (`<root>.<n>.<ext>`, skipped when it no longer exists) by scanning every root, which made a no-op build of a
project with many roots quadratic. The renamed `isContentMapperVirtualFilePath` now reads the extension first (a
supported virtual extension; declaration extensions are not), cuts the index at the last dot and looks the root name
up with the new `BuildInfoRootInfoReader.HasRoot`; `IsSupportedVirtualExtension` becomes a `switch`. Both forms
accept exactly the same paths (an integer index has no dot, so the last-dot cut finds the root the scan found), so
only the cost changes. tsrs follows: `tsrs_execute` `buildtask.rs` replaces
`is_content_mapper_supplemental_build_info_path` with `is_content_mapper_virtual_file_path`, `tsrs_incremental` adds
`BuildInfoRootInfoReader::has_root` (taking `&str`, so the root name is looked up without allocating) and
`tsrs_tsoptions` `is_supported_virtual_extension` becomes a `matches!`. One difference from Go: tsrs has no
`PathKey` type, so Go's `TryPathKeyFromCanonical` check of the root name has no counterpart; it only rejects names
that are not normalized rooted paths, and every root key is one, so the result is the same. The published pin is
unchanged.

Go's two new tests are ported into `buildtask_contentmapper_test.rs` (all 29 path cases, and the resolved-root case:
only the original root names virtual files); Go's new benchmark is not, as tsrs has no home for Go's package
benchmarks (its benchmarks are whole-compiler runs). The nine content-mapper `tsc`/`tsbuild` scenarios, dumped from
Go at this commit, replay through the tsrs harness and match their reference baselines, and
`tools/contentmapper-e2e.sh` passes both cases. Gate `c06-98add1bbe` passes: both conformance histories keep
13,700 diagnostic passes and all twelve pass lists equal `c05-b8657191f`'s (none lost or gained), and the workspace
runs 1,535 tests (one more: the old single test became Go's two).

### 07. `fe95f01c99` — Add copilot instructions to avoid excessive change summaries

Upstream `fe95f01c99bd3d7f39643f36d6b7852bdb9aaf2b` (#64926) adds three lines to `.github/copilot-instructions.md`
telling its coding assistant not to summarize changes in repository markdown files. tsrs has no corresponding file
(its agent rules are in `AGENTS.md`, which does not follow upstream's); this is an evidence-only entry. The upstream
`tsc/` tree (`05652e053da6`) and `packages/typescript/` tree (`5bacbe1cb2d4`) are identical before and after the
commit, so gate `c06-98add1bbe` applies unchanged. The published pin is unchanged.

### 08. `a91e93821f` — Reload cached files for `Created` watch events

Upstream `a91e93821feafd081641f9f5d161eba626d0b2ce` (#64909) makes the language server pick up a file that an editor
saves atomically (write a temporary file, rename it over the target), which file watchers report as `Created`: a
`Created` event for a closed file the server had already read used to leave the old content cached, so the program
kept the stale text. `markDirtyFiles` now filters `Created` like `Changed` (a cached path is reloaded and kept only
when its content changed; a path with an open overlay is dropped), the new `expandCreatedCacheEntries` expands a
`Created` directory into the cached files under it, `expandRealpathAliases` expands `Created` too (including a
created ancestor directory of a symlinked package's realpath), `watchChangesOverlapCache` also looks at `Created`,
and the excessive-events path runs both expansions after it has classified the batch. In `processChanges`, any watch
event or save on an open file now recomputes whether the overlay matches the disk (a save no longer marks it as
matching without reading the file). tsrs follows without deviation: `tsrs_project` `overlayfs.rs`
(`process_changes`, `FileEvents::watch_observed`), `snapshotfs.rs` (`watch_changes_overlap_cache`, new
`expand_created_cache_entries`, `mark_dirty_files`, `expand_realpath_aliases`) and `snapshot.rs`
(`process_file_changes`). Nothing tsrs-specific needed reconciling: its snapshot file cache, realpath aliases and
overlay handling are Go's, and no other tsrs code reads `Created` or relied on a save marking an overlay as matching
the disk. The published pin is unchanged.

Ported tests: Go's two updated overlay tests (they now write the saved text to disk first) and its new save/watch
create test (both orders) in `overlayfs_test.rs`; the three new session tests (a `Created` event on an open file in
either order with a save, an atomic save of a closed program file, and VS Code's temp-file sequence) in
`session_test.rs`; and the new `TestBulkCacheInvalidation` subtest (three cases, one through the excessive-events
path) in a new `bulkcache_test.rs`, the first of that Go file's subtests tsrs ports. All nine new tests fail
without the source change. Go's four new `snapshotfs_test.go` subtests are not ported: they drive the crate-private
snapshot file-system builder directly, and two build a bare `Snapshot` from parts, which tsrs cannot construct outside
the crate. (When this was written none of that file's tests were ported; `snapshotfs_test.rs` now ports one other
subtest.) Locally the 40 Go Fourslash file-rename groups
(`willRenameFiles` sends `Deleted` and `Created` watch events) pass 39 and skip 1.

Gate `c08-a91e93821-r2` passes its conformance, workspace and fourslash stages: both conformance histories keep
13,700 diagnostic passes and all twelve pass lists equal `c06-98add1bbe`'s (none lost or gained); the workspace runs
1,544 tests (nine more: the ported tests); Go Fourslash passes 4,157 groups and skips 409, the same pass list as
`c05-b8657191f`. Its new Go scenario stage (Go's tsc, tsbuild and watch scenario tables, dumped from ts-ref and
replayed by `tsrs_execute`'s `tsctests` harness) aborted before any scenario because all 550 ran in one process
and exhausted the 32 GiB compressed-pointer arena range; the gate now runs one process per scenario group. With that,
the baseline (`base-5ba55790-ts2`, the code before this catch-up) passes 523 of the 550 scenarios and fails 27, and
this commit passes the same 523.

### 09. `8d9b6da99e` — Lazy member resolution for class and interface types

Upstream `8d9b6da99ea7d4a8e7d906dd2532456dfe14e24f` (#64915) makes Go's default checker resolve class, interface and
tuple types lazily: each class or interface, together with the layouts of its bases, gets one member layout (the
uninstantiated members, declared ones first, each part in symbol order) shared by all its instantiations, and a
resolved type creates each member only when it is asked for; `keyof`, weak-type, string-index-only, discriminant and
unmatched-property checks read the uninstantiated layout instead. Member order changes with it: a tuple's own
elements now come before the members inherited from `Array`, so `arityAndOrderCompatibility01` reports property `0`
or `length` instead of `pop()`. tsrs follows. `tsrs_checker` types.rs adds `LazyState`, `MemberLayout`, `MemberInfo`,
`TypeReference::lazy` and Go's `StructuredType` accessors (`get_member`, `get_members`, `get_property_at`,
`get_properties`, `has_properties`, `get_lazy_state`; checker methods that take the type, since a Rust payload has no
back pointer to its header or checker); checker_09.rs ports `resolveObjectTypeMembers`, `getMemberLayout[Key]`,
`createMemberLayout`, `getLayoutPropertiesOfType` and `getLazyStateOfType`, and every call site in the Go diff
follows (checker_03/06/08/10/11/13/15, relater_1, the node builders, the semantic-token and completion readers of
`Properties()`). Deviations: Go keeps a nil slot per member in `t.properties`; Rust slices hold no nils, so the slots
live in the lazy state and `get_properties` stores the filled list in `t.properties`. `memberInfoMap` is a
`SymbolTable` whose entry positions are the slot indexes (new `SymbolTable::index_of_hashed` in `tsrs_ast`). The sort
calls `sort_symbols` on the declared and the inherited members (Go's comparator, declared first). Go's now unused
`instantiateSymbolTable` is not kept. tsrs-only fast paths that read a resolved member table directly
(`resolved_property_source`, `try_resolved_property`, the augment-name filter, the contextual and discriminant
memos) now read through `get_member`, or through `peek_member_hashed` where asking must not instantiate a member.

As Max decided, tsrs's own opt-in port of #64475 (lazy member tables for class, interface and tuple references) is
retired, so default and fast mode both run upstream's layouts: the tables, the L1/L9/L10/L11 candidates, the
reference half of the `somePropertyReducesToNever` skip, five switches (`TSRS_LAZY_TUPLES`, `TSRS_LAZY_HAS_PROP`,
`TSRS_LAZY_UNMATCHED`, `TSRS_LAZY_EMPTY`, `TSRS_LAZY_UNAFFECTED`), 14 `--extendedDiagnostics` rows, the Node API's
`MembersResolved` patch and the `has_properties_of_structured_type_exported` workaround go; `--fast`, `--lazyMembers`,
`--noLazyMembers` and `TSRS_LAZY_MEMBERS` keep switching #64526's lazy `keyof` mapped types, L5, L6 (since superseded: the
`3ed3a7d93` port runs it in every mode, notes/typescript-post-beta-speedups.md), B2, the tuple
literal-index shortcuts (gated by the master switch now) and the lazy conditional simplification branches
(notes/lazy-members.md has the full list). No test exercised only the retired tables. The published pin is unchanged.

Gate `c09-8d9b6da99` (against `c08-a91e93821-r2`) passes. Both conformance histories go from 13,700 to 13,707
diagnostic passes and lose none of the twelve pass lists; each history's error, `.types`, `.symbols` and `.js` lists
gain exactly the seven new upstream fixtures (`lateBoundMemberLayoutReentrancy`, `lazyInheritedMemberLookup`,
`namespaceImportOfCallableInterfaceExport(esmoduleinterop=true)` and the four `sharedMemberLayout*`; the
`esmoduleinterop=false` variant has no reference baselines and is skipped). `arityAndOrderCompatibility01` keeps
passing in both histories against its changed baseline, so fast mode now gives the same results as Go history
there. Workspace tests 1,544 passed; Go's tsc/tsbuild/watch scenarios 523 of 550, the same list as before; Go
Fourslash 4,157 pass and 409 skip, the same pass list as `c05-b8657191f`. Locally the regressions all pass and the
LS and API integration tests (including the semantic-token case recorded from tsgo) pass unchanged.

### 10. `8a62bbe746` — Don't resolve mapped type members to find their signatures

Upstream `8a62bbe746909624b69b6e671026b454da2f02cf` (#64873) makes `getSignaturesOfStructuredType` answer "no
signatures" for mapped and reverse mapped types without resolving their members (neither kind ever has call or
construct signatures). Resolution order changes as a result: a mapped type that used to be resolved early by a
signature query is now resolved later, so a recursive mapped type can come out differently (in
testdata/regressions/lazy-mapped-pending-members, the inferred insert model prints as `{ [x: string]: any; }` instead
of `{}`). No upstream baseline changes. tsrs follows in checker_09.rs `signatures_of_structured_type` (the resolved
fast path skips mapped and reverse mapped types; the unresolved path returns no signatures for them). This
supersedes tsrs's fast-only early return for mapped types from its #64526 port, so it, the `mapped_types_resolving`
guard added for issue #649 (which existed only to keep that early return from bypassing Go's then-eager resolution)
and the fast-mode `--extendedDiagnostics` row "Mapped signature early returns" are removed; default and fast mode now
both run Go's check (notes/lazy-members.md). No deviation from Go. The published pin is unchanged.

The regression fixture's `expected.txt` is re-recorded from Go built at this commit (Go at the parent commit printed
the old output; across all 88 regression fixtures it is the only one whose Go output changes), and tsrs prints Go's
new output in both modes. Locally: all 88 regressions pass (fast mode, as `tools/regressions.sh` runs them), and
tsrs's default mode matches Go at this commit on every fixture where Go's single-threaded output matches
`expected.txt`; of the 1,613 compiler and conformance cases whose names match mapped, homomorphic, isomorphic,
`keyof`, reverse, infer, generic, constraint, conditional, contextual, partial, readonly, record, circular or
recursive, none fails any baseline kind in either Go history or fast mode; `tsrs_checker` integration tests pass; warnings-denied Clippy on
`tsrs_checker` and `tsrs_core` is clean. The gate should show no pass-list change in either history (no fixture is
added or removed upstream). Gate: `c10-8a62bbe74`; results in the batch 1 gate table at the end of this file.

### 11. `49e6983021` — Preserve non-module errors for imports without attributes

Upstream `49e69830214c55a8cc361aa3c4e7412d0afd02fe` (#64884) keeps TS2306 ("File '…' is not a module") when an
import without attributes (or with an empty `with {}`) resolves to a script file, or to a file with no module
symbol, that a pattern ambient module (`declare module "*.svelte"`) also matches: the checker used to fall back to the
pattern ambient module and so silently typed the import from it. In `resolveExternalModule`, the fallback to a pattern
ambient module for a resolved file without a symbol now runs only when the import has non-empty attributes, so an
import with `with { type: "text" }` still picks the attribute-matched pattern module. tsrs follows in checker_08.rs
`resolve_external_module_with_context` (the same `is_empty_object_type` guard around the same call). No deviation
from Go, and nothing tsrs-specific reads this path. The published pin is unchanged.

Locally the three new upstream fixtures (`patternAmbientModuleResolvedEmptyModule`, `patternAmbientModuleResolvedScript`,
`patternAmbientModuleResolvedScriptWithoutPaths`; all `@noTypesAndSymbols`, so error baselines only) pass in Go
history and fast mode; without the change two of them fail (the script cases lose their TS2306 and type the import
from the `*.svelte` pattern module instead). The 27 fixtures with a TS2306 baseline or a pattern ambient module
declaration, and the 436 compiler and conformance cases whose names match ambient, attribute, rootDirs, path
mapping, module resolution or wildcard, pass every baseline kind they have in both modes; all 88 regressions,
`tsrs_checker` integration tests and warnings-denied Clippy on `tsrs_checker` pass. The gate should show each
history's error and `.js` lists gain exactly the three new fixtures (they are `@noEmit`, so the `.js` comparison
expects no output; `.types` and `.symbols` skip them) and lose nothing. Gate: `c11-49e698302`; results in the batch 1 gate table at the end of this file.

### 12. `1f82f368b6` — Only pre-size the printer buffer when printing a whole file

Upstream `1f82f368b668585fd94bc0fd4512d90c438c2bbb` (#64972) makes `Printer.Write` reserve writer capacity for the
source file's full text length only when the node being printed is that source file itself. Before, every call that
passed a source file for context (`Printer.Emit` of a single type or parameter node, as signature help, call
hierarchy, completions, quick fixes and the `.types` baseline printer do) reserved the whole file's length for a
short string. Output is unchanged; only allocation size changes. tsrs follows in printer_3.rs `Printer::write` (the
same `node == source_file.as_node()` identity check before `grow`; `P<Node>` equality is pointer identity, like Go's
`==`). No deviation from Go. The published pin is unchanged.

No upstream fixture or baseline changes. Locally the 270 compiler and conformance cases whose names match
`sourceMapValidation`, `declarationEmitDestructuring`, `commentsClass` or `templateString` pass every baseline kind
they have (errors, types, symbols, JS/declarations, source maps) in both Go history and fast mode; the `tsrs_printer`
integration tests pass; 166 of the 167 Go fourslash signature help and call hierarchy groups pass (the
other is skipped by the harness); warnings-denied Clippy on `tsrs_printer` is clean. The gate should show no
pass-list change in either history. Gate: `c12-1f82f368b`; results in the batch 1 gate table at the end of this file.

### 13. `ab8f714008` — Report implicit any errors in function type binding patterns during checking

Upstream `ab8f7140088efc49f8bea22f00f43ae87b885b20` (#64856) makes checking report TS7031 ("Binding element 'x'
implicitly has an 'any' type") for a renamed binding element in a function type's parameter (`({ a: boolean }) =>
void`), where `checkVariableLikeDeclaration` records the TS2842 renaming and returns early. Before, that early return
skipped resolving the element's type, so whether TS7031 appeared depended on whether something else (declaration
emit, a type argument check, an editor query) asked for it later; now the early return first calls
`getTypeOfSymbol(getSymbolOfDeclaration(node))`, as the end of the function does for every other declaration. tsrs
follows in checker_03.rs `check_variable_like_declaration` (the same call before the same `return`). No deviation from
Go. The published pin is unchanged.

Locally the two new upstream fixtures (`noFlakyDiagnosticsBindingPatternInFunctionType1`, a class extending a base
with a function type argument, and `noFlakyDiagnosticsBindingPatternInFunctionType2`, the JSDoc `@extends` form in a
checked JS file; both with `@declaration`) and the three `parametersSyntaxErrorNoCrash` fixtures whose error baselines
gain TS7031 pass every baseline kind they have in Go history and fast mode; without the change all five fail their
error baselines in both modes. The 515 compiler and conformance cases whose names match binding pattern, binding
element, destructuring, implicit any or function type pass every baseline kind they have in both modes; all 88
regressions, `tsrs_checker` integration tests and warnings-denied Clippy on `tsrs_checker` pass. The gate should show
each history's error, `.types`, `.symbols` and `.js` lists gain exactly the two new fixtures and lose nothing (the
`parametersSyntaxErrorNoCrash` cases keep passing against their updated baselines). Gate: `c13-ab8f71400`; results in
the batch 1 gate table at the end of this file.

### 14. `4163ca172f` — Fix auto-import not offering unsaved exports after auto-imports were computed

Upstream `4163ca172fdbd8190f57099cdd54d5bdd3eabedd` (#64960) fixes auto-imports missing the exports of a file that
changed after the auto-import registry was first built: when one snapshot update changed two files of the same
project bucket (here a closed importer and a newly opened, unsaved exporter), only the first was recorded, so the
bucket re-indexed that file alone and never saw the other's new exports. In `markBucketsDirty`, a bucket now leaves
the set of buckets still tracking individual dirty files once it has multiple files dirty; the inverted condition
removed it after its first dirty file instead. tsrs follows in `tsrs_ls` registry.rs `mark_buckets_dirty` (the same
three conditions, node_modules by path, node_modules by realpath, and project buckets). No deviation from Go. The
published pin is unchanged.

Go's new `TestUnsavedExportAfterAutoImportsComputed` is ported to a new
`crates/tsrs_project/tests/integration/autoimport_registry_test.rs` (`tsrs_ls` cannot depend on the project
session, so this first ported `registry_test.go` test lives with the session tests), with its `autoImportStats` and
`singleBucket` helpers. It needs Go's `Session.GetCurrentLanguageServiceWithAutoImports`, which an earlier
unused-code sweep had removed from session.rs; it is restored as Go has it. Without the source change the test fails
(the project bucket keeps 0 exports for its 2 files); with it, it passes. Locally the `tsrs_project` (158),
`tsrs_ls` auto-import (10) and `tsrs_lsp` (72) integration tests pass; of the 442 Go Fourslash groups matching
auto-import, import fix, completions import, organize imports and add missing import, 354 pass, 79 skip and 9 fail,
the 9 being content-mapper groups (all 55 content-mapper groups fail on this Mac, hover and rename included, so not
this change); warnings-denied Clippy on `tsrs_ls` and `tsrs_project` and the source lint are clean. The gate should
show no conformance pass-list change (no fixture or baseline changes upstream), one more workspace test, and an
unchanged Fourslash pass list. Gate: `c14-4163ca172`; results in the batch 1 gate table at the end of this file.

### 15. `34285337bd` — Optimized insertion-ordered symbol tables

Upstream `34285337bd4cdb9df4d382400381b8105ee455b2` (#64979) makes every iteration over a symbol table deterministic:
Go's `SymbolTable` changes from a `map[string]*Symbol` (random iteration order) to a `*SymbolMap` that iterates in
insertion order, like Strada's `Map`. It keeps the entries in one slice, searches up to 16 entries linearly and indexes
larger tables by hash, stores no key, and stores a key that differs from its symbol's name through a proxy symbol
with the new flag `SymbolFlagsNameProxy` (`1 << 30`, sharing `GlobalLookup`'s bit; the SDK's `SymbolFlags` enum gains
`NameProxy`). `Set` of an existing key keeps its position, `Delete` shifts the later entries, and a table must not
change while it is iterated. The call sites move to `Get`/`Set`/`Lookup`/`Len`/`All`/`Values`/`Clone`;
`getNamedMembers` now collects the members in table order and moves the container's own members to the front before
sorting both parts, `GetIndexInfosOfIndexSymbol` stops sorting the sibling symbols, and `reportNonExportedMember`
loops over the exports instead of `findInMap`. Seventeen new compiler fixtures (`noFlaky*Order`,
`exportStarSkipsNamedDefaultExport`, `namespaceMembersResolutionOrderExportStar`,
`declarationEmitExternalModuleContainerIndexDeclarationOrder`) and three `--generateTrace` tsc scenarios pin
diagnostics, declaration emit, types and type ids that used to vary from run to run.

tsrs's `SymbolTable` (crates/tsrs_ast symbol.rs) has been insertion-ordered with the same representation for a while
(entries in insertion order, linear search up to `SYMBOL_TABLE_LINEAR_MAX` = 16, a hash index past it, no stored key,
a name proxy for a renamed key, `set` keeping the position, `delete` shifting), and every converted call site already
iterated it in insertion order. Its iteration takes a snapshot, which differs from Go only for a table changed while it
is iterated, which Go now forbids. So the representation is unchanged; tsrs follows the observable and call-site
changes: `symbolflags.rs` is regenerated with `NameProxy` and name proxies now carry it (`Symbol::new_name_proxy`;
the table still recognizes a proxy by its entry bit), `get_named_members` (checker_11.rs) is restructured as Go's,
`get_index_infos_of_index_symbol_exported` (exports.rs, used by hover) no longer sorts the siblings, and a stale
"random order" comment in `report_non_exported_member` is gone. `npm/tsrs` is synced to the commit (the two
`symbolFlags` enum files); no patch changed. The three single-threaded fixtures (`namespaceMembersResolutionOrderExportStar`,
`noFlakyDiagnosticsNamespaceMembersResolutionOrder` and its `ReexportedTypes` variant, all `@singleThreaded`) exposed
an older difference: Go's single-threaded work group runs queued tasks last first (`singleThreadedWorkGroup.pop`), so
a single-threaded `Program.Emit` transforms the files in reverse program order, which decides which module's
circular `module.exports` type the emit resolver resolves first; tsrs emitted in program order, so the post-emit program
typed the cycle differently and lost a TS2339. `emit_each_file_with_map_data` (program_emit.rs) now emits in reverse
order when single-threaded (both the checker-pool and the external-pool paths), keeping results in file order as Go's
emitter list does; the parallel path is unchanged. (Single-threaded `get_declaration_diagnostics` still visits the
files in program order where Go's work group goes last first; no fixture depends on it.) The published pin is unchanged.

Locally the 17 new fixtures pass every baseline kind they have (errors, `.types`, `.symbols`, `.js`) in Go history
and fast mode; before the emit order change the three single-threaded ones failed their error, `.types`, `.symbols`
and `.js` baselines in both modes. The full compiler and conformance suites with all baselines pass with no failures
in both modes (13,729 passes each, after rerunning four timeouts of a loaded laptop with a longer limit); all 88
regressions, the `tsrs_ast`, `tsrs_checker`, `tsrs_compiler`, `tsrs_incremental` and `tsrs_execute` integration tests,
the full Go Fourslash suite at this commit (4,157 pass, 409 skip, as at entry 14), `sync-upstream.mjs --check`, the
source lint and warnings-denied Clippy on `tsrs_ast`, `tsrs_checker` and `tsrs_compiler` pass. The three new
`--generateTrace` scenarios were not run locally: tsrs does not port tracing, so they fail like the existing
`generateTrace` scenarios. The gate should show each history's error, `.types`, `.symbols` and `.js` lists gain the 17
new fixtures and lose nothing, tsctests at 553 scenarios with the 3 new ones failing (pass list unchanged), unchanged
Fourslash pass list, and a passing Node API stage. Gate: `c15-34285337b`; results in the batch 1 gate table at the end of this file.

### 16. `1b3e3f465d` — Fix crash in formatter on comment lookalikes in JSX closing tags

Upstream `1b3e3f465d7d860e60974b2961b3d32c2c98a889` (#64644) stops the formatter from crashing on a JSX closing tag
or fragment whose `</` is followed by `*` (`<a>{x}</* */a>`, `<></* */>`): the parser scans `</` as one
`LessThanSlashToken`, but the formatting scanner scanned `<` and then a `/* */` comment, so its token ran past the
child's end and an assertion failed ("Token end is child end"). The formatting scanner gains a scan action that, inside
a `JsxClosingElement` or `JsxClosingFragment`, rescans a `<` token as a JSX token. tsrs follows in `tsrs_ls`
format/scanner.rs (`should_rescan_less_than_slash_token`, `ScanAction::RescanLessThanSlashToken`, the new branch in
`read_token_info` after the JSX attribute value check, and the new `get_next_token` arm, which rescans with
`re_scan_jsx_token(false)` only when the token is `<`); the file's Go line references after the insertion are
renumbered. No deviation from Go. The published pin is unchanged.

Upstream adds five Go Fourslash tests and no compiler fixtures or baselines. Locally, run at this commit, all five pass
(`TestFormatJsxClosingTagFollowedByAsterisk`, its `AfterExpression` and `AfterText` variants, and the guard tests
`TestFormatNestedJSDocNullableType` and `TestFormatTypeArgumentStartingWithLessThan`); without the change the three
JSX ones fail with the same "Token end is child end" panic and the two guards pass. The 256 Go Fourslash tests
matching format, JSX, TSX or indent give 248 pass and 8 skip; the 81 `tsrs_ls` integration tests, the source lint and
warnings-denied Clippy on `tsrs_ls` pass. The gate should show no conformance pass-list change, unchanged workspace
tests, and the Fourslash pass list gaining exactly the five new tests and losing nothing. Gate: `c16-1b3e3f465`;
results in the batch 1 gate table at the end of this file.

### 17. `df33c6a9de` — Qualify merged namespace references in import-equals emit

Upstream `df33c6a9de84fcbf53541b43f945e943006d83d9` (#64976) fixes the JavaScript emitted for an `import X = M.C`
alias inside a namespace when `M` is declared in another block of the same merged namespace: the reference was emitted
as written (`var A = M.C;`), which fails at run time because `M` is only a local of the other block's function, and is
now qualified with the container (`var A = N.M.C;`, `N.D = N.M.C;`, and `Inner.M.C` for a dotted `namespace
Outer.Inner`). The fix is in `visitImportEqualsDeclaration`: after building the expression from the entity name, it
visits it, through `visitExpressionIdentifier` for a bare identifier and the transformer's visitor for a qualified name
(whose leftmost identifier then goes through `visitIdentifier`). tsrs follows it line for line in
`visit_import_equals_declaration` (crates/tsrs_transformers tstransforms/runtimesyntax.rs). No deviation from Go. The
published pin is unchanged.

Upstream adds one conformance fixture, `importAliasMergedNamespace`, with `.js`, `.symbols` and `.types` baselines.
Locally it passes errors, `.types`, `.symbols` and `.js` in Go history and fast mode; without the change its `.js`
baseline fails. The 213 compiler and conformance fixtures that contain an entity-name `import X = A.B` pass every
baseline they have in both modes, and warnings-denied Clippy on `tsrs_transformers`, its tests and the source lint
pass. The gate should show each history's error, `.types`, `.symbols` and `.js` pass lists gain
`importAliasMergedNamespace` and lose nothing, with no other stage changing. Gate: `c17-df33c6a9d`; results in the
batch 1 gate table at the end of this file.

### 18. `46b80be4dc` — Update localization files

Upstream `46b80be4dc34f10d0c8c086edaaa4f1efb86a241` (#64826) is an automated translation handback for the 13 diagnostic
locales: each catalog gains translations for eight English messages that had none (TS5116 "Network path '{0}' is not
supported", the content mapper messages TS18118-TS18123, and TS18124 from entry 02), and `ru-RU` also rewords seven
existing translations (mostly the quoting of `resolution-mode`, `moduleResolution` and their values). Each
`<locale>.generated.json` and its runtime `<locale>.json.gz` change. tsrs keeps these files only as validated data (the
compiler ignores `--locale` and does not load them), and has no generator for them: like the earlier localization ports,
it copies all 26 files from upstream byte for byte (`git hash-object` matches upstream's blob for each), so
`crates/tsrs_diagnostics/loc/` again equals upstream's `tsc/internal/diagnostics/loc/`.
`tools/gen-diagnostics/README.md` and the `--locale` row of `docs/COMPATIBILITY.md` now name this commit as the
catalogs' source. No Rust code changes; no deviation from Go. The published pin is unchanged.

Locally, `tools/gen-check.sh --write` regenerates every generated file with no change outside the copied catalogs, and
its locale check validates all 13 pairs (canonical formatting, placeholders matching the 2,230 Rust diagnostics, and
each archive's payload equal to its catalog's active entries); the importer unit tests and the `tsrs_diagnostics`
integration tests pass. No compiler input, fixture or baseline changes, so the gate should show identical pass lists in
both histories and an unchanged generated-code stage. Gate: `c18-46b80be4d`; results in the batch 1 gate table at the
end of this file.

### 19. `b6a965883b` — Skip non-public members when resolving reverse-mapped types

Upstream `b6a965883b8e357d89b4574c134b4f971bb70253` (#64594) stops a reverse-mapped type from copying the source's
private and protected properties: `keyof` never produces them, but `resolveReverseMappedTypeMembers` copied every
property, so the inferred type exposed them as public, and asserting such a value back to its class failed (for
`getAccount() as Account` with `declare function getAccount<T extends object = object>(): Readonly<Account & T>`, TS2352
"Property 'secret' is private in type 'Account' but not in type 'Readonly<Account & { secret: number; ... }>'"). The
loop over the source's properties now skips any whose declaration modifier flags include a non-public accessibility
modifier. tsrs follows it in `resolve_reverse_mapped_type_members` (crates/tsrs_checker inference.rs), with the same
`get_declaration_modifier_flags_from_symbol` check placed before the limited-constraint filter, as in Go. The property
list still comes from `get_properties_of_type`, so the lazy member layouts from entry 09 are unaffected. No deviation
from Go. The published pin is unchanged.

Upstream adds one compiler fixture, `reverseMappedTypePrivateMembers` (no errors, with `.symbols` and `.types`
baselines). Locally it passes errors, `.types`, `.symbols` and `.js` in Go history and in fast mode; without the change
its errors baseline fails with the TS2352 above. The 171 compiler and conformance fixtures matching reverse-mapped,
mapped-type, isomorphic, homomorphic or readonly pass every baseline they have in both modes (3 or 4 skips, as before),
and the `tsrs_checker` integration tests, warnings-denied Clippy on `tsrs_checker` and the source lint pass. The gate
should show each history's error, `.types` and `.symbols` pass lists gain `reverseMappedTypePrivateMembers` and lose
nothing, with no other stage changing. Gate: `c19-b6a965883`; results in the batch 1 gate table at the end of this file.

### 20. `615d415931` — Count intersection property names with a plain map and slice

Upstream `615d415931e3d5ab1865862d572235a2e236a70e` (#64876) changes only how `somePropertyReducesToNever` counts the
property names of an intersection's constituents, with no change in output: the pooled `temporaryPropertyCounts`
becomes a slice of (name, count) entries in first-occurrence order plus a map from name to entry index instead of an
`OrderedMap[string, int]`, and since names are unique within a constituent, the first constituent's names are
appended without a lookup. Names, counts and the order in which combined properties are created stay the same.
tsrs's pooled `NameCounts` (checker_11.rs) already had that shape (entries in first-occurrence order behind an
open-addressed index, an earlier tsrs performance change), so its representation stays; `count_lists` now adds the
first list's names without looking for an existing entry, as Go does, and the comments name Go's new type. In fast
mode, where `some_property_reduces_to_never` looks up one lazy mapped constituent by name instead of listing it
(#64526, notes/lazy-members.md), the first list counted is the first constituent not skipped, whose names are just as
unique, and the skipped constituent's lookups still only raise the counts of names already added. Go's
`TestTemporaryPropertyCounts` follows the new API; its tsrs counterpart
(crates/tsrs_checker/tests/integration/checker_11_property_counts_tests.rs) now gives each list unique names, as the
new contract requires (its nested case had used one list with a repeated name), and a new case checks that 200
first-list names keep their order and are counted again through other symbols with equal names. No deviation from
Go. The published pin is unchanged.

Locally the 690 compiler and conformance cases whose names match intersection, discriminant, never, private, mapped,
reduc or keyof pass every baseline kind they have in Go history and fast mode (`intersectionConstructorReductionCrash`
needs about 175 s in a debug build and passed on a rerun with a longer limit); all 88 regressions, the `tsrs_checker`
integration tests, warnings-denied Clippy on `tsrs_checker` and the source lint pass. Upstream adds and changes no
fixtures or baselines, so the gate should show no pass-list change in either history. Gate: `c20-615d41593`; results
in the batch 1 gate table at the end of this file.

### 21. `97aedd3b75` — Speed up union subset checks by scanning sorted constituents

Upstream `97aedd3b75e8e18a3cf2786ffbdb2e6c88aea23f` (#64964) makes `isTypeSubsetOfUnion` faster with no change in
output: a source union with more constituents than the target is rejected at once; otherwise, since union
constituents are sorted by `CompareTypes`, each source constituent is looked for only after the previous one's
position, by identity (`slices.Index`) unless a few source types are looked for in a large target, where a binary
search with `CompareTypes` is cheaper. tsrs already did exactly this (an earlier tsrs performance change with the same
size test, cost estimate and comments), but kept the identity scan in a separate tsrs-only helper,
`checker_13::is_sorted_subset`. `is_type_subset_of_union` (crates/tsrs_checker relater_2.rs) now has the scan inline
as Go writes it, with Go's comment on that loop, and the helper, which had no other caller, is removed. No behavior
change and no deviation from Go; notes/perf-iterator-regressions.md found the loop and iterator forms of this search
measure the same. The published pin is unchanged.

Locally the 829 compiler and conformance cases whose names match union, narrow, control flow, discriminant, type guard,
subset or enum pass every baseline kind they have in Go history and fast mode; all 88 regressions, the `tsrs_checker`
integration tests, warnings-denied Clippy on `tsrs_checker` and the source lint pass. Upstream adds and changes no
fixtures or baselines, so the gate should show no pass-list change in either history. Gate: `c21-97aedd3b7`; results
in the batch 1 gate table at the end of this file.

### 22. `4a4b24d5dc` — Run code generation on build

Upstream `4a4b24d5dc96d148641ec6a39c4f5bbf023cbb2f` (#64400) changes only its build tooling: `hereby build` and the API
and package builds now run the incremental `generate` task first, each generator exports its `outputs` for that task
graph, up-to-date generators stop printing status lines, the LSP model fetch gets a cached `ensureModel` wrapper, the
AST generators' schema can be re-read within one process (`reloadSchema`), and `CONTRIBUTING.md` describes the new
workflow. No generator's emitted text changes, and the commit touches no Go source, fixture, baseline, `ast.json` or
generated file: its only changes under `tsc/` and `packages/typescript/` are in the unicode-table generator script
(`tsc/internal/stringutil/_scripts/generate-unicode-data.mts`, an `outputs` export and one log line) and two log lines
in `packages/typescript/scripts/generateSync.ts`. tsrs's own stringutil generator reads neither (it downloads the same
pinned Unicode package), `npm/sdk/sync-upstream.mjs` does not copy `scripts/`, and the Go files that
`tools/port/generated.mjs` reads are unchanged.

tsrs mirrors two touched files. `tools/gen-ast/schema.ts`, the verbatim copy of upstream's
`tools/scripts/tsc/schema.ts` through which `gen-ast.ts` and the API codec generator read `ast.json`, now builds `api`
with upstream's `readSchema` and exports `reloadSchema`; it still differs from upstream only in how it finds the
checkout root. The SDK copy is re-synced to this commit: none of its 194 copied files change, only the commit recorded
in `npm/tsrs/UPSTREAM.json`, so later SDK checks, which compare `packages/typescript` from the recorded commit, do not
trip on `generateSync.ts`. The LSP model fetcher port (`tools/gen-lsproto/fetchModel.mts`) keeps fetching by hand
into committed files and has no use for `ensureModel`; the codec generator's ports of the `generate-encoder.ts`
classification functions follow code upstream did not change; `Herebyfile.mjs`, `tools/scripts/gen/` and upstream's
tool tests have no tsrs counterpart. No Rust code changes; no deviation from Go. The published pin is unchanged.

Locally `tools/gen-check.sh --write` reran all eight generators with no change to any generated file,
`sync-upstream.mjs --check --source-commit` matches all 194 files, and `tools/check-scripts.mjs` and the source lint
pass. No compiler input changes, so the gate should show identical pass lists in both histories, an unchanged
generated-code stage and, with `--node-api`, a passing SDK copy check and unchanged Node API results. Gate:
`c22-4a4b24d5d`; results in the batch 1 gate table at the end of this file.

### 23. `c58faddd97` — Add `createFileSystemFromSnapshot(oldSnapshot, extraFSLayer)`

Upstream `c58faddd97051725bb27ee5e22da2d4cc3e0ec15` (#64679) lets an API client build a snapshot from another active
snapshot's request filesystem without resending it: a new `snapshot` request-filesystem kind names the source
snapshot and may carry a nested layer or full filesystem, and the SDK gains `createFileSystemFromSnapshot`, so
`Snapshot.update` can apply one snapshot's files to another while keeping the receiving snapshot's projects and
incremental state. In Go, `createRequestFileSystem` validates the descriptor, retains the source, reapplies its request
entries over the target with the new `requestfilesystem.Rebase`, then applies the nested filesystem.
`addRebaseFileChanges` reports what changed relative to the target snapshot's cached and editor view: files whose
text differs, removed paths (including target descendants under a matching tombstone), changed listings and
symlinks, and, for a full source, every target entry it drops plus a full invalidation. Removed paths now keep the
client's spelling (`fallbackPath`) for those deletions.

tsrs follows without deviation: `tsrs_api` `requestfs.rs` (`Kind::Snapshot`, the `snapshot` and nested `fileSystem`
members of `RequestParams`, `replaces_file_system`, `rebase`, `add_rebase_file_changes`, `Node::fallback_path`),
`snapshots.rs` (`create_request_file_system`; both snapshot handlers pass the base snapshot's view) and
`predecode.rs` (decode-time type checks of the two new members, the nested filesystem checked like the outer one).
As in Go, the kind stays a string, so an unknown kind is rejected after the snapshot checks rather than while
decoding, and `createRequestFileSystem`'s own client errors carry Go's doubled `api: client error:` prefix. A
snapshot filesystem whose source has no request filesystem yields the session filesystem, which tsrs represents,
like a request without `fileSystem`, by the host filesystem it already passes for callback attribution. `tsrs_project`
gains Go's `Snapshot.FileSystem()` accessor for the tests. The SDK copy is re-synced (`fs.ts`, both `api.ts`,
`proto.generated.ts` and three test files); no SDK patch is affected, and `proto.go` changes only in a comment. The
published pin is unchanged.

Ported tests (20): the three new rebase change-summary tests of `filechanges_test.go` and `rebase_test.go`'s
`TestRebaseDoesNotMutateInputs` (it compares what each input answers before and after, instead of Go's struct
comparison) in a new `requestfs_rebase_test.rs`; all five tests of the new `session_snapshot_filesystem_test.go` and
all eight of `session_snapshot_filesystem_changes_test.go` in two new modules over an LSP-attached session; the new
`TestSnapshotFileSystemRejectsUnpreparedAutoImports` and the extended
`TestSnapshotCreatesProgramsAndPreparesAutoImportsInOneClone` in `session_completion_test.rs`; and the extended
`TestSnapshotFileSystemLayersPreserveIncrementalState` in `requestfs_test.rs`. The last three were not ported before;
the last omits Go's check that the restored snapshot has no filesystem override, which every tsrs API snapshot has
because of that attribution filesystem (its program checks cover the behavior). Go's `refCount == 1` checks become a
release that must unregister the snapshot. Disabling the rebase change summary fails eight of the new tests. Locally
the `tsrs_api` integration binary passes 137 of 137, warnings-denied Clippy on `tsrs_api` and `tsrs_project` and the
source lint pass, `tools/gen-check.sh --write` changes nothing, `sync-upstream.mjs --check` matches all 194 files,
and against tsrs the upstream `sync/api.test.ts` and `async/api.test.ts` pass 741 of 741 (with the new
snapshot-filesystem tests) and `sync/api-generators.test.ts` 44 of 44. No compiler input changes, so the gate should
show identical pass lists in both histories, 20 more workspace tests and, with `--node-api`, a passing SDK copy check
and the new Node API tests passing. Gate: `c23-c58faddd9`; results in the batch 1 gate table at the end of this file.

### 24. `f25ef1c35d` — Restore the behavior of `getImmediateAliasedSymbol`

Upstream `f25ef1c35dc2d88bc8d22075e3c084c3173471a5` (#64867) makes `getImmediateAliasedSymbol` for a namespace import
(`import * as X from "./mod"`) or a namespace re-export (`export * as X from "./mod"`) return the module's own symbol,
or the alias its `export =` names, as TypeScript 5's checker did. Before, it returned what `resolveESModuleSymbol`
derives for value use: the transitively resolved `export =` target or, for a module with a `default` export, a cloned
module symbol with a synthetic default. So the API's `getImmediateAliasedSymbol` did not return the module symbol, and
the language service's import tracker (find all references, rename) started one alias too far along.
`getTargetOfAliasDeclaration`, `getTargetOfNamespaceImport`, `getTargetOfNamespaceExport` and `resolveESModuleSymbol`
gain a `dontRecursivelyResolve` parameter. `getImmediateAliasedSymbol` passes true, which makes `resolveESModuleSymbol`
stop after `resolveExternalModuleSymbol`; every other caller passes false, so alias resolution, `getTypeOfAlias`,
external module members and quick info's module expansion are unchanged.

tsrs follows without deviation: `get_immediate_aliased_symbol` (crates/tsrs_checker checker_02.rs),
`get_target_of_namespace_import`, `get_target_of_namespace_export` and `get_external_module_member` (checker_07.rs),
`resolve_es_module_symbol`, `get_target_of_alias_declaration` and `resolve_alias` (checker_08.rs), `get_type_of_alias`
(checker_09.rs) and `expand_module_decl` (nodebuilder_hover.rs). The two tsrs lint rules that walk alias chains with
it (`consistent-type-exports`, `no-deprecated`) now see the same immediate targets that tsgolint gets from the Go
checker. The SDK copy is re-synced (`test/sync/api.test.ts`, `test/async/api.test.ts`); no SDK patch is affected. The
published pin is unchanged.

Upstream adds five Node API tests to each of the sync and async suites (module symbol identity for both declaration
forms with a default and with a named class export, and the `export =` alias of a namespace import) and changes no
compiler fixtures or baselines. Locally, against tsrs, the upstream `sync/api.test.ts` and `async/api.test.ts` pass 751
of 751; with `get_immediate_aliased_symbol` passing false, two of the five new sync tests fail (the namespace import of
a default-exported class, and the `export =` alias). The 329 compiler and conformance cases whose names match
namespace import or export, export assignment or equals, esModuleInterop, synthetic default, import star or deprecat
pass every baseline kind they have in Go history and fast mode; the 72 Go fourslash tests that combine namespace
imports, `export * as` or `export =` with references, rename, highlights, definition or quick info pass (4 more are
skipped upstream); all 88 regressions, the `tsrs_checker`, `tsrs_api` (137), `tsrs_lint` (139, with the imported rule
baselines) and `tsrs_ls` import integration tests, warnings-denied Clippy on `tsrs_checker`, `sync-upstream.mjs
--check` and the source lint pass. The gate should show no pass-list change in either history, an unchanged fourslash
pass list with `--fourslash`, and with `--node-api` a passing SDK copy check and the ten new Node API tests passing.
Gate: `c24-f25ef1c35`; results in the batch 1 gate table at the end of this file.

### 25. `050fb369ee` — Fix the broken `augmentExportEquals2` test fixture

Upstream `050fb369ee1f65acb3230edccacb9543df7bfccf` (#64748) removes a duplicated `// @filename: file3.ts` line from
the compiler fixture `augmentExportEquals2.ts`. The duplicate gave the harness two files named `file3.ts`, so the old
baselines recorded no errors, no symbols or types, and an empty `file3.js`. With it gone the fixture checks
what it was written for: a new `.errors.txt` expects TS2671 on `declare module "./file1"` (the module resolves to a
function, a non-module entity) and TS2503 on `x.A` in `file3.ts`, and the `.js`, `.symbols` and `.types` baselines
now cover all three files. No Go source changes: the commit touches only that fixture and its four baselines, and
upstream's `packages/typescript/` tree (`668cc62e67ef`) is identical before and after, so the SDK copy stays recorded
at the preceding commit.

This is an evidence-only entry: tsrs already produces the new baselines, and no tsrs file names the fixture. Locally,
with `ts-ref` at this commit, `compiler/augmentExportEquals2` passes its errors, `.types`, `.symbols` and `.js`
baselines in Go history (`TSRS_FAST=0`) and in fast mode (`TSRS_FAST=1`, `TS_TEST_PROGRAM_SINGLE_THREADED=false`),
with source maps skipped as the fixture emits none; all twelve `augmentExportEquals*` cases pass every baseline kind
they have in both histories. Run against the pre-change fixture and baselines (through `TSRS_TESTDATA`), tsrs also
passed every kind in both histories, reproducing the harness's handling of the duplicate file name, so the case
passes before and after and no pass list should change. No Rust, test or generated code changes, so this commit gets
no gate of its own; the next gated commit's conformance runs cover the new baselines. The published pin is
unchanged.

### 26. `cc8253043e` — Add a regression test for narrowing `NoInfer` union constituents of non-generic aliases

Upstream `cc8253043e2f032464a1a21fadf7560a58f8a83b` (#64969) adds the compiler fixture `narrowingNoInfer2.ts` with
its `.symbols` and `.types` baselines (no errors expected). It checks that a discriminant test narrows a union whose
members come from `NoInfer<A | B> | C` in a non-generic type alias, both used directly and through a property of a
generic interface (`Box<string>`): `u.kind === "a"` must narrow `u` to `{ kind: "a"; a: number; }`, so `u.a` is
`number`. No Go source changes: the commit touches only the fixture and its two baselines, and upstream's
`packages/typescript/` tree is identical before and after, so the SDK copy stays recorded at the preceding commit.

This is an evidence-only entry: tsrs already produces the new baselines, because `get_no_infer_type` (checker_13.rs)
follows Go's `getNoInferType` and returns a non-generic argument unchanged, so the alias is an ordinary union. No tsrs
file names the fixture. Locally, with `ts-ref` at this commit, `compiler/narrowingNoInfer2` passes its errors,
`.types`, `.symbols` and `.js` baselines in Go history (`TSRS_FAST=0`) and in fast mode (`TSRS_FAST=1`,
`TS_TEST_PROGRAM_SINGLE_THREADED=false`), with source maps skipped as the fixture emits none; all four `noInfer`
cases pass every baseline kind they have in both histories. The fixture is new, so the next gated commit should show
`compiler/narrowingNoInfer2` as a gained pass in both histories (suite, `.types`, `.symbols` and `.js` lists) and no
losses. No Rust, test or generated code changes, so this commit gets no gate of its own; the next gated commit's
conformance runs cover the new baselines. The published pin is unchanged.

### 27. `25f823dc19` — Add a default PGO profile for the compiler

Upstream `25f823dc198a00744b458a7bc6984359f0dd7cac` (#64986) adds `tsc/cmd/tsc/default.pgo`, a 1.2 MB gzipped pprof
CPU profile of tsgo compiling the microsoft/typescript-benchmarking scenarios. Go's default `-pgo=auto` applies it to
every build of the `cmd/tsc` main package (profile-guided inlining and devirtualization), so tsgo builds get faster
with no change in behavior. The same commit sets `TMPDIR` to the runner's temp directory for the test and benchmark
steps of upstream's `.github/workflows/ci.yml`. No Go source, fixture, baseline or `packages/typescript/` file
changes, so the SDK copy stays recorded at its earlier commit.

This is an evidence-only entry. A Go profile cannot apply to Rust: tsrs release builds have their own PGO (rustc
`-Cprofile-generate`/`-Cprofile-use` trained by `.github/scripts/pgo-train.sh`, then BOLT on Linux; notes/perf-pgo.md),
and upstream's CI workflow is not ported. The profile does change what tsrs builds from `ts-ref` in one place: from
this commit on, every `go build ./cmd/tsc` is a PGO build. That covers the Go oracle of the gate's `--node-api` stage,
`tools/node-api/setup.sh`, the reference binary in CONTRIBUTING.md, the repo-conformance and DefinitelyTyped
workflows, and the server that `crates/tsrs_api_codec/gen/oracle.mjs` records. With `ts-ref` at this commit,
`go build -n ./cmd/tsc` passes `-pgoprofile` to all 196 compile steps (none with `-pgo=off`). PGO changes only
optimization decisions, so these oracles produce the same output; their speed, build time and executable hash change.
Nothing else built from `ts-ref` uses the profile, because `-pgo=auto` reads only a `default.pgo` in the main package's
own directory: `go test -n` shows no `-pgoprofile` for the gate's tsc/tsbuild/watch scenario dump
(`go test ./internal/execute/tsctests/`) or the Go fourslash runner (`go test ./internal/fourslash/tests`), and the
same holds for the `go test ./internal/api` probe and the oracle commands in their own `cmd/` directories (printer,
AST, lsproto, codecprobe). No recorded oracle data changes: the codec goldens' manifest was recorded at upstream
`2f9fd09a104e`, before this commit, and its executable `sha256` is provenance only (no test reads it); a re-record at
or after this commit would get a different hash and the same goldens. Timings of tsrs against a tsgo built from
`ts-ref` at or after this commit compare against a PGO-optimized tsgo, so they are not directly comparable with
earlier ones. The published pin (`3e9236361fa9`, whose tree has no `default.pgo`) is unchanged.

No Rust, test or generated code changes, so no pass list can change and this commit gets no gate of its own.

### 28. `bdec15a7b3` — Fix a signature help hang caused by a loop in `findPrecedingMatchingToken`

Upstream `bdec15a7b3a4a82a076f93344fb6011d6ba309c3` (#65006) stops signature help from hanging on unbalanced input
such as `<()(` with the cursor at the end. `findPrecedingMatchingToken`'s text fast path took the last matching open
token anywhere in the file; when that token came after the close token being matched (the second `(` after `)`), the
type-argument scan that signature help and completions share (`getPossibleTypeArgumentsInfo`) jumped forward to it
and then stepped back onto the same `)`, forever. Both `strings.LastIndex` searches now look only at the text before
the close token's position. Upstream adds the Go fourslash test `TestSignatureHelpUnclosedTypeArgumentHang`, which
expects no signature help at the end of `<()(`. No `packages/typescript/` file changes, so the SDK copy stays
recorded at its earlier commit.

tsrs follows in utilities.rs `find_preceding_matching_token`: both `rfind` calls search
`&source_file.text()[..token.pos()]` instead of the whole text. The slice is safe for a `str`, because a token's full
start is the previous token's end and so a character boundary. No deviation from Go. The published pin is unchanged.

Locally, with `ts-ref` at this commit and the Go fourslash runner extracting it (the Cargo pin pointed at this commit
in the worktree only for the run, as the gate does), the new `TestSignatureHelpUnclosedTypeArgumentHang` hits the
runner's two-minute per-test timeout with the server built before the change and passes in 0.03 s with it. The 267
Go fourslash groups matching `SignatureHelp`, `TypeArg`, `Generic` or `LessThan` pass (255) or are skipped upstream
(12), as do the 1,052 matching `Completion` or `Jsx` (940 pass, 112 skipped); the 81 `tsrs_ls` integration tests,
warnings-denied Clippy on `tsrs_ls` and the source lint pass. No compiler input changes, so the gate should show no
conformance pass-list change in either history; with `--fourslash` it should gain exactly
`TestSignatureHelpUnclosedTypeArgumentHang` and lose nothing. Gate: `c28-bdec15a7b`; results in the batch 1 gate
table at the end of this file.

### 29. `e5ae01b9ef` — Report an error for class declarations in statement position

Upstream `e5ae01b9ef9e5254f04807cb9e9a771a91a04dc9` (#65005) reports TS1156 ("'class' declarations can only be
declared inside a block") for a class declaration that is the direct body of an `if`, `else`, `while`, `do`, `for`,
`for…in`, `for…of` or `with` statement, or of a label inside one, as it already did for `interface`, `type` and
lexical variable declarations (microsoft/TypeScript#22682). The error covers TypeScript and JavaScript files and sits
on the class name; class declarations in blocks, `case` clauses, namespaces and functions, and class expressions, are
unaffected. `checkClassDeclaration` gains the same `containerAllowsBlockScopedVariable(node.Parent)` grammar check
that `checkInterfaceDeclaration` has. tsrs follows in checker_02.rs `check_class_declaration` (the same check, after
the missing-name check and before `check_class_like_declaration`, reusing grammarchecks.rs
`container_allows_block_scoped_variable`). No deviation from Go. The published pin is unchanged.

Locally the new upstream fixture `classDeclarationInStatementPosition` (`a.ts` with seven statement positions, a
labeled one and the allowed forms, plus `b.js`) passes its error, `.types`, `.symbols` and `.js` baselines in Go
history and fast mode; without the change its error baseline fails (all nine TS1156 errors missing). The 2,149
compiler and conformance cases whose names match class, statement, label or decorator, which include every upstream
fixture with a class after `)`, `else`, `do` or a label, pass every baseline kind they have in both modes; all 88
regressions, `tsrs_checker` integration tests, warnings-denied Clippy on `tsrs_checker` and the source lint pass. No
other upstream baseline changes, so the gate should show each history's error, `.types`, `.symbols` and `.js` lists
gain exactly `compiler/classDeclarationInStatementPosition` and lose nothing. Gate: `c29-e5ae01b9e`; results in the
batch 1 gate table at the end of this file.

### 30. `2567eb9173` — Clarify the error when a content mapper extension ends in a built-in extension

Upstream `2567eb91732a262b9321abb2985f481df32a0c03` (#64921) rewords TS18066, reported when a `contentMappers` entry
registers an extension that is or ends in a built-in one (`.ts`, `.component.ts`, `.TS`), from "Content mapper file
extension '{0}' is a built-in extension and cannot be registered by a content mapper." to "Content mapper file extension
'{0}' cannot be registered because it ends in a built-in extension."; the code, category and when it is reported are
unchanged. Because the message key changes, the old translations no longer apply: upstream leaves the 13 locale
handbacks as they are and regenerates their runtime `.json.gz` archives without the stale entry. tsrs regenerates
`crates/tsrs_diagnostics/src/generated.rs` with `tools/gen-check.sh --write` (the constant becomes
`CONTENT_MAPPER_FILE_EXTENSION_0_CANNOT_BE_REGISTERED_BECAUSE_IT_ENDS_IN_A_BUILT_IN_EXTENSION`), renames its use in
tsconfigparsing.rs `parse_json_config_file_content_worker` and in the three ported Go test cases of
`tsconfigparsing_test.rs` (`test_content_mappers_validation` and both host case-sensitivity cases), and copies the 13
archives byte for byte from upstream (`git hash-object` matches each upstream blob; the handbacks already did).
`tools/gen-diagnostics/README.md` and the `--locale` row of `docs/COMPATIBILITY.md` now name this commit as the
archives' source. Go's fourth renamed site, `TestContentMapperCompoundExtensionValidation`, has no Rust counterpart
(`test_content_mapper_output_extension_validation` covers `.component.ts` by code). No deviation from Go. The published
pin is unchanged.

Locally, `tools/gen-check.sh --write` changes only `generated.rs` once the archives are copied (before that its locale
check fails on the stale archives, as it should), and it validates the 13 locale pairs against 2,230 Rust diagnostics; the
`tsrs_tsoptions` content mapper integration tests (18), the `tsrs_diagnostics` tests, warnings-denied Clippy on both
crates and the source lint pass. No upstream fixture or baseline contains TS18066, so the gate should show identical
pass lists in both histories, the same tsc/tsbuild/watch scenario passes and a clean generated-code stage. Gate:
`c30-2567eb917`; results in the batch 1 gate table at the end of this file.

### 31. `b7cac4f951` — Bump pinned GitHub Actions in the CodeQL and Scorecard workflows

Upstream `b7cac4f9512e771ef8cee6692c3582f546607a81` (#64858), a Dependabot update, changes only two CI workflows:
`.github/workflows/codeql.yml` moves its `github/codeql-action/init` and `analyze` pins from 4.38.3 to 4.39.1, and
`.github/workflows/scorecard.yml` moves `ossf/scorecard-action` from 2.4.4 to 2.5.0 and its
`github/codeql-action/upload-sarif` pin to 4.39.1. tsrs has no CodeQL or OpenSSF Scorecard workflow, and none of its
workflows (active or `.bak`) references either action, so there is no matching pin to follow (the previous catch-up's
entry 78 updated only the pins tsrs shares with upstream); this is an evidence-only entry. No tsrs tool reads
upstream's `.github/` tree. The upstream `tsc/` tree (`40fb9fc24c35`) and `packages/typescript/` tree
(`668cc62e67ef`) are identical before and after the commit and nothing outside `.github/workflows/` changes, so no
compiler, SDK, fixture or generated input changes: the result of gate `c30-2567eb917` applies unchanged and this commit
gets no gate of its own. The published pin is unchanged.

### 32. `96cbb3af6c` — Keep the `JSON.parse` reviver optional in es2026

Upstream `96cbb3af6c84ad1ca27c15e13556634b3e33502d` (#65012) makes the `reviver` parameter of the `JSON.parse`
overload that `lib.es2026.json.d.ts` adds (the one whose reviver receives a `context` with the source text) optional,
like the es5 overload. Before, that overload was the last one, so `Parameters<typeof JSON.parse>` required a reviver:
spreading those parameters, calling through `JSON.parse.call`, `apply` or `bind` with only the text, and passing a
reviver that may be `undefined` all reported TS2554, TS2345 or TS2769. tsrs follows with `tools/gen-check.sh
--write`, which copies the upstream lib byte for byte into `crates/tsrs_vfs/libs/lib.es2026.json.d.ts` (the only file
it changed; the libs are embedded with `include_str!`, so no registry or Rust code changes). No deviation from Go. The
published pin is unchanged.

Locally, the extended upstream fixture `jsonParseWithSource` (`--lib es2025,es2026.json`, which adds the calls above
plus `JSON.parse(text)`, an explicit `undefined` reviver and a conditional reviver) passes its error, `.types` and
`.symbols` baselines in Go history and fast mode; with the old lib it fails all three (eight errors, including the
TS2554, TS2345 and TS2769 above). The 13 compiler and conformance cases that use `JSON.parse`, `JSON.rawJSON` or the
other es2026 libs pass every baseline kind they have in both modes, and the `tsrs_vfs` bundled-lib integration tests
and warnings-denied Clippy on `tsrs_vfs` pass. The fixture already passed before this commit in its shorter form, and
no other upstream baseline changes, so the gate should show identical pass lists in both histories and a clean
generated-code stage. Gate: `c32-96cbb3af6`; results in the batch 1 gate table at the end of this file.

### 33. `b59ba46580` — Reuse the token lookup visitor across AST descent

Upstream `b59ba46580a54ae0762c1f7a2d4288968fe63c58` (#64928) makes `getTokenAtPosition` (behind `GetTokenAtPosition`,
`GetTouchingToken` and `GetTouchingPropertyName`, which most editor queries start from) build its node visitor once per
call instead of once for every level it descends, with no change in output. `VisitEachChildAndJSDoc` keeps its
signature and now wraps a new unexported `visitEachChildAndJSDoc` that takes a ready visitor; the descent loop calls
that with the visitor it built before the loop. Upstream also adds `BenchmarkGetTokenAtPositionNested`, a lookup of the
identifier inside 24 nested calls. tsrs follows in `crates/tsrs_astnav/src/tokens.rs`: `get_token_at_position_worker`
builds the visitor with `get_node_visitor` before its loop and calls the new private
`visit_each_child_and_jsdoc_worker(node, source_file, &mut NodeVisitor)`, which `visit_each_child_and_jsdoc` now wraps.
Go's two functions differ only in capitalization, so the unexported one takes the `_worker` suffix, as
`get_token_at_position_worker` already does for Go's `getTokenAtPosition` in the same file. Each level no longer
allocates a visitor (the visitor, its default node factory's two counters and four callback closures, seven small
allocations). The visitor holds no state between visits, so results are the same. Go's benchmark is not ported: tsrs
has no home for Go's package benchmarks (as in entry 06). The other `visit_each_child_and_jsdoc` callers are unchanged,
as in Go. No deviation from Go. The published pin is unchanged.

Locally the 11 `tsrs_ls` astnav integration tests pass, including the per-position comparisons of `GetTokenAtPosition`,
`GetTouchingPropertyName`, `FindPrecedingToken` and `FindNextToken` against Go's reference JSON baselines and, with
`TSRS_TYPESCRIPT_JS` set to the TypeScript 6.0.3 in `ts-ref`, against the JS implementation; so do all 81 `tsrs_ls`
integration tests, the 43 `tsrs_api` checker integration tests (which find nodes with `get_touching_property_name`),
warnings-denied Clippy on `tsrs_astnav` and the source lint. Of the 1,030 Go fourslash groups matching `QuickInfo`,
`SignatureHelp`, `GoToDefinition`, `FindAllRef`, `Rename` or `DocumentHighlight` (run from the pinned beta's tests), 964
pass, 64 are skipped upstream and two fail: `TestQuickInfoOnJsxIntrinsicDeclaredUsingCatchCallIndexSignature` and
`...UsingTemplateLiteralTypeSignatures`, whose tsrs output matches this commit's upstream baselines byte for byte; they
changed with entry 05's index-signature hover details and only differ from the older pinned baselines. The
command-line compiler does not use this lookup, and upstream adds and changes no fixtures or baselines, so the gate
should show no pass-list change in either history and, with `--fourslash`, no fourslash change. Gate:
`c33-b59ba4658`; results in the batch 1 gate table at the end of this file.

### 34. `996ab71760` — Release unused language server projects during idle cleanup

Upstream `996ab71760ec39ab03b989591ad09d291d2758ef` (#64603) makes the language server's idle cleanup, which runs
after 30 seconds without file events, also unload configured projects that no open file needs. Before, a configured
project stayed loaded after its last file closed until another file open swept it, so its program, source files and
extended configs stayed in memory. Now the idle snapshot update (reason `UpdateReasonIdleCleanDiskCache`) calls
`cleanupConfiguredProjects` with an empty retain set right after the API request is handled in `Snapshot.Clone`:
projects that are the default project of an open file (with their references and ancestor configs), and projects or
files opened through the API, stay; every other configured project is deleted, the inferred project roots are
recomputed and the config file registry is cleaned. A project that is reopened before the timer fires keeps its
program. Upstream also updates the comments on the update reason, the idle timer and `cleanupConfiguredProjects`, and
adds three `TestSnapshot` subtests. tsrs follows in `crates/tsrs_project/src/snapshot.rs` `clone_snapshot` (the same
block in the same place, with `Some(&retain)` for Go's pointer to an empty set) and makes
`cleanup_configured_projects` in projectcollectionbuilder.rs `pub(crate)` so the snapshot can call it; the three
comments are updated in session.rs and projectcollectionbuilder.rs. No deviation from Go. The published pin is
unchanged.

The three subtests are ported to `crates/tsrs_project/tests/integration/snapshot_test.rs`:
`idle_cleanup_releases_unused_configured_projects` (closing a file keeps its project, reopening reuses the program, an
idle cleanup unloads the project, its config, cached file and extended `base.json` entry while a retained in-flight
snapshot keeps its parse-cache entries until it is released, and a second cleanup after the last close leaves no
projects, configs, cached files or counted programs), `idle_cleanup_retains_api_projects_and_files` (both the
project-open and file-open API cases) and `idle_cleanup_retains_referenced_projects`. As Go's in-package test does,
they run the idle timer's body directly, so the items they reach are made `pub` (AGENTS.md "Tests"): the session's
`snapshot_update_mu`, `cancel_scheduled_snapshot_update`, `flush_changes` and `update_snapshot` (Go's
`UpdateSnapshot` is exported), five `SnapshotChange` fields, `Snapshot::fs` and `overlays`, `SnapshotFS::cache_files`,
`SnapshotHost::extended_config_cache`, and `OwnerCache::entries` with its entry type. Locally the first test fails
without the port (the project is still loaded) and all three pass with it; all 161 `tsrs_project` integration tests,
warnings-denied Clippy on `tsrs_project`, the source lint and the 29 Go fourslash groups with project state baselines
(rename, find-all-references, implementations, call hierarchy, code lens, declaration maps and the solution-config
file rename) pass. The change fires only after 30 idle seconds, which no compiler fixture uses and no fourslash case
or Node API suite waits for, and upstream changes no fixtures or baselines, so the gate should show identical pass
lists in both histories and, with `--fourslash`, no fourslash change. Gate: `c34-996ab7176`; results in the batch 1
gate table at the end of this file.


### 35. `dd8aad0232` — Lint writes to protected record kind fields

Upstream `dd8aad0232fb7ee3af77b62581d1d5c293b3ea25` (#64791) adds a Go analyzer to `tools/customlint`
(`protectedfield.go`) that rejects writes to struct fields tagged `customlint:"protected"`, and tags the three kind
fields the generated casts trust: `ast.Node.Kind`, `checker.Type.kind` and `checker.TypeMapper.kind`. Their
constructors (`newNode`, `newType`, the eight mapper constructors) mark their one write `//nolint:customlint`. The
only other writes were in tests and in `transformTopLevelDeclaration`, which turned a `JSImportDeclaration` into an
`ImportDeclaration` by cloning it and overwriting `Kind`; it now builds a new `ImportDeclaration` from the same
modifiers, clause, specifier and attributes, copies flags and range, and sets the original node. The output is
unchanged: the pinned 7.1.0-beta Go binary, whose `transform.go` has the old clone code, produces exactly the new
`importTag5` baselines, and so did tsrs before this commit. The fixture gains `@declarationMap` and a JS file whose
`@import` tags (named, with an unused specifier elided, and namespace) take this path, so the replaced declaration's
range now shows in a declaration map. Three Go tests stop setting `Kind` by hand: `TestNodeAccessorsSharedKinds` and
the scanner's `TestIsJSDocTypeExpressionOrChild` and `TestGetTextOfNodeFromJSDocTypePreservesAsteriskType` now build
their nodes with factory constructors instead of assigning `Kind` or writing node struct literals.

tsrs follows in `crates/tsrs_declarations/src/transform_2.rs` `transform_top_level_declaration` with Go's new code
inline (`new_import_declaration`, `set_flags`, `set_loc`, `set_original`). It removes the helper this function used
before, `ast::clone_as_import_declaration` (utilities_3.rs), which made the clone with the target kind because Rust
cannot assign a kind. The lint itself has no Rust counterpart, and Rust already rules out what it guards against. A
node's kind lives in bits of the private `Node::header` word, written only by `NodeHeaderWord::new` from
`node_header` at allocation; the two later writers, `with_parent` and `with_trailing_comma`, change only the parent
bits and bit 63, and there is no kind setter. Go's `Type.kind` is the private, non-`Cell` `Type::data_tag`, set only
by `Type::alloc` (from `Checker::new_type` and the placeholder type) and immutable after, since arena objects are
reached through `&`. A mapper's kind is the tag in the low bits of the private, non-`Cell` `TypeMapper::first`, set
only by the struct literals in mapper.rs's `new_*_type_mapper` constructors (Go's `initInferenceTypeMapper` is
`new_inference_type_mapper`); the mutable `second` word holds payload and the escaped bit only. The two scanner tests
already built their nodes through the factory; the type-expression case now wraps the ordinary type reference, as
Go's does. Go's `TestNodeAccessorsSharedKinds` has no tsrs counterpart (its base-data structs are private), so its
rewrite needs none. No deviation from Go. The published pin is unchanged.

Locally `conformance/importTag5` passes its errors, `.types`, `.symbols`, `.js`, `.js.map` and `.sourcemap.txt`
baselines, and the eight fixtures with a JSDoc `@import` tag and declaration emit pass every baseline kind they have
in Go history (`TSRS_FAST=0`) and fast mode (`TSRS_FAST=1`); the 9 `tsrs_scanner` and 31 `tsrs_ast` integration
tests, warnings-denied Clippy on the three touched crates, rustfmt and the source lint pass. The fixture's `.js.map`
and `.sourcemap.txt` baselines are new, so the gate should show `conformance/importTag5` as a gained pass in the
JS-map and source-map lists of both histories, its other lists unchanged (its changed baselines already pass), and
no losses. Gate: `c35-dd8aad023`; results in the batch 1 gate table at the end of this file.

### 36. `0b0aeb31e4` — Add wasip1 support, enabling CLI, API, browser, sync/async

Upstream `0b0aeb31e416c280bcbef7d7734aa21e7d999cdd` (#64174) builds tsgo for `wasip1`, as a command line and as an
API server (a WebAssembly reactor over an in-memory file system), and reworks the JS API around it. The sync and async
clients now sit on a transport layer (`SyncTransport`, `AsyncTransport`, a `transport` option, new `./sync/transport`
and `./async/transport` exports, and a `./wasm` transport for the reactor); the API loads Node's modules lazily through
`process.getBuiltinModule`, so starting or connecting to a server needs Node 20.16 or later, and `getExePath` takes the
Node modules as an argument. The async client's `close()` now rejects queued requests. When `typeToTypeNode` or
`signatureToSignatureDeclaration` builds no node, a binary-response session now answers with an empty `RawBinary`
(the sync client's `undefined`) instead of `null`, which that client used to decode as a node. Platform-independent
Go changes: `cmd/tsc` calls new seams in `platform.go` (`getCurrentDirectory`, `notifyContext`, `stdioStdin`,
`getNpmInstall`, `getLSPSpawn`), `MessagePackProtocol` becomes `TupleProtocol` over a `TupleTransport` with the framing
in `messagePackTransport`, `StdioServerOptions` gains `FS` and `Tuples` (set only by the reactor), osvfs's realpath maps
its result through `fromOSPath` (the identity off WASI), the compiler test harness caches only library files across
tests, and several Go tests skip on wasip1.

tsrs follows in `tsrs_api` (`CheckerResponse::EncodedNode` holds an `Option`; no node is an empty binary or `null`, as
in Go), `tsrs_cli` (new `platform.rs` with `get_current_directory`, `notify_context`, `get_npm_install` and
`get_lsp_spawn`, used by `lsp.rs` and `api.rs`), `tsrs_vfs` (new `osvfs/ospath.rs` `from_os_path`, called by
`os_fs_realpath`) and `tsrs_testrunner` (`CachedCompilerHost::get_source_file` parses files outside the default library
path and `/.lib` without the cache); `msgpack.rs` comments and the Go frame generator use the new names. The SDK copy is
synced (205 files). Both tsrs patches are rebased: the windows-hide hunks moved, and the async connection-loss patch now
listens for write errors on the server's stdin, because the new `jsonrpc.ts` builds the connection without exposing its
writer (`connloss_repro.mjs`: all five cases settle with the patch; the unpatched client still hangs in two and raises
an unhandled rejection in a third). tsrs's own `lib/getExePath.js` and `lib/platform.js` take the Node modules (the
synced declaration's signature) and the launcher passes them; the package exports `./sync/transport` and
`./async/transport` but not `./wasm`. `sync-upstream.mjs` copies the two new transport tests and removes the
`TS_API_TEST_WASM` hook from the two test utilities; the Node API harness links `packages/typescript-wasip1-wasm`
(the utilities import its wasm URL) and does not run `test/sync/wasm.test.ts`, which tests upstream's WebAssembly build
rather than an `--api` server; the transport round-trip test, the repro scripts and the coverage recorder use the async
`createClient`. Not ported: `platform_wasip1.go`, `wasmapi_wasip1.go`, `api/wasmreactor`, `ospath_wasip1.go`, the
`TupleTransport` seam with `StdioServerOptions.FS`/`Tuples` (only the reactor uses them), `stdioStdin`, the wasip1 test
skips and `runtime.Gosched` in a Go test, `packages/typescript-wasip1-wasm`, the VS Code extension, and the build and CI
tooling. tsrs's WebAssembly build (`crates/tsrs_wasm`, `@tsrs/wasm`) is a separate command-line module that reads files
through host imports and has no API server, so none of upstream's wasip1 code applies to it; `tsrs_execute`'s
`new_system` keeps `osvfs::getwd`, the native `getCurrentDirectory`. The published pin is unchanged.

Locally the new `type_to_type_node_without_a_node` test (binary, JSON and batch responses; it fails without the port)
and the rest of the 138 `tsrs_api` tests, the 38 `tsrs_api_transport` tests including the Node round trip, the 94
`tsrs_vfs` and 12 `tsrs_testrunner` tests, and warnings-denied Clippy on the five touched crates pass; `tsrs_cli` passes
129 of 133 on macOS, the other four failing for macOS reasons unrelated to this change (APFS rejects a lone-surrogate
file name in two tests' setup, and `/var` is a symlink: the two dot-segment tests pass with a resolved `TMPDIR`); the Go
frame generator, rerun at this commit, reproduces `go_frames.json` exactly. `sync-upstream.mjs --check` matches, the SDK
compiles with its declaration checks, its own tests pass from source against tsrs (1,015 of 1,015), and a packed package
passes all 25 consumer smoke steps. The upstream and parity Node API suites give 986 tests with no failures on both tsrs
and the Go server built from this commit (980 pass; the 4 skips are Linux-only parity tests). The full compiler and
conformance suite in Go history fails nothing (13,733 / 13,028 / 13,659 passes; four stress tests that timed out in the
loaded debug run pass alone). The gate should show identical pass lists in both histories, one more workspace test, and
with `--node-api` 10 more Node API tests on both servers (the two `typeToTypeNode` tests and the eight transport tests)
and a matching SDK copy; with `--fourslash` (the language server's entry point changed) an unchanged pass list. Gate:
`c36-0b0aeb31e`; results in the batch 1 gate table at the end of this file.

### Pin move — `typescript@7.1.0-dev.20261030.1`

The batch ends on the published nightly `typescript@7.1.0-dev.20261030.1`, whose `gitHead` is
`0b0aeb31e416c280bcbef7d7734aa21e7d999cdd` (entry 36), and moves the published pin to it, as the beta's
`f0cea148` did. Cargo's `[workspace.metadata.typescript]` (version, commit and nightly), the root and `npm/`
TypeScript dev dependencies, `bench/projects.json`'s `tsgo` and `reference` (no recipe changed) and the release stamp
generated from Cargo (`crates/tsrs_execute/src/release_generated.rs`, by `tools/gen-check.sh --write`) now name it. The
lockfile resolves the nightly with its seven native packages (the beta had 22); their integrities match the npm
registry's, and a frozen install succeeds. The two minimum-release-age exceptions the beta's native packages needed
are removed; the nightly is a month old. The SDK copy was synced at this commit by entry 36: `UPSTREAM.json` already
names it and `sync-upstream.mjs --check` matches its 205 files. `tools/port/generated.mjs --write` changes only the
API inventory header: `proto.go` has the same 177 methods as at the beta, so no method needs classifying. The root
package version stays `7.1.0-beta.tsrs9` (`7.1.0-beta.tsrs8` before this branch was rebased onto the tsrs9 release). Documents that name the current pin follow it (COMPATIBILITY, DEFAULTS,
EMIT, LSP, NODE_API, NODE_API_VALIDATION, the npm README, the codec and checker-lane READMEs and the Node test
comments); release notes, STATUS entries and benchmark records keep the versions they were measured with.

Version string: Go's source default on microsoft/TypeScript main is `7.1.0-dev`; the beta's `7.1.0-beta` lived only on
the release branch. `crates/tsrs_core/src/version.rs` goes back to `7.1.0-dev`, the reverse of the beta's change. The
handcrafted module resolver oracle (`tools/oracle/module/main.go`, built at the pin and rerun on its 18 scenarios)
changes only the four `typesVersions` trace arguments the beta had moved, back to `7.1.0-dev`; resolutions,
diagnostics and every other trace are unchanged, and the 45 `tsrs_module` tests pass. `build-published.mjs` builds a
`noembed` CLI that reports `Version 7.1.0-dev.20261030.1 (tsrs 7.1.0-beta.tsrs8 before the rebase, microsoft/TypeScript@0b0aeb31e416)`,
and `version-check.mjs` passes against the published compiler (tsbuildinfo `version`, `typesVersions` selection,
version and source stamps, library hash).

Benchmark oracle snapshots: `tsrs_determinism snapshot` rewrote all 22 from the published nightly's Go compiler
(`@typescript/typescript-linux-arm64`, on a Linux arm64 machine with the catalog prepared). Every snapshot's
diagnostics and exit status equal the beta's; only the source commit and the reference provenance change. The run
used CI's work directory (`$RUNNER_TEMP/determinism-work`, `/home/runner/work/_temp/determinism-work`) because the
output depends on where the catalog lives: under the checkout (`bench/.work`) storybook's `vite-plus/versions` import
resolves to tsrs's own `node_modules`, so Go reports an extra TS2578 (the beta compiler does the same there), and with
a shorter work path vscode's TS2322 elaboration is truncated later, before the path is normalized to `<work>`.

Node API: the published oracle was installed with `tools/lib/typescript-reference.mjs --install-oracle`, the step
`setup.sh --published-reference` runs once ts-ref is ready. The upstream and parity suites, 986 tests, give 980 passes,
4 skips (Linux-only parity tests) and 2 todos on both the published Go compiler and the nightly-stamped tsrs, with no
failures. Before a harness fix, both servers failed the same two upstream tests ("full file system with lib resolves
the default library", sync and async, added by entry 23): `run-upstream.mjs` linked the binary as `built/local/tsc`,
while a `noembed` server reads its default libraries beside its resolved executable, a directory the test's request
file system does not mount. The harness now copies the server and its libraries into `built/local` when the binary has
libraries beside it, as npm installs them; source-built and default builds, which embed their libraries, are still
linked, so CI's runs are unchanged. No golden changed or was re-recorded. The one soft mismatch on Go is the
buildinfo `version` in `build.soft.json`: the golden keeps the source default `7.1.0-dev` that the source-built
server CI uses reports, while the published package stamps its nightly version. `method-coverage.mjs --require-pass`
against the published Go compiler and the nightly-stamped tsrs passes 1,015 of 1,015 SDK tests on both (968 at the
beta), with responses for 170 of 177 methods on both; `npm/sdk/METHODS.md` is regenerated.

Known Node API differences (decided for this catch-up): a fresh recording of the checker lane's Go probe at the pin
(`regen.sh`, kept out of the tree) equals the committed goldens after the tests' id normalization except for 15 shape
responses. Since upstream `f3a9375b5` (microsoft/TypeScript#64774, source 85 of the 623 log) Go answers 14 wrong-kind
requests with `panic: Invalid type cast`, and a `getSymbolAtPosition` request without `file` with `panic: path must
not be empty`. tsrs keeps its earlier answers, which do not crash it, and the goldens keep them; `docs/NODE_API.md`
lists the 15 requests. The probe also shows the documented Go json/v2 wording change for a malformed `type` parameter;
the flags recording is byte-identical. Nothing else in `f3a9375b5` is unported: it replaces Go's `TypeData` interface
field with a `typeKind` tag and checked casts. The embedded-base casts return the same nil or non-nil results as before
(StructuredType still embeds ConstrainedType), tsrs's tagged `TypeAlloc` header already has the same structure (source
85), and the tracer's `IntrinsicName` check is equivalent. The panic text is the only observable change.

Checked locally on macOS: the dev CLI, test runner and determinism task build; the `noembed` nightly-stamped CLI
builds; `cargo check -p tsrs_wasm -p tsrs_lint --lib --target wasm32-wasip1` with the nightly version stamp passes;
`tools/gen-check.sh` and `generated.mjs --check` report no stale output; `sync-upstream.mjs --check`, the source lint,
the script check and `git diff --check` pass; the `tsrs_core`, `tsrs_execute`, `tsrs_api_transport` (including the
pinned Node client round trip), `tsrs_module` and `tsrs_api` checker tests pass. Not completed: the packed-package
consumer smoke test, because the main package's optional dependency `@tsrs/darwin-arm64@7.1.0-beta.tsrs8` (now `tsrs9`, also published) names an
already published version, so pnpm installs the registry's beta binary instead of the packed one and the test stops at
its first executable check. Gate: `c37-pin-0b0aeb31e`; results below.

Gate `c37-pin-0b0aeb31e` (Linux, the pin at `0b0aeb31e` in both Cargo and ts-ref) passes every stage: both conformance
histories keep 13,733 diagnostic passes with all twelve pass lists equal to entry 36's; regressions, source lint, the
eight generators and Clippy pass; the workspace runs 1,570 tests; Go's tsc, tsbuild and watch scenarios pass 523 of
553 with the same pass list as entry 36 (the 30 failures are the 27 that predate this catch-up and entry 15's three
`--generateTrace` scenarios, which tsrs does not port); Go Fourslash passes 4,163 groups and skips 409, the same list;
the SDK copy matches `0b0aeb31e`; and the Node API suites pass 983 of 986 on both the Go server built at the pin and
tsrs (3 upstream `todo`).

GitHub CI's Fourslash job then failed before running any test: it restores a cached `target/` directory, which still
held `target/go-fourslash/reference` extracted at the old pin, and `tools/go-fourslash/run.mjs` refused to reuse a
directory whose commit stamp differs. It now deletes and re-extracts a checkout that carries its own stamp for another
commit, and still refuses an unstamped directory, so every later pin move works with the cached directory.

### Batch 1 gate table

Entries 10-36 were ported while the previous entry's gate ran, so their notes point here. Each gate builds the
commit with the `ci` profile on Linux, runs the full conformance suite in Go history and fast mode with ts-ref at the
entry's upstream commit, and compares all twelve pass lists with the previous passing gate; then regressions, source
lint, generated code, Clippy, workspace tests and Go's tsc/tsbuild/watch scenarios, plus Fourslash and the Node API
suites where the entry touches them. "Gained" counts entries across the twelve lists (one new fixture is usually 6-8).
Entries without a gate change no Rust, test or generated code; the next gate's suite covers their upstream fixtures.

| Entry | Upstream | Gate | Passes (both histories) | Pass lists | Other stages |
| --- | --- | --- | ---: | --- | --- |
| 09 | `8d9b6da99` | `c09-8d9b6da99` | 13,707 | +56, none lost | workspace 1,544; Fourslash 4,157 |
| 10 | `8a62bbe74` | `c10-8a62bbe74` | 13,707 | unchanged | Fourslash 4,157 |
| 11 | `49e698302` | `c11-49e698302` | 13,710 | +12 | |
| 12 | `1f82f368b` | `c12-1f82f368b` | 13,710 | unchanged | Fourslash 4,157 |
| 13 | `ab8f71400` | `c13-ab8f71400` | 13,712 | +16 | |
| 14 | `4163ca172` | `c14-4163ca172` | 13,712 | unchanged | workspace 1,545; Fourslash 4,157 |
| 15 | `34285337b` | `c15-34285337b` | 13,729 | +136 | scenarios 553 (523 pass); Fourslash 4,157; Node API 947/950 |
| 16 | `1b3e3f465` | `c16-1b3e3f465` | 13,729 | unchanged vs entry 15 | Fourslash 4,162 (+5 new upstream tests) |
| 17 | `df33c6a9d` | `c17-df33c6a9d` | 13,730 | +8 | |
| 18 | `46b80be4d` | `c18-46b80be4d` | 13,730 | unchanged | |
| 19 | `b6a965883` | `c19-b6a965883` | 13,731 | +8 | |
| 20 | `615d41593` | `c20-615d41593` | 13,731 | unchanged | workspace 1,546 |
| 21 | `97aedd3b7` | `c21-97aedd3b7` | 13,731 | unchanged | |
| 22 | `4a4b24d5d` | `c22-4a4b24d5d` | 13,731 | unchanged | Node API 947/950 |
| 23 | `c58faddd9` | `c23-c58faddd9` | 13,731 | unchanged | workspace 1,566; Node API 963/966 |
| 24 | `f25ef1c35` | `c24-f25ef1c35` | 13,731 | unchanged | Fourslash 4,162; Node API 973/976 |
| 25-27 | `050fb369e`, `cc8253043`, `25f823dc1` | none (no code) | | | |
| 28 | `bdec15a7b` | `c28-bdec15a7b-r2` | 13,732 | +8 (entry 26's fixture) | Fourslash 4,163 (+1) |
| 29 | `e5ae01b9e` | `c29-e5ae01b9e` | 13,733 | +16 vs entry 24 | |
| 30 | `2567eb917` | `c30-2567eb917` | 13,733 | unchanged | |
| 31 | `b7cac4f95` | none (no code) | | | |
| 32 | `96cbb3af6` | `c32-96cbb3af6` | 13,733 | unchanged | |
| 33 | `b59ba4658` | `c33-b59ba4658` | 13,733 | unchanged | Fourslash 4,163 |
| 34 | `996ab7176` | `c34-996ab7176` | 13,733 | unchanged | workspace 1,569; Fourslash 4,163 |
| 35 | `dd8aad023` | `c35-dd8aad023` | 13,733 | +4 (`importTag5` map lists) | |
| 36 | `0b0aeb31e` | `c36-0b0aeb31e` | 13,733 | unchanged | workspace 1,570; Fourslash 4,163; Node API 983/986 |
| pin | `0b0aeb31e` | `c37-pin-0b0aeb31e` | 13,733 | unchanged | as above |

Two gates needed a second look, neither for a code problem. Entry 16's first report compared it with entry 18's
lists, because several queued gates started in the wrong order; its only "losses" were entry 17's new fixture, absent
from entry 16's upstream tree, and compared with entry 15 its twelve lists are identical (gates then ran strictly in
order). Entry 28's first run (`c28-bdec15a7b`) passed conformance but its Fourslash stage stopped with "no space left
on device" on the gate machine; `-r2` passed everything after the disk was cleaned.

### Batch 1 catalog check

Release builds of tsrs main before this catch-up (`5ba55790`) and of the pin commit, on one AWS m8g.4xlarge, all 22
benchmark catalog projects (`-p <project> --noEmit --incremental false --pretty false`). Against the published Go
compiler `typescript@7.1.0-dev.20261030.1`, the pin commit prints byte-identical diagnostics and exit codes on all 22
projects, both in default mode and with `--fast`. Symbols in `--extendedDiagnostics` match Go (single-threaded and
with four checkers; nuxt differs by 0.06% with four checkers, as it did before). Types and Instantiations do not:
tsrs reports 0.5-16% fewer types and 0.1-6% fewer instantiations than Go, a gap that already existed before this
batch (main against `7.1.0-beta`: types 0.5-15.8% fewer, instantiations 0.1-8.3% fewer). This batch narrowed the gap
or left it unchanged on every project (vscode types -15.8% -> -12.4%, playwright -8.5% -> -3.7%); the largest
widening is mui-docs with four checkers, -6.48% -> -6.54%.

Main against the pin commit, single-threaded user-space instructions and peak RSS, two alternating runs each:
default mode -5.87% instructions (geometric mean; -10.4% to +1.7%) and -10.27% peak RSS (-0.9% to -23.7%); `--fast`
-3.54% instructions (-9.1% to +2.0%) and -1.07% peak RSS (-4.8% to +2.9%). Nearly all of it comes from entry 09:
measured alone (entry 08 against entry 09) it gave -5.56% / -10.12% in default mode and -3.50% / -1.08% with
`--fast`. Projects that got worse: Compiler-Unions +1.7% instructions in default mode and +1.3% with `--fast`;
with `--fast`, date-fns +2.0% instructions and +2.9% peak RSS, and peak RSS +2.8% on mikro-orm, +2.5% on
formbricks-web, +1.0% on t3code-server and nuxt. Nothing got more than 3% slower. Wall time, single-threaded: -3.5%
on lobehub, -4.2% on sentry and -4.0% on vscode in default mode; -2.7%, -2.7% and -2.3% with `--fast`.

## Batch 2: `7.1.0-dev.20261030.1` → `7.1.0-dev.20261103.1`

### 37. `c13270d5fc` — Add extra tests for various uncovered parts of the code

Upstream `c13270d5fc85c9e9546aa9e3befd4974ededf39b` (#64907) adds 14 compiler fixtures with their reference baselines
(53 files, 16 test variants), written to cover checker and emitter paths no earlier test reached: ambient `const`
initializers that reference non-enum members (TS1254), `await` operands whose contextual type unwraps `Awaited<T>`,
`0n` as definitely falsy, `extends` of a `null`-valued identifier with and without `strict`, identical signatures that
differ only in a type predicate, a missing `__metadata` helper under `importHelpers`, JS expando `unique symbol`
declaration emit, `module.exports` self-reference circularity, `never` index signatures not reported as duplicates,
missing properties on thenables, nullish and logical-or right operands with binding patterns, spread arguments with a
single generic signature, static properties used before initialization around static blocks (both
`useDefineForClassFields` values), and `unique symbol` property names reached through a re-export. No Go source
changes, and upstream's `packages/typescript/` tree is identical before and after, so the SDK copy stays recorded at
the preceding commit.

This is an evidence-only entry: tsrs already produces every new baseline, and no tsrs file names any of the fixtures.
Locally, with `ts-ref` at this commit, all 16 variants (`ambientConstInitializerNonEnumReference`,
`awaitOperandContextualTypeUnwrapsAwaited`, `bigintZeroIsDefinitelyFalsy`, `classExtendsNullValuedIdentifier`
(`strict=true`, `strict=false`), `identicalSignaturesWithTypePredicates`, `importHelpersMissingMetadataHelper`,
`jsExpandoUniqueSymbolDeclarationEmit`, `moduleExportsSelfReferenceCircularity`, `neverIndexSignatureNotDuplicate`,
`nonexistentPropertyOnThenable`, `nullishAndLogicalOrRightOperandWithBindingPattern`,
`spreadArgumentWithSingleGenericSignature`, `staticPropertyUsedBeforeInitializationWithStaticBlocks`
(`usedefineforclassfields=true`, `usedefineforclassfields=false`) and `uniqueSymbolPropertyNameFromReexportedModule`)
pass their errors, `.types`, `.symbols` and `.js` baselines in Go history and in fast mode (`TSRS_FAST=1`,
`TS_TEST_PROGRAM_SINGLE_THREADED=false`, `TSRS_HISTORY=canonical`); `ambientConstInitializerNonEnumReference` has only
a declaration file and so no `.js` output, and source maps are skipped as none of the fixtures emits them. The
fixtures are new, so the next gated commit should show them as gained passes in both histories (16 each in the suite,
`.types` and `.symbols` lists and 15 in the `.js` lists, 126 entries in all) and no losses. No Rust, test or generated
code changes, so this commit gets no gate of its own; the next gated commit's conformance runs cover the new
baselines. The published pin is unchanged.

### 38. `cb5f346256` — Size new arena chunks from the previous chunk's capacity

Upstream `cb5f3462563e8441f6903259773177b8da4b6b46` (#65031) changes how Go's generic `core.Arena[T]` sizes its next
chunk: `nextArenaSize` now starts from `cap(a.data)`, the full chunk's capacity (which `slices.Grow` may round up past
the requested size), instead of `len(a.data)`, the number of values used. `New` grows only when the chunk is full
(`len == cap`), so it behaves the same; the change is in `NewSlice` (and `NewSlice1` and `Clone`, which call it). When a
slice does not fit in a partly used chunk, the next chunk is now twice the old chunk's capacity rather than twice its
used length (still capped at 256 values and about 512 bytes). The same capacity-based size also decides when a slice is
too large for a chunk and gets an allocation of its own. Only Go's memory behavior changes: no output, fixture,
baseline or `packages/typescript/` file changes, so the SDK copy stays recorded at its earlier commit.

This is an evidence-only entry: tsrs has no counterpart of `core.Arena[T]`. Go's typed per-kind arenas (AST nodes,
binder symbols and flow nodes, checker types and signatures, parser node slices, printer state, source map mappings)
are `P::new` and `alloc_slice` allocations in tsrs's per-thread bump arena (`tsrs_core::arena`). That arena sizes
chunks in bytes, and already from capacity rather than use: `Arena::alloc_layout_slow` makes a thread arena's next
chunk twice the current chunk's size (`end - start`, capped at 64 MiB with compressed pointers), grows a region by a
quarter of its total `capacity` (at least 4 KiB), and gives a request larger than that a chunk sized to fit. There is
no value-counted chunk or length-based size to switch, and Go's 256-value/512-byte per-type limit, which bounds what
an interior pointer keeps alive for Go's garbage collector, has no Rust counterpart; the previous catch-up recorded
the same for the change that introduced that limit (#64802, entry 95 of notes/typescript-623-ports.md). Copying the
rule literally would mean adding typed per-type arenas to tsrs, a design change rather than a port. With `ts-ref` at
this commit, upstream's three arena tests (`go test ./internal/core -run Arena`) pass. No Rust, test or generated code
changes, so the release binaries are unchanged and this commit gets no gate of its own. The published pin is
unchanged.

### 39. `3ed3a7d933` — Share complete union and intersection property cache entries

Upstream `3ed3a7d93320764f6bfe11d6e689d14cb73c8493` (#64789) stops copying complete (non-partial) properties from the
non-augmented union/intersection property cache into the augmented one: an augmented lookup that misses its own cache
reads a complete entry from the non-augmented cache instead, and neither cache is allocated before something is stored
in it.

This is an evidence-only entry: the port landed on `main` before this batch, through
https://github.com/oxc-project/tsrs/pull/1229, ahead of the pin move. `get_union_or_intersection_property`
(`checker_11.rs`) is the port of the new Go function in every mode, and the old lazy-member switch for it
(`TSRS_LAZY_PROP_CACHE`, candidate L6 of [mem-lazy.md](mem-lazy.md)) and its two counters are gone. Entry 1 of
[typescript-post-beta-speedups.md](typescript-post-beta-speedups.md) has the details and its catalog measurements. No
Rust, test or generated code changes here, so this commit gets no gate of its own. The published pin is unchanged.

### 40. `c7d9c73e94` — Speed up short-lived checker caches

Upstream `c7d9c73e94a2341320e9a1b281e85df4bdab152d` (#64871) makes two short-lived checker caches cheaper to clear and
key, with no change in output. The per-mapper instantiation caches (`activeTypeMappersCaches`) and inference's
`visited` table become a new `clearableMap[V]` (clearablemap.go): an open-addressed table keyed by `CacheHashKey`
whose entries carry a generation number, so `clear` only bumps the generation instead of taking time proportional to
the capacity, as clearing a Go map does. `instantiateTypeWithAlias` builds a key only when the mapper is already
active (a newly pushed mapper's cache is empty and the result is not stored), through the new
`getActiveMapperCacheKey`, which uses the bare type id (`Lo` = id, `Hi` = 0) when there is no alias and the hashed
type-plus-alias key otherwise; `invokeOnce` packs its source and target ids, priority, contravariance and bivariance
into a `CacheHashKey` instead of an `InferenceKey` struct. The same instantiations, cache hits and inference visits
happen in the same order, so diagnostics and the Types, Instantiations and Symbols counts are unchanged; no fixture,
baseline or `packages/typescript/` file changes, so the SDK copy stays recorded at its earlier commit.

tsrs already did the parts of this that matter in Rust, and keeps its own table types. `instantiate_type_with_alias_worker`
(checker_11.rs) already built no key and made no lookup for a mapper it pushes (notes/perf-t3code-instantiation.md);
it now has Go's shape (a key declared before the `index` test, filled only for an active mapper, the store chosen by
`index`) and Go's comment, and `active_mapper_cache_key` becomes `get_active_mapper_cache_key` with Go's comment and
Go's alias-free key layout (high word zero instead of a tsrs constant). Two deviations, both invisible in output. The
alias-free low word is the id times an odd constant rather than the bare id, because `PackedMap` hashes a
`CacheHashKey` by its low word as it is, while Go's `clearableMap.slot` does that multiply when it picks a slot; the
multiply is a bijection, so two ids still never share a key. And the caches stay `PackedMap`s (pooled after pop) and
`visited` stays an `FxHashMap` keyed by tsrs's `InferenceKey`, which already hashes the same two packed words Go now
builds, rather than adding a port of `clearableMap`: Go's motive is that clearing a Go map walks every bucket, and tsrs
fixed that cost earlier in both places (notes/cpu-checker.md, items 1 and 4): a hashbrown table clears in constant time
when empty and otherwise rewrites one control byte per bucket, and a pooled table that one large instantiation or
inference grew past four times its last use (and past 64 slots) is dropped or reallocated instead of cleared. Only
comments change in `pop_active_mapper`, `push_active_mapper`, `put_inference_state` and `InferenceKey`'s hash. The
published pin is unchanged.

Locally the 685 compiler and conformance cases whose names match infer, instantiat, mappedType, conditionalType,
genericCall, recursiveType or typeAlias and the 1,275 matching generic, keyof, indexedAccess, varian, contextual,
overload, templateLiteral or circular pass every baseline kind they have in Go history and fast mode; all 88
regressions, the `tsrs_checker` integration tests, warnings-denied Clippy on `tsrs_checker` and the source lint pass.
The counters were compared with `--extendedDiagnostics` between debug builds of the previous commit and this one, on
the benchmark suite's Compiler-Unions solution and a small project of recursive conditional, mapped, template-literal
and builder-chain generics: diagnostics and the Symbols, Types and Instantiations counts are identical single-threaded,
with four checkers, and with `--fast --singleThreaded` (the multi-threaded `--fast` counts vary from run to run with
work stealing in both builds alike). Upstream adds and changes no fixtures or baselines, so the gate should show no
pass-list change in either history. Gate: `g40-c7d9c73e9`; results in the batch 2 gate table at the end of this file.

### 41. `b2cfccf252` — Update localization files

Upstream `b2cfccf25228f86f3affef2c8877a036fb3db95d` (#65050) is an automated translation handback that removes one
obsolete entry from each of the 13 locale catalogs: the translation of TS18066's old English key
(`Content_mapper_file_extension_0_is_a_built_in_extension_and_cannot_be_registered_by_a_content_mapper_18066`), stale
since entry 30 (`2567eb917`, #64921) reworded that message. The runtime `<locale>.json.gz` archives do not change
(entry 30 already regenerated them without the stale entry), so no locale's loaded messages change. tsrs keeps these
files only as validated data (the compiler ignores `--locale` and does not load them) and has no generator for them:
as in entries 18 and 30, it copies the 13 `<locale>.generated.json` handbacks from upstream byte for byte, and all 26
files in `crates/tsrs_diagnostics/loc/` again match upstream's `tsc/internal/diagnostics/loc/` blobs
(`git hash-object`). `tools/gen-diagnostics/README.md` and the `--locale` row of `docs/COMPATIBILITY.md` now name this
commit as the catalogs' source. No Rust code changes; no deviation from Go. The published pin is unchanged.

Locally, `tools/gen-check.sh --write` changes nothing beyond the copied handbacks, and its locale check validates all 13
pairs against the 2,230 Rust diagnostics (before this commit the stale key passed only because the checker skips keys
with no English counterpart); the importer unit tests and the `tsrs_diagnostics` integration tests pass. No compiler
input, fixture or baseline changes, so the gate should show identical pass lists in both histories, the same
tsc/tsbuild/watch scenario passes and a clean generated-code stage. Gate: `g41-b2cfccf25`; results in the batch 2 gate
table at the end of this file.

### 42. `02ae10dee1` — Report overflow when ReadDirectoryChangesW returns zero bytes

Upstream `02ae10dee1a4fddeb718b0d296638fd1cc5f0e0f` (#65027) fixes Go's Windows file watcher (`fswatch/windows.go`).
When `ReadDirectoryChangesW` completes successfully with zero bytes, which Windows does when the changes did not fit
in the buffer and were discarded, `windowsSubscription.processCompletion` used to walk the whole buffer as if it were
full, replaying whatever an earlier read had left in it. It now records `ErrOverflow` on the watch's event list,
notifies the subscriber and keeps the subscription, as it already did for `ERROR_NOTIFY_ENUM_DIR`; a Windows language
server running the builtin watcher therefore logs an overflow (some changes missed) after a burst of changes instead
of reporting stale events. A new Windows-only Go test (`windows_test.go`,
`TestWindowsZeroByteCompletionReportsOverflow`) checks it. Only these two files change; no fixture, baseline or
`packages/typescript/` file changes, so the SDK copy stays recorded at its earlier commit.

This is an evidence-only entry: tsrs has no Windows watcher backend. `windows.go` is one of the files
`crates/tsrs_fswatch` does not port (its `lib.rs`, notes/lsp-robust.md and the known gaps in docs/LSP.md): the
`windows()` watcher in `watcher.rs` is a `PlatformWatcher` with no backend, so on Windows every watch request fails
with `ErrUnavailable` and no `ReadDirectoryChangesW` completion is ever read. There is no `processCompletion` to
change and no home for the Go test, which builds a `windowsSubscription`. The only tsrs code that refers to
windows.go's event handling, the `#[expect(dead_code)]` on `remove_and_get_sequence` in `event.rs` (its only Go caller
is windows.go's `processOne`), is unaffected. What the fix uses, `ErrOverflow`, the event list's `setError` and
`dirWatch.notify`, is already ported for the Unix backends, so a later port of the Windows backend takes this
behavior with the rest of windows.go. With `ts-ref` at this commit, the Go package and its new test compile for
Windows (`GOOS=windows GOARCH=amd64 go test -c ./internal/fswatch`, and `go vet` for the same target); the test cannot
run on this macOS machine. No Rust, test or generated code changes, so there is nothing new to type-check for Windows
(CI's `check-windows` job covers the workspace as before), the release binaries are unchanged, and this commit gets no
gate of its own. The published pin is unchanged.

### 43. `f2c93ea868` — Require SAFETY comments on unsafe operations

Upstream `f2c93ea86827b43ef310a296418909b6d781ee4f` (#65024) adds a Go analyzer to `tools/customlint`
(`unsafesafety.go`, with testdata) that requires a `// SAFETY:` comment, on the line above or trailing, at every
conversion to or from `unsafe.Pointer` and every call to `unsafe.Add`, `Slice`, `SliceData`, `String` or
`StringData`. CI's lint job also starts cross-linting the darwin, freebsd, dragonfly and solaris build-tagged files
from Linux (`GOOS`/`GOARCH` passed to `hereby lint`; the Herebyfile now builds the linter for the host), and
`generate-go-ast.ts` writes a SAFETY comment before each node cast it emits, which adds 1,455 comment lines to
`ast_generated.go`. The other 13 changed files under `tsc/internal` (the two flow-data casts in `ast.go`,
`castTypeMapper`, `castType` and the `As*Type` range casts in `checker/types.go`, the fswatch backends, `nativepath`'s
Windows reparse-point check, and the byte/string conversions in `vfs/internal` and `vfstest`) gain comments only: every
added line under `tsc/internal` is a `//` comment and nothing is removed. No test, fixture, baseline, `ast.json` or
`packages/typescript/` file changes, so nothing behaves differently and the SDK copy stays recorded at its earlier
commit.

This is an evidence-only entry. The analyzer, its testdata (including the comment it adds to the `protectedfield`
fixture), the CI matrix and the Herebyfile are Go repo tooling with no tsrs counterpart, as for entry 35's lint. tsrs's
`tools/gen-ast/gen-ast.ts` is not a port of `generate-go-ast.ts`: it reads only `ast.json` and writes its own SAFETY
comments. The new Go comments justify Go-specific facts (a `Node`, `Type` or `TypeMapper` header embedded at offset
zero, a `uintptr` conversion in an assembly call's arguments keeping its pointee alive, kernel records being aligned
in a byte buffer). tsrs's counterparts are built differently and carry their own SAFETY comments wherever they use
`unsafe`: node and flow-data casts check the node's data tag and go through `payload()`, checker type casts are safe
matches on `TypeData`, `mapper.rs` decodes each mapper's words by tag, inotify reads its records with
`ptr::read_unaligned`, the FSEvents FFI justifies each call, and `read_file` justifies its `from_utf8_unchecked`;
`vfstest`'s `write_file`, the Unix `walk_dir` (`std::fs::read_dir`) and the reparse-point check (`symlink_metadata`)
use no `unsafe`, and the fanotify and Windows watcher backends are not ported (docs/PORTING.md, "What not to port").
tsrs already enforces the rule the analyzer adds: the workspace denies Clippy's `undocumented_unsafe_blocks`,
`missing_safety_doc` and `unnecessary_safety_comment`, and `tools/lint/source.mjs` inventories every `unsafe` site with
its SAFETY text in `tools/lint/unsafe_sites.tsv`. No Rust, test or generated code changes; no deviation from Go.

With `ts-ref` at this commit, the Go 1.27 toolchain's gofmt parses all 14 changed `tsc/internal` files and finds
nothing to reformat, and rerunning `gen-ast.ts` and `gen-flags.ts` (the only generator that reads Go AST sources, from
`kind_generated.go`), then rustfmt, leaves the tree unchanged. Nothing tsrs builds, generates or tests from changes:
the compiler fixtures, baselines and Go tsc/tsbuild/watch scenario tests are untouched, so the release binaries are
unchanged and this commit gets no gate of its own. The published pin is unchanged.

### 44. `0ccce9dcf2` — Reject non-access targets early when matching access references

Upstream `0ccce9dcf276e22de45e75670d76cae04bc620f6` (#65045) adds a fast path to `isMatchingReference` (flow.go), which
narrowing calls for every reference it compares against a flow node. When the source reference is a property or element
access, the function used to compute the source's accessed property name first and only then test whether the target is
an access expression; for an element access keyed by a name (`o[K]`, `o[E.A]`) that computation resolves the name's
symbol and may read its declared or initializer type, all wasted when the target is an identifier, `this`, a variable
declaration or a binding element, for which the function then fell through to `false`. It now returns `false` at once
when the target is not an access expression, then compares the two property names as before (the inner access test
goes, since it is now always true). Results are unchanged: the element-access branch with identifier arguments already
needed an element-access target. No fixture, baseline or `packages/typescript/` file changes, so the SDK copy stays
recorded at its earlier commit.

tsrs makes the same change in `is_matching_reference` (`crates/tsrs_checker/src/flow.rs`): the
`PropertyAccessExpression | ElementAccessExpression` arm returns `false` first when `ast::is_access_expression(target)`
is false, and the source name's `ok` alone guards the target-name lookup, in Go's order. There is no other copy of this
logic (the `contains_matching_reference` helpers call it). No deviation from Go. The published pin is unchanged.

Locally, in Go history and fast mode, the 862 compiler and conformance variants whose names match narrowing,
controlFlow, destructuring, optionalChain, typeGuard, discriminant, dependentDestructur, instanceof, inKeyword, typeof,
truthiness, assertion or nonNull, and the 1,131 (1,083 of them not in the first set) matching elementAccess,
propertyAccess, indexedAccess, computedProperty, enum, uniqueSymbol, privateName, thisType, metaProperty, importMeta,
satisfies, commaOperator, assignmentExpression, inferFromUsage, noUncheckedIndexed or exactOptional pass every baseline
kind they have, with no failure, crash or timeout; all 88 regressions, the `tsrs_checker` integration tests,
warnings-denied Clippy on `tsrs_checker`, rustfmt and the source lint pass. The counters were compared with
`--extendedDiagnostics` between debug builds of the previous commit and this one, on the benchmark suite's
Compiler-Unions solution and a small project of discriminant, `typeof`, truthiness and destructuring narrowing through
property and element accesses keyed by const, enum, unique-symbol and literal names: diagnostics and the Symbols, Types
and Instantiations counts are identical single-threaded, with four checkers, and with `--fast --singleThreaded`.
Upstream adds and changes no fixtures or baselines, so the gate should show no pass-list change in either history.
Gate: `g44-0ccce9dcf`; results in the batch 2 gate table at the end of this file.

### 45. `af1575cf2e` — Compare names before symbols when matching flow references

Upstream `af1575cf2ee95cd87735f7ec83a50141dbe6339d` (#64868) adds a second fast path to `isMatchingReference`
(flow.go). When the source reference is an identifier and the target is a variable declaration or binding element (the
assignment flow node a declaration makes), the function used to resolve the source's symbol, take its export symbol and
load the declaration's symbol for every such declaration narrowing walked past; it now first compares the declaration's
identifier name with the source's text and returns `false` when they differ, since a declaration's symbol is named by
its identifier. The identifier-target test becomes its own `if` with an early return (it could already never fall
through to the declaration test) and any other target returns `false` as before. Results are unchanged. No fixture,
baseline or `packages/typescript/` file changes, so the SDK copy stays recorded at its earlier commit.

tsrs makes the same change in `is_matching_reference` (`crates/tsrs_checker/src/flow.rs`), in Go's order and with
upstream's comment: an identifier target returns the symbol comparison directly, and a variable-declaration or
binding-element target whose name is an identifier returns `false` when `name.as_identifier().text()` differs from
`source.text()`. Both read the identifier's decoded text, as Go's `Text` field does (a compact identifier is made only
when its text is the unescaped source slice; an escaped one stores its decoded text), so `\u0061bc` and `abc` still
match; a private-name source (`#x`) never equals a binding name, the `this`-in-type-query case still returns before this
test, and binding-pattern names skip the name test and fall back to the symbol comparison, all as in Go. No deviation
from Go. The published pin is unchanged.

Locally, in Go history and fast mode, the 717 compiler and conformance variants whose names match narrowing,
controlFlow, destructuring, optionalChain, typeGuard, discriminant, dependentDestructur, instanceof, inKeyword, typeof,
truthiness, assertion, nonNull, forOf, forIn, bindingElement, variableDeclaration, letDeclaration, constDeclaration,
privateName, thisType, metaProperty, importMeta, unknownControlFlow, definiteAssignment, exhaustive or switch, and the
1,898 (1,819 of them not in the first set) matching shadow, export, loop, closure, blockScoped, scope, assignment,
reassign, letConst, capturedLet, capturedVar, unusedLocal, deferred, isolatedDeclarations, asyncFunction, generator,
enum or namespace pass every baseline kind they have, with no failure, crash or timeout; all
88 regressions, the `tsrs_checker` integration tests, warnings-denied Clippy on `tsrs_checker`, rustfmt and the source
lint pass. The counters were compared with `--extendedDiagnostics` between debug builds of the previous commit and this
one, on the benchmark suite's Compiler-Unions solution and a small strict project (TypeScript plus a checked JavaScript
file) narrowing through declarations and destructuring with same-named declarations in nested scopes, exported and
namespace-exported `let`s, catch variables, `var` redeclarations, leading-underscore and non-ASCII names, `#x in`
checks, `typeof this`, and declarations and references spelled with and without Unicode escapes (one deliberately
failing case shows an escaped declaration's initializer still narrows an unescaped reference): diagnostics and the
Symbols, Types and Instantiations counts are identical single-threaded, with four checkers, and with `--fast
--singleThreaded`. Upstream adds and changes no fixtures or baselines, so the gate should show no pass-list change in
either history. Gate: `g45-af1575cf2`; results in the batch 2 gate table at the end of this file.

### 46. `292e4f208f` — Store merged symbols in a paged symbol link store

Upstream `292e4f208fd54c4c520bcee36ca0241140fab901` (#64869) moves the checker's merged-symbol table (`mergedSymbols`,
which maps a symbol to the merged or cloned symbol that replaces it) from a Go map keyed by symbol pointer to a
`symbolLinkStore[*ast.Symbol]`, the paged store that already holds `valueSymbolLinks`: `getMergedSymbol` reads it with
`TryGet` and `recordMergedSymbol` writes through `Get`. Merges resolve as before, so diagnostics and the Types,
Instantiations and Symbols counts are unchanged, and no fixture, baseline or `packages/typescript/` file changes, so
the SDK copy stays recorded at its earlier commit. One side effect is observable in principle: the store keys a symbol
by its id, so a symbol without an id that reaches `getMergedSymbol` now gets one from the checker's reserved 256-id
blocks (at `0x1_0000_0000_0000` and above), where before it stayed unnumbered until something else numbered it. Symbol
ids reach output only through unique-symbol property names, whose digits count toward type-text truncation, and the
last-resort `compareSymbols` tie-break.

tsrs follows with a new `SymbolLinkStore<V>` in `crates/tsrs_checker/src/links.rs`, the symbol counterpart of the
inline `NodeLinkStore` (Go `nodeLinkStore`) that `symbol_node_links` uses for the same 4-byte symbol handle per node:
a checker-local `ast::SymbolIdGenerator` numbers a symbol on `get` and `try_get` alike, as Go's store does, and
reserved and ordinary ids go to two separate dense `InlineIdStore`s (32-id groups behind per-1,024-id block tables), so
the two ranges cannot alias. `merged_symbols` (checker.rs) becomes a `SymbolLinkStore<Cell<Option<P<Symbol>>>>`;
`get_merged_symbol` and `record_merged_symbol` (checker_07.rs) use `try_get` and `get` as Go does; and tsrs's own
`MergedSymbols` (merged_symbols.rs: an `FxHashMap` keyed by symbol handle behind a 65,536-bit miss filter, added as a
speedup) is deleted. Keeping the map would have left symbols unnumbered where Go now numbers them, and so given later
ids different values. A shared-graph fork now reads the frozen seed's table and copies a group on its first write, like
the other symbol and node stores, instead of cloning the whole map. The store reads an untouched slot of an allocated
group as unset rather than absent, which `get_merged_symbol` treats like Go's `*merged == nil`. No deviation from Go.
docs/PERSISTED_FRONTEND.md no longer says Go's table is keyed by pointer. Performance was not measured locally (the
batch's catalog check measures it). The published pin is unchanged.

Locally, two new `links_test.rs` cases check that a lookup gives an unnumbered symbol a reserved id, that recorded
merges come back only for their own symbols (their unrecorded neighbors in the same group read as unset) beside a
symbol numbered with an ordinary id, and, with `shared-graph` on, that a fork reads the seed's merges and keeps its own
writes. In Go history and fast mode, the 961 compiler and conformance variants whose names match merg, augment,
namespace, umd, exportAssign, importEquals, uniqueSymbol, ambientModule, exportStar, exportEquals, reexport, globalThis
or moduleExports, and the 1,820 (1,677 of them not in the first set) matching lateBound, dynamicName,
computedProperty, symbolProperty, jsDeclaration, requireOf, commonjs, typeFromProperty, expando, importType,
typeofImport, declarationEmit, jsdoc, privateName or esSymbol pass every baseline kind they have, with no failure,
crash or timeout; all 88 regressions, the `tsrs_checker` integration tests, the `tsrs_api` merged-symbol checker
methods test, warnings-denied Clippy on `tsrs_checker`, rustfmt and the source lint pass. The counters were compared
with `--extendedDiagnostics` between debug builds of the previous commit and this one, on the benchmark suite's
Compiler-Unions solution and a small strict project (interface, class-namespace, function-namespace and enum merges,
module and global augmentation of a package and of a local module, a UMD global, a CommonJS `export =`, JavaScript
expandos, and an error message truncated after unique-symbol and well-known-symbol keys): diagnostics and the Symbols,
Types and Instantiations counts are identical single-threaded, with four checkers, and with `--fast --singleThreaded`.
Go built at this commit and at its parent prints the same diagnostics as tsrs on that project, and the same output as
each other on all 88 regression projects. Upstream adds and changes no fixtures or baselines, so the gate should show
no pass-list change in either history. Gate: `g46-292e4f208`; results in the batch 2 gate table at the end of this
file.

### 47. `60cab4b37a` — Align inlay hints with trailing tuple arguments

Upstream `60cab4b37a1e2fdb0e41fc2f9c606a60b1965184` (#64410) changes parameter-name inlay hints for calls whose rest
parameter is a tuple with elements after its variable part, and for calls that spread a tuple with optional or variable
elements. An argument after the last spread is matched from the end against the tuple's required trailing elements
(`f(...xs, "end")` against `[...head: string[], tail: string]` labels `"end"` as `tail:`); without a spread, arguments
past the variable part go to the trailing elements (`fn(true, 1, "a", "b", "end")` labels `"end"` as `last:` and `"b"`
gets nothing); and an argument whose position a spread of `[number, number?]` leaves open gets no hint instead of a
wrong one (`foo(...x, 3)` no longer labels `3` as `b:`). An argument without a hint no longer ends the hints for the
rest of the call. Signature help's spread count moves into the new shared helper with unchanged results, and the
checker exports `GetEndElementCount` for the language service.

tsrs follows in `tsrs_ls` inlay_hints.rs (`visit_call_or_new_expression`; `get_parameter_identifier_info_at_position`
takes the argument count, the offset from the end and the uncertain-spread flag) and signaturehelp.rs (new
`get_required_tuple_element_count`, used by `get_spread_element_count` and the inlay hints), and in `tsrs_checker`
exports.rs (`get_end_element_count_exported`, re-exported from lib.rs, with the `_exported` suffix because the crate
already has `get_end_element_count`). Go's `-1` sentinels for the argument count, the last spread index and the offset
from the end are `Option<usize>`. Go's variable element count goes negative when every tuple element is fixed; tsrs
saturates it at zero, which fails the same `> 0` check. As in Go, literal-only hint mode now asks for a spread
argument's type before skipping the argument. inlay_hints.rs's Go line references are renumbered. No deviation from
Go. The checker part is a wrapper that only the language service calls, so diagnostics and the Types, Instantiations
and Symbols counts cannot change. The published pin is unchanged.

Locally, run at this commit through `tools/go-fourslash/run.mjs`, all 69 `TestInlayHints*` groups pass, including
upstream's five new ones (`TestInlayHintsTupleRestTrailing`, `TestInlayHintsOptionalTrailingTupleAfterSpread`,
`TestInlayHintsSingleRestWithSpreadAndSuffix`, `TestInlayHintsOptionalTrailingAfterTupleSpread`,
`TestInlayHintsOptionalParameterAfterTupleSpread`) and the two whose baselines lose the `b:` hint
(`TestInlayHintsRestParameters2`, `TestInlayHintsInteractiveRestParameters2`), and all 128 `TestSignatureHelp*`
groups pass (one more is skipped upstream). The 35 compiler and conformance variants matching variadicTuple,
restTuple, spreadOfTuple, namedTuple, optionalTuple, tupleElement, restParameter, spreadArgument or callWithSpread
pass every baseline kind they have; warnings-denied Clippy on `tsrs_ls` and `tsrs_checker`, rustfmt and the source
lint pass. Upstream adds no compiler fixtures, so the gate should show no conformance pass-list change; its fourslash
stage should gain the five new groups and lose none. Gate: `g47-60cab4b37`; results in the batch 2 gate table at the
end of this file.

### 48. `1f6d8e331c` — Speed up keyword lookup with a perfect hash table in GetIdentifierToken

Upstream `1f6d8e331c4fd3f5f41049c29fb0861595b4aa8c` (#64992) makes keyword lookup faster with no change in output.
`GetIdentifierToken` and `IdentifierToKeywordKind` stop indexing the `textToKeyword` map and call the new
`lookupKeyword`, which checks the length (2 to 11, the old upper bound was 12) and a lowercase ASCII first byte, then
reads one entry of `keywordTable`: a 256-slot perfect hash of `textToKeyword` keyed by `keywordHash` (the length, the
first two bytes and the last byte packed into a word, times `keywordHashMultiplier` = `0x9E6867BF`, top byte), holding
the keyword's text and kind, so a lookup is one hash and one string comparison. The table is built at package init,
which panics on a keyword outside the checked bounds or on a collision. New Go test `TestLookupKeywordMatchesKeywordMap`.

tsrs already looked keywords up through its own perfect hash (scanner.rs, from the earlier parse speedup in
notes/perf-parse.md item 5): a different multiplier and byte layout, and a `u8` index table into the keyword list, so a
hit took a second load. Go's table is at least as fast, so tsrs now uses it as is: scanner.rs drops
`KEYWORD_HASH_MUL`, the index table and `text_to_keyword`, and gains `MIN_KEYWORD_LENGTH`, `MAX_KEYWORD_LENGTH`,
`KeywordEntry`, `KEYWORD_HASH_MULTIPLIER` (Go's value), `KEYWORD_TABLE`, `keyword_hash` and `lookup_keyword` in Go's
order with Go's comments; `get_identifier_token` and utilities.rs `identifier_to_keyword_kind` call `lookup_keyword`.
Two deviations, both invisible in output: the table is built at compile time, so Go's two init-time panics are const
assertions that fail the build (with fixed messages, since a const panic cannot format the keyword), and
`lookup_keyword` is `pub` instead of crate-private because the integration test calls it. A quick microbenchmark of
the two lookups over the identifier-like words of TypeScript's own checker.ts, webpack's types.d.ts and lib.dom.d.ts
(165k words, 34% keywords; optimized build, the two alternating, 20 rounds) gave 4.3 ns per word for tsrs's old
table and 3.8-3.9 ns for Go's (best round), and 3.0 against 2.9-3.0 on checker.ts alone; the same run found the old
and new lookups equal on 173k strings (every corpus word, each keyword with eight near-miss forms, and strings of
length 2 to 13 from every ASCII first byte). The keyword list itself is unchanged and equal to Go's 86 entries. The
published pin is unchanged.

`test_lookup_keyword_matches_keyword_map` in `tsrs_scanner`'s scanner_test.rs ports the Go test: every keyword through
`lookup_keyword` and `get_identifier_token`, Go's five near misses for each (plural, truncated, capitalized, first
letter replaced, `_` prefix) and Go's four non-keywords (empty, one letter, two NUL bytes, `élse`), plus two non-ASCII
near misses for each keyword (a trailing `é`, `é` replacing the first letter). Locally the `tsrs_scanner` integration
tests, warnings-denied Clippy on `tsrs_scanner`, rustfmt and the source lint pass, and the 888 compiler and
conformance variants matching parser and the 59 matching Keyword pass every baseline kind they have. Upstream adds and
changes no fixtures or baselines, so the gate should show no pass-list change in either history. Gate:
`g48-1f6d8e331`; results in the batch 2 gate table at the end of this file.

### 49. `9fa923a844` — Cover protected optional property completion

Upstream `9fa923a8446b2f4b141b2e255802b70e0de41d6c` (#65055, for issue #65053) only extends a Go fourslash test:
`TestCompletionsOverridingProperties1` now runs with `strict` on and gives `Base` a second member,
`protected bar?: number = 1;`, and expects the class member snippet completion inside `Sub` to offer `bar?` with the
insert text `protected bar?: number | undefined;` (filter text `bar`, location-priority sort text) next to the existing
`protected foo: string;`. That is, overriding an optional protected property keeps both the `protected` modifier and
the `?`, with the property's declared type written out. No Go source, compiler fixture, baseline or
`packages/typescript/` file changes, so the SDK copy stays recorded at its earlier commit.

This is an evidence-only entry: the commit changes no Go code, so Go already produced this completion, and tsrs
does too through its ports of Go's `getEntryForMemberCompletion` (crates/tsrs_ls/src/completions_2.rs) and
`missingMemberFixer.createMemberFromSymbol` (crates/tsrs_ls/src/codeactions_missingmemberfixer.rs). No Rust, test or
generated code changes, and the release binaries are unchanged. The published pin is unchanged.

Locally, run at this commit through `tools/go-fourslash/run.mjs` against the tsrs fourslash server built from this
branch (with the reference extracted at `9fa923a84`), `TestCompletionsOverridingProperties1` passes with upstream's
new expectation, as do the 40 nearby class member completion groups (`TestCompletionsOverridingMethod*`,
`TestCompletionsOverridingProperties2`/`3`, `TestCompletionsWithOverride1`/`2`, `TestCompletionsClassMember*`,
`TestCompletionClassMember*`, `TestCompletionEntry*ClassMembers*`, `TestCompletionListClassMembers*`,
`TestClassMemberCompletionKeepsNameFallback`, `TestBasicClassMembers`, `TestBasicClassElementKeywords`): 41 passed,
none failed or skipped. The test group already existed, so the gate's fourslash stage should show no gained or lost
groups, and with no fixture changes no conformance pass-list change either. Gate: `g49-9fa923a84`; results in the
batch 2 gate table at the end of this file.

### 50. `9973e1c8b5` — Parenthesize new-expression callees when needed

Upstream `9973e1c8b56be659acf92d6dde43538866b35d14` (#65060) fixes JavaScript emit that changed meaning when a `new`
expression's callee starts with a call hidden behind syntax the emitter erases: `new (getPlugins() as any).Linker()`
was emitted as `new getPlugins().Linker()`, which runs as `(new getPlugins()).Linker()`, and now becomes
`new (getPlugins().Linker)()`. The same happens when a transform builds such a callee, for example a downleveled
private field read (`new (__classPrivateFieldGet(this, _A_plugins, "f").Linker)()`) or `super[key]` in an async
method at ES2015 (`new (_superIndex(key).Linker)()`). `emitNewExpression` now parenthesizes its callee when the new
`hasUnparenthesizedCallAtStartOfMemberChain` finds a call at the start of the callee's member chain, walking through
partially emitted expressions, property and element accesses, expression-with-type-arguments and tagged template tags,
and stopping at anything that will be parenthesized anyway (precedence below member); before, it checked only for a
callee that is itself a call. Upstream adds the compiler fixtures `newExpressionCalleeParentheses` (ESNext, 14 cases
that need the parentheses and 7 that don't) and `newExpressionCalleeParenthesesDownlevel` (ES2015) with their `.js`,
`.types` and `.symbols` baselines; no existing baseline changes, and nothing under `packages/typescript/` changes, so
the SDK copy stays recorded at the earlier commit.

tsrs follows in crates/tsrs_printer: utilities.rs gains `has_unparenthesized_call_at_start_of_member_chain` after
`is_new_expression_without_arguments`, as in Go, with Go's comments, and printer_2.rs `emit_new_expression` calls it
in place of the old call-kind check. As in Go, the node factory has no parenthesizer rule for `new` callees, so the
printer is the only place this happens and every emit path (plain emit, transform output, declaration emit and the
language service's printing of nodes) shares the change. No deviation from Go; upstream adds no Go unit test. The
published pin is unchanged.

Locally, with `ts-ref` at this commit, both new fixtures pass their errors, `.types`, `.symbols` and `.js` baselines
in Go history (`TSRS_FAST=0`) and in fast mode (`TSRS_FAST=1`, `TS_TEST_PROGRAM_SINGLE_THREADED=false`), with source
maps skipped as they emit none; with the old check put back, both fail `.js` (all 14 `a` cases lose their
parentheses). The 937 compiler and conformance variants whose names match `new`, `paren`, `declarationEmit`,
`privateName`, `taggedTemplate`, `superElementAccess`, `superPropertyAccess` or `asyncMethodWithSuper`, and the 327
variants whose reference `.js` baselines contain `new (`, pass every baseline kind they have in both histories. The
`tsrs_printer` integration tests (including Go's `NewExpression#*` printer cases), warnings-denied Clippy and rustfmt
on `tsrs_printer` and the source lint pass, and 143 of the 159 Go fourslash groups matching
`TestCodeFixMissingTypeAnnotationOnExports`, `TestCodeFixAddMissingNew`, `TestCodeFixClassImplementInterface`,
`TestCodeFixInferFromUsage` and `TestQuickInfoTemplateTag` pass (the other 16 are skipped by the harness, none fail).
The gate should show both fixtures as gained passes in both histories (suite, `.types`, `.symbols` and `.js` lists,
16 entries) and no losses. Gate: `g50-9973e1c8b`; results in the batch 2 gate table at the end of this file.

### 51. `f995d487a1` — Emit the files of each checker in a deterministic order

Upstream `f995d487a1f3d0f07b0d52efd7203c2e59992b9c` (#64922) makes multi-threaded emit deterministic: declaration
emit can create types and resolve symbols, so two files sharing a checker gave output that depended on which one's
task took the checker first. `Program.Emit` now, when it has its own checker pool and is not single-threaded, groups
the files by checker (the new `checkerPool.groupFilesByChecker`) and transforms each group's files in one task, in
reverse program order (the order in which a single-threaded work group runs per-file tasks, so one checker gives the
same output either way), queueing each file's print as a task of its own; single-threaded programs and external pools
still queue one task per file. `emitter.emit` is split into `transform` (the JS and declaration transformers, under
the checker; declaration diagnostics are added here) and `print` (runs the queued `prints` closures, never touches
the checker), and `transformFile` now releases the checker before `printFile`. Upstream adds the compiler fixture
`noFlakyDeclarationEmitSharedCheckerOrder` (`@checkers: 1`, two JS modules whose `module.exports` types reach each
other through `typeof import()` spreads, so whichever is resolved first gets the other's members) and the
`emitPrint` trace events in three `generateTrace` tsc baselines; nothing under `packages/typescript/` changes.

tsrs already split emit the same way (`Emitter::transform` / `Emitter::print` with pending prints, run on the checker
threads and the print worker pool) and already emitted last first when single-threaded (entry 14), but its parallel
path transformed each checker group in program order. `emit_each_file_with_map_data` (program_emit.rs) now passes
both checker-pool paths the files last first, so each group runs in reverse program order as in Go, and maps each
result back to its position in the emit list; `for_each_checker_group_do` already does `groupFilesByChecker`'s
grouping (files keep their order within a group, on the owner that checked them), so no separate function is added.
emitter.rs adds the declaration transform's diagnostics in `emit_declaration_file`, as Go now does, instead of
holding them for `print` (the collection is sorted, so the reported order is the same), and its comments follow Go's.
docs/EMIT.md's checker access and threading text is updated. Tracing is not ported, so the `emitPrint` events are not
either. No deviation from Go. The published pin is unchanged.

Locally, with `ts-ref` at this commit, the new fixture passes its errors, `.types`, `.symbols` and `.js` baselines
(no source maps) in Go history single-threaded and multi-threaded and in fast mode (`TSRS_FAST=1`,
`TS_TEST_PROGRAM_SINGLE_THREADED=false`); before the change it failed `.types`, `.symbols` and `.js` in the two
multi-threaded modes. The 791 compiler and conformance variants matching `declarationEmit`, `noFlaky`,
`jsDeclarations`, `circular`, `moduleExports`, `commonjs`, `exportAssignment` or `reexport` pass every baseline kind
they have in Go history multi-threaded and in fast mode, and the 534 matching `declarationEmit`, `noFlaky`,
`jsDeclarations`, `declarationMaps` or `isolatedDeclarations` in Go history single-threaded. On the fixture's files as
a CLI project with `--declaration`, the CLI matches Go's `tsc` built at this commit at `--singleThreaded` and 1, 2
and 4 checkers, with and without `--noCheck` (before the change, with `--noCheck` it differed from Go at 1, 2 and 4
checkers; without it the CLI's declaration diagnostics pass resolves the types first, so it matched). Fast mode
matches Go at one checker and with `--checkerAssignment go`, and gives the same output at 1, 2 and 4 checkers in
every run; with `--noCheck` and work stealing (4 checkers) its output varies from run to run, as it did before this
change: emit runs on the checker the type-check pass gave a stolen file. The `tsrs_compiler` (41) and
`tsrs_incremental` (21) integration tests, warnings-denied Clippy and rustfmt on `tsrs_compiler` and the source lint
pass. The gate should show `noFlakyDeclarationEmitSharedCheckerOrder` gained in each history's error, `.types`,
`.symbols` and `.js` lists (8 entries) and no losses; the three `generateTrace` tsc scenarios keep failing as before
(tracing is not ported). Gate: `g51-f995d487a`; results in the batch 2 gate table at the end of this file.

### 52. `6161772c13` — Avoid allocating a bool for cached computed names

Upstream `6161772c1370bdd4a82f808e6823bd755eb1870d` (#65067) stops Go's checker from allocating a `bool` on the heap
each time it caches the name of a computed property name: `ComputedNameNodeLinks.hasName` changes from `*bool` (nil
meaning not yet computed) to a `core.Tristate`, and `getEffectivePropertyNameForPropertyNameNode` tests
`IsUnknown()` and returns `IsTrue()` on a hit and stores `BoolToTristate(exists)` on a miss. The same names are cached
and returned, so nothing users see changes; no fixture, baseline or `packages/typescript/` file changes, so the SDK
copy stays recorded at its earlier commit.

tsrs had no allocation to remove: its `has_name` was a `Cell<Option<bool>>`, one byte stored inline in the link
record, with `None` standing for Go's nil. It did mirror Go's old `*bool` shape, though, so it now follows Go's new
one, with docs/PORTING.md's `Tristate` mapping: `ComputedNameNodeLinks.has_name` (types.rs) is a `Cell<Tristate>`
(also one byte, `Unknown` by default, still copied bitwise into a checker fork), and
`get_effective_property_name_for_property_name_node` (checker_09.rs) checks `is_unknown()`, returns `is_true()` and
stores `bool_to_tristate(exists)`. `None`, `Some(false)` and `Some(true)` map one to one onto `Unknown`, `False` and
`True`, so the same lookups happen in the same order and no counter can move. No deviation from Go. The published pin
is unchanged.

Locally the 333 compiler and conformance variants matching computedProperty, ComputedPropertyName, staticProperty,
uniqueSymbol, duplicateProperties, duplicateObjectLiteralProperty or objectLiteralDuplicate (the two callers check
static property name conflicts and duplicate object literal members) pass every baseline kind they have in Go history
and in fast mode (`TSRS_FAST=1`); the `tsrs_checker` integration tests (25), warnings-denied Clippy and rustfmt on
`tsrs_checker` and the source lint pass. Upstream adds and changes no fixtures or baselines, so the gate should show no
pass-list change in either history. Gate: `g52-6161772c1`; results in the batch 2 gate table at the end of this file.

### 53. `6f5304d893` — Avoid exponential base type search in `hasBaseType`

Upstream `6f5304d8936229bfdb4fcddfa41cff400fb741ee` (#64737) gives `hasBaseType` a visited set, so a class or interface
with two or more base types, and an intersection, is searched once. Without it a diamond chain of interfaces reaches
the root through 2^n paths, and the circularity check in `resolveBaseTypesOfInterface` walks all of them.

This is an evidence-only entry: the port landed on `main` before this batch, through
https://github.com/oxc-project/tsrs/pull/1229, ahead of the pin move. `has_base_type` (`checker_10.rs`) takes the
same visited set; `testdata/regressions/shared-interface-base-types` is upstream's test cut to 22 levels with the
pinned Go compiler's output, and the full 40-level file runs in the `tsrs_cli` integration test
`shared_interface_base_types` (`testdata/slow-checks/`). Entry 2 of
[typescript-post-beta-speedups.md](typescript-post-beta-speedups.md) has the details and timings. With `ts-ref` at this
commit the conformance suite gains upstream's `sharedInterfaceBaseTypes` fixture, which passes in both histories. No
Rust, test or generated code changes here. The published pin is unchanged.

### 54. `e4b2d9af2f` — Treat a literal U+FFFD as a real character in regular expression classes

Upstream `e4b2d9af2fe098367dc2101f420835f8c0d3a048` (#65080, issue #65076) stops the regular expression scanner from
taking a literal U+FFFD (the replacement character) in a regex for invalid UTF-8, which made valid ranges such as
`/[￹-<U+FFFD>]/u` report "A character class range must not be bounded by another character class" (TS1516) or,
without a Unicode flag, "Range out of order in character class" (TS1517). Go's `utf8.DecodeRuneInString` returns
`utf8.RuneError`, which is U+FFFD, both for a real U+FFFD (size 3) and for an invalid byte (size 1), and
`scanSourceCharacter` tested only the rune: in non-Unicode mode it consumed the character one byte at a time, in
Unicode mode it skipped it as an empty atom. Both branches now also require size 1; the non-Unicode branch returns
an empty atom at size 0 and the Unicode branch consumes one byte instead of `size`. New Go test
`TestRegExpLiteralReplacementCharacterInClassRange`.

tsrs follows both checks in `scan_source_character` (regexp.rs), with Go's comment. The old non-Unicode branch had a
tsrs-only special case for the first byte of a real U+FFFD (Go returned that byte, which a Rust `str` cannot slice,
so tsrs returned U+FFFD); it is gone, and the size-1 branch now returns Go's `string(byte)`, the byte's value as a
code point. That branch cannot run in tsrs: source text is valid UTF-8 because files are read lossily on purpose
(invalid bytes become U+FFFD, docs/RUST.md), so `decode_rune` never reports size 1 there.

Known gap, not fixed: in a file that really holds invalid UTF-8 at the end of a character class range in a regular
expression with the `u` or `v` flag, Go sees an invalid character and tsrs a real U+FFFD. Measured with the published
Go compiler `7.1.0-dev.20261103.1` and tsrs at this batch's pin commit, both run as `-p . --pretty false
--singleThreaded` on a project whose `a.ts` is one line (`<0x80>` is one raw byte):

- `const re = /[a-<0x80>]/u;`: Go prints `a.ts(1,16): error TS1516: A character class range must not be bounded by
  another character class.` and exits 2; tsrs prints nothing and exits 0, by default and with `--fast`. The two
  invalid bytes `<0xE2><0x82>` in the same place give the same result.
- `const re = /[<0x80>-a]/u;`: Go prints TS1516 at `(1,14)`; tsrs prints `a.ts(1,14): error TS1517: Range out of order
  in character class.` Both exit 2.
- A real U+FFFD in either place, and the invalid byte in a regex without a Unicode flag (`/[<0x80>-a]/`, TS1517), give
  the same output from both.

tsrs matched Go on the first two cases before this entry only because it treated every U+FFFD as invalid, which is
the bug this entry fixes; the one fixture with an invalid byte in a regex, `regexInvalidUtf8WithUnicodeFlag`
(`/<0x80>/u`, no class), still passes. Matching Go would mean telling an invalid byte from a real U+FFFD after the file
is read: the replaced positions would have to travel from the file reader to the checker's regular expression check,
through a new method on the file-system trait and its implementations (about 20), the conformance harness's own
decoder, a new `SourceFile` field and the language server's parse cache, which keys files by their decoded text and
would otherwise give a file holding the byte and one holding a real U+FFFD the same entry. Go also reads
`<0xE2><0x82>` as two invalid characters where tsrs's decoding makes one U+FFFD, which needs the same plumbing. That
is out of proportion for this case, so it stays a known difference, listed with the other effects of reading invalid
UTF-8 (emitted bytes, columns) in docs/DEFAULTS.md. An independent review of the batch reported it. No other deviation
from Go. The published pin is unchanged.

`test_reg_exp_literal_replacement_character_in_class_range` in `tsrs_scanner`'s scanner_test.rs ports the Go test
(five regex literals with a literal or escaped U+FFFD at either end of a range or alone, with and without `u`,
scanned with `re_scan_slash_token`, expecting no TS1516 or TS1517); it fails on the old code (TS1516 for the `u`
range) and passes now. A file of 30 regex literals with U+FFFD in classes and ranges (either end, both ends, `u` and
`v` flags, escaped, in a named group, next to an astral character, in `\q{}`, in set subtraction and intersection)
gives the same 10 diagnostics (TS1517, TS1005, TS1535) from tsrs and from Go's tsc built from ts-ref at this commit.
Locally the 42 compiler and conformance variants matching regex, RegExp or regularExpression or holding a U+FFFD
(parseReplacementCharacter, corrupted, TransportStream) pass every baseline kind they have in Go history and in fast
mode (`TSRS_FAST=1`; 39 run, the 3 `target=es5` variants are skipped as before); the `tsrs_scanner`
integration tests (11), warnings-denied Clippy and rustfmt on `tsrs_scanner` and the source lint pass. Upstream adds
and changes no fixtures or baselines, so the gate should show no pass-list change in either history. Gate:
`g54-e4b2d9af2`; results in the batch 2 gate table at the end of this file.

### 55. `f71e70d4f1` — Reuse programs across edits to files with synthetic imports

Upstream `f71e70d4f1a8929872cb317d2cf6bf7f51482585` (#65104) lets the language server and `--watch` keep the program
(clone it with the one file replaced) when an edited file has synthetic imports, the `tslib` import that
`importHelpers` adds and the JSX runtime import of `react-jsx`, as long as the new version needs the same ones; before,
every edit of such a file rebuilt the program. `ReuseProgram` now asks `hasSameSyntheticImports` (helpers needed by
both or neither, same JSX runtime module) and `replaceSyntheticImports` gives the new program's maps fresh synthetic
nodes parented to the new file. Include reasons now name a synthetic import by kind (`syntheticImportKind`: none,
helpers, JSX runtime) instead of by node, and look the node up in the program's maps, so they stay valid in a reused
program. `canReplaceFileInProgram` also requires the same virtual file name, so a content-mapped file whose mapped
extension changes (`.cts` to `.mts`) is rebuilt with its new module format and `tslib` resolution. New Go tests: a
`TestProjectProgramUpdateKind` subtest and `TestContentMapperModuleFormatChangeRebuilds`, with a
`format-verbatim-mapper` test mapper.

tsrs already reused programs across such edits, as a tsrs-only opt-in (`ProgramOptions::reuse_synthetic_imports`,
set by the project system and both watch modes) whose check matched Go's new one; the option is gone, its check is
renamed `has_same_synthetic_imports` and is always on, and docs/LSP.md drops the matching known difference. In
program.rs, `replace_synthetic_imports` now runs on the new program like Go's; `can_replace_file_in_program` compares
`virtual_file_name()`. One deviation, kept from that earlier tsrs code: Go clones its two specifier maps and replaces
the files' entries; tsrs keeps the file loader's maps (shared by every program reused from the full build) and records
each new node in `replaced_synthetic_imports` under the loader's node, which `get_import_helpers_import_specifier`,
`get_jsx_runtime_import_specifier` and now the include reasons read through, so the same nodes come back. In
file_include.rs, `SyntheticImportKind` replaces the node in `ReferencedFileData`; `get_referenced_location` looks the
specifier up by kind and `compute_reference_file_diagnostic` tests the kind; fileloader.rs records the kind (helpers
when the entry is the task's helpers specifier) and `new_synthetic_import` takes Go's names. tsrs_contentmappertest
gains `FormatVerbatimHandler` (`FORMAT_VERBATIM_MAPPER`). No checker code changes, so no counter can move. The
published pin is unchanged.

Ported tests: the subtest as a new `project_test.rs` in `tsrs_project` (the first `project_test.go` test tsrs ports;
it passed before too, because the project system had the opt-in), and `content_mapper_module_format_change_rebuilds`
in `contentmapper_test.rs`, which fails without the virtual-name check (the program is cloned). The older tsrs-only
session test of the same reuse across edits of two files stays, with its comment updated. Go's tsc built from ts-ref
at this commit and tsrs print the same `--explainFiles` output for a project with helpers and JSX runtime imports
(both "to import 'importHelpers'" and "to import 'jsx' and 'jsxs'" reasons, with package ids). Locally the
`tsrs_project` (163) and `tsrs_compiler` (41) integration tests, the `tsrs_api` content-mapper and snapshot change
tests (8) and the `tsrs_execute` content-mapper and reuse tests (2) pass; the 124 compiler and conformance variants
matching importHelpers, jsxImportSource or explainFiles pass every baseline kind they have in Go history and in fast
mode (`TSRS_FAST=1`); of the 109 Go Fourslash groups whose tests use importHelpers or a JSX runtime, 102 pass and 7
skip; warnings-denied Clippy and rustfmt on `tsrs_compiler`, `tsrs_project`, `tsrs_execute` and
`tsrs_contentmappertest` and the source lint pass. Upstream changes no fixtures or baselines, so the gate should show
no pass-list change in either history, an unchanged Fourslash pass list and two more workspace tests. Gate:
`g55-f71e70d4f`; results in the batch 2 gate table at the end of this file.

### 56. `059d4c0349` — Allow accessing named declared members during a type's resolution

Upstream `059d4c0349270ad14b696aa1ec74b215eb7c3d84` (#65059) removes circularity errors that lazy member layouts
(entry 09) made more likely: a property access on a class or interface while its members are being resolved (from a
base type's layout, an inherited signature or a `this`-indexed member) now finds the member instead of resolving the
type again. `resolveObjectTypeMembers` pushes the type, its mapper and its instantiated base types on a new
`resolvingObjectTypeStack` before computing the layout; `getPropertyOfTypeEx`, for an unresolved object type while
that stack is not empty, first asks `getDeclaredPropertyOfResolvingType`, which answers from the type's own named
declared members (instantiated with the entry's mapper) or else the first base type that has the property, and
remembers each answer; `propagateResolvedDeclaredMembers` then puts those symbols in their layout slots, so the
resolved type returns the same symbols. `isStringIndexSignatureOnlyTypeWorker` now answers false for class,
interface and reference types without reading their layout. The new fixture `circularDeclaredPropertyAccess` (the
zod-like case of issue #64605 and a `this["kind"]` member inherited through an intersection base) has no errors;
`mutuallyRecursiveInference` loses a TS5114, `recursiveIndexedAccessSimplification` a TS4109 and two TS2589, and
`sharedMemberLayoutThisIntersectionBase` four TS2589.

tsrs follows in `tsrs_checker`: checker.rs adds `ResolvingObjectType` and `Checker::resolving_object_type_stack`;
checker_09.rs ports `get_declared_property_of_resolving_type`, the check in `get_property_of_type_ex` (in the branch
for types without resolved members, before the fast-mode lazy mapped table lookup) and
`propagate_resolved_declared_members`, called with the push and pop in `resolve_object_type_members`; checker_13.rs
adds the flag test to `is_string_index_signature_only_type_worker`. Deviations: the remembered members are an owned
`SymbolTable` (no arena allocation, dropped with the entry), keyed by a copy of the name since table keys are
`&'static str`; the stack is walked by index because the lookups re-enter the checker; and propagation fills the lazy
state's slots, where tsrs keeps Go's `t.properties` slots (the slot allocation moved into `LazyState::get_slots`,
shared with `get_property_at`). Fast mode needs no choice: the stack only holds class, interface and reference types,
so the new lookup runs the same in both modes and a `keyof` mapped type still reaches its lazy table. The published
pin is unchanged.

Locally the new fixture and the three changed ones (and the other sharedMemberLayout, lateBoundMemberLayoutReentrancy
and lazyInheritedMemberLookup cases) pass every baseline kind in Go history and in fast mode (`TSRS_FAST=1`); without
the new lookup three of them fail, and without the flag test all four do. The 898 compiler and conformance variants
matching circular, recursive, this, layout, lazy, inherit, baseType, extends, mixin or indexedAccess pass every
baseline kind they have in both modes; all 89 regressions, the `tsrs_checker` integration tests (25), warnings-denied
Clippy and rustfmt on `tsrs_checker` and the source lint pass. On a small class-heavy project (generic entities and repositories, mixins,
`this`-typed members, event emitters, the zod-like interfaces) Go's tsc built from ts-ref and tsrs print the same
diagnostics before and after this commit (both drop the same one TS5115 and three TS2589), and single-threaded both
lose 198 Symbols, 2 Types and 356 Instantiations, in default mode and with `--fast` (Symbols equal Go's; the Types and
Instantiations gaps, 402 and 137, are unchanged); on the benchmark suite's Compiler solution no counter moves in
either. The gate should show `circularDeclaredPropertyAccess` gained in the error, `.types`, `.symbols` and `.js`
lists of both histories and no other pass-list change. Gate: `g56-059d4c034`; results in the batch 2 gate table at
the end of this file.

### 57. `4e5836fb6c` — Fill the config cycle into the TS18000 circularity message

Upstream `4e5836fb6c093d96a3dfe21e5507fe4860ae7345` (#65091) fills in the argument of "Circularity detected while
resolving configuration: {0}" (TS18000), which Go reported with nothing after the colon: the message now names the
cycle, the configs from the first one on the `extends` resolution stack that repeats to the end of the stack, then that
config again, joined with ` -> ` (for `tsconfig.json` → `a.json` → `b.json` → `a.json`, it is `/project/a.json ->
/project/b.json -> /project/a.json`). The paths are the resolution stack's path keys, so on a case-insensitive file
system they are lowercased. Go's new test `TestParseJsonSourceFileConfigFileContentReportsCircularExtendsChain`
checks that message argument; no fixture, baseline or `packages/typescript/` file changes, so the SDK copy stays
recorded at its earlier commit.

tsrs follows in `parse_config` (crates/tsrs_tsoptions/src/tsconfigparsing.rs): the `contains` test becomes a
`position` lookup on the resolution stack, and the slice from there plus the resolved path, joined with ` -> `, is the
diagnostic's argument. The stack holds `Path`s built by `tspath::to_path` with the host's case sensitivity, the
counterpart of Go's `PathKey`, so the text matches Go's. The Go test is ported as
`test_parse_json_source_file_config_file_content_reports_circular_extends_chain` in the `tsrs_tsoptions` integration
tests (tsconfigparsing_test.rs). No deviation from Go. The published pin is unchanged.

Locally the new test and the other `tsrs_tsoptions` integration tests (61 passed with the new one, 1 ignored as before), warnings-denied
Clippy and rustfmt on `tsrs_tsoptions` and the source lint pass. On macOS, Go's tsc built from ts-ref and tsrs print
byte-identical output and exit codes for a two-config cycle (`tsconfig.json` ↔ `a.json`), a three-config cycle
reached through a non-cyclic root (`tsconfig.json` → `a.json` → `b.json` → `c.json` → `a.json`), a config extending
itself and a mixed-case `tsconfig.json` ↔ `Sub/Base.json` cycle (both lowercase the paths), each with `-p`, `--build`,
`--build --verbose` and `--build --dry`, and write the same `.tsbuildinfo`; `--showConfig` reports no diagnostic in
either. No upstream compiler fixture, config baseline or tsc/tsbuild scenario reaches TS18000 (the `tsrs_api`
integration tests that do check only its code), so the gate should show no pass-list change in either history.
Gate: `g57-4e5836fb6`; results in the batch 2 gate table at the end of this file.

### 58. `ba6c27b2f4` — Fix compiler option invalidation in incremental builds

Upstream `ba6c27b2f455bdab2f46444f827ed7ba15ef615a` (#64712) makes incremental builds (`--incremental`, `--build`)
notice more compiler option changes. Its options model (`tools/scripts/tsc/options.ts`) now marks 15 options as
affecting semantic diagnostics, emit and build info (allowArbitraryExtensions, customConditions, deduplicatePackages,
isolatedModules, jsxFactory, jsxFragmentFactory, moduleResolution, moduleSuffixes, moduleDetection, paths,
resolvePackageJsonExports, resolvePackageJsonImports, rootDirs, typeRoots, types), adds "affects emit" to 12 (among them
exactOptionalPropertyTypes, isolatedDeclarations, noUncheckedIndexedAccess and the strict family) and "affects semantic
diagnostics" to 5 (importHelpers, module, preserveConstEnums, reactNamespace, target), and requires every emit or
declaration-path option to be recorded in build info. So `.tsbuildinfo` now records these options, and changing one
rechecks or re-emits what it affects. The generated comparisons use value equality for lists and `paths` (key order
counts) and also compare the inherited `paths` base, which build info records as `pathsBasePath`, relative to the
build info directory. The incremental engine also invalidates every file when the files affecting the global scope
change order (`handleGlobalFileOrderChange`, with the program order rebuilt from build info `fileNames`), and recomputes
a file's d.ts signature on every declaration emit, so a d.ts whose shape an option change altered updates the
signature. 212 new tsc/tsbuild scenarios (`compilerOptionChanges`, `exactOptionalPropertyTypes`) and 50 changed
baselines (build info now lists these options) record it; no `packages/typescript/` file changes, so the SDK copy stays
recorded at its earlier commit.

tsrs generates its option declarations from Go's `declarations_generated.go` (`tools/gen-tsoptions/gen_decls.mjs`),
which has no invalidation flags; the generator carried them over from the previous Rust file. It now takes them from
upstream's options model, the source upstream's own generator reads (`--model`, passed by `tools/port/generated.mjs`),
and the regenerated `declscompiler.rs` sets the 62 new flags; every compiler option's flags now equal the model's.
`compiler_option_changes`, tsrs's reflective counterpart of the generated `CompilerOptionsAffect*` functions, already
compared values; it now also counts `paths` key order (`option_values_differ`) and compares `get_paths_base_path("")`
for `paths`. `test_affects_build_info` checks the new generator rule. In `tsrs_incremental`, `set_compiler_options`
writes `pathsBasePath`, `BuildInfo::get_compiler_options` reads it back (only with a build info directory, like Go),
`program_to_snapshot` runs `handle_global_file_order_change` after the file changes, and the emit handler always
recomputes the signature. The snapshot already kept the program order (`file_order`, for history-dependent
diagnostics; from build info it holds only the files with file infos, the only ones Go's check looks at), and
`global_file_order_changed` returns early when both orders are equal, which gives the same answer without the file
info lookups of a watch cycle that keeps its file list. Build info options are already ordered JSON in tsrs, so Go's
`BuildInfoCompilerOptions`/`UnmarshalRawCompilerOptions` split (which keeps the `paths` key order when reading) and its
readable-build-info adjustment need no counterpart. Go's new tests are ported as integration tests:
`compiler_option_invalidation_{comparisons,paths_base_path,strict_defaults}` (tsrs_tsoptions `compileroptions_test.rs`),
`build_info_compiler_options_json_round_trip`, `global_file_order_changed` and
`global_file_deletion_after_non_global_file` (the last through the public API, with both deletion orders). The
published pin is unchanged.

One difference from Go at this commit, not emulated: in `-b --watch`, Go's next build of a project reads the build
info its previous build wrote from the task's in-memory cache, whose option values are still Go-typed (`[]string`,
`*OrderedMap[string, []string]`); `ParseStringArray` and `parseStringMap` accept only decoded JSON, so `types` and
`paths` come back unset, the comparison sees an option change, and every file of the project is rechecked and its
JavaScript rewritten. tsrs's watch rebuild compares with the options of the program it kept (and its build info
options are JSON either way), so it rechecks only the changed files. Upstream fixes exactly this three commits later
(`e8bd19f8b`, #65116, "Preserve list and paths options in cached build info", entry 61), which removes those lines from
the four affected baselines; tsrs's output for all four already matches that commit's baselines byte for byte.

Locally the Go scenario tables dumped at this commit (765 scenarios, 212 new) replay group by group with 731 passing:
all 212 new ones pass, and the four `tsbuildWatch` scenarios above (`roots/when-root-file-is-from-referenced-project`
and its `-and-shared-is-first` variant, `moduleResolution/handles-the-cache-correctly-when-two-projects-use-different-module-resolution-settings`,
`dependencyUpdate/watches-absolute-non-root-dependency-updates`) fail where they passed before; the other 30 failures
are the known ones. The `tsrs_tsoptions` (64), `tsrs_incremental` (24) and non-scenario `tsrs_execute` (16)
integration tests, the `tsrs_cli` build, build-info, incremental and watch tests (except the macOS-only idle-wakeup
test, which counts 4 wakeups on this loaded laptop with or without this change), warnings-denied Clippy and rustfmt on
the two crates, the source lint and `tools/check-scripts.mjs` pass; `generated.mjs`'s option-declaration steps,
rerun by hand (it refuses to run while ts-ref is ahead of the pin), change nothing more. The one changed fourslash
baseline (`findAllRefsRootOfReferencedProjectDeclarationMaps`) shows build info written by the Go harness's own
`@tsc` build, which tsrs does not run, and no compiler fixture reads the changed option flags, so the gate should show
no conformance or fourslash pass-list change, and tsctests at 731 of 765 with those four lost and 212 gained.
Gate: `g58-ba6c27b2f`; results in the batch 2 gate table at the end of this file.

### 59. `988d468c21` — Lint missing diagnostic formatting arguments

Upstream `988d468c21c867641ccfba3e309a092106a3987e` (#65103) adds a Go analyzer to `tools/customlint`
(`diagnosticargs.go`, with testdata) that counts the `{N}` placeholders of every `diagnostics.Message` and reports a
call that passes the message directly before its variadic arguments, or calls `Localize` on it, with fewer arguments
than that. It found one call in Go: `checkTypeArguments` chained "Type '{0}' does not satisfy the constraint '{1}'."
(TS2344) over the first elaboration with no arguments when a head message is given, so the chain would have shown the
raw placeholders. The fix hoists the instantiated constraint (the result of `getTypeWithThisArgument`) into a local and
passes `typeToString` of the type argument and of that constraint. The new compiler fixture
`typeArgumentConstraintDiagnostic` (a plain constraint, one that depends on a later type parameter, and an object
constraint with an elaboration) records TS2344 at three type arguments; no `packages/typescript/` file changes, so the
SDK copy stays recorded at its earlier commit.

tsrs follows in `check_type_arguments` (crates/tsrs_checker/src/checker_05.rs): the `get_type_with_this_argument`
result is now the `instantiated_constraint` local that the assignability check uses, and the chained TS2344 gets the
two `type_to_string` arguments. Only `resolveDecorator` passes a head message to `resolveCall`, and `resolveCall`
collects type arguments only for non-decorators, so `candidateForTypeArgumentError` is never set when a head message
is given: the fixed branch is unreachable from source code in Go and in tsrs, no counter can move, and the fixture's
three errors come from the relater formatting TS2344 as the head message, which tsrs already matched. The analyzer and
its testdata are Go repo tooling with no tsrs counterpart, as for entries 35 and 43. tsrs has no check of its own for
this either: like Go's `Format`, `format_strings` (tsrs_diagnostics) returns the text unchanged when no arguments are
given and panics ("Invalid formatting placeholder") only when some but too few are. A one-off scan with the analyzer's
rule (every call whose trailing `&[...]` argument slice follows a generated message, every `.localize`/`.format` on
one, and the `trace!`/option diagnostic macros: 1,293 calls) finds no other tsrs call with too few arguments, and
flags this call before the change. No deviation from Go. The published pin is unchanged.

Locally `compiler/typeArgumentConstraintDiagnostic` passes its errors, `.types` and `.symbols` baselines (and `.js`)
in Go history (`TSRS_FAST=0`) and fast mode (`TSRS_FAST=1`), before and after this change; the 693 compiler and
conformance variants matching typeArgument or decorator give identical results with the binaries from before and
after (no failures); warnings-denied Clippy and rustfmt on `tsrs_checker` and the source lint pass. The gate should
show `typeArgumentConstraintDiagnostic` gained in the error, `.types`, `.symbols` and `.js` lists of both histories
and no other pass-list change. Gate: `g59-988d468c2`; results in the batch 2 gate table at the end of this file.

### 60. `622d4f7793` — Hide Windows console windows for API subprocesses

Upstream `622d4f779368e3d8cc721b329f8d1fb9066b528c` (#65102) passes `windowsHide: true` wherever the npm package starts
a process that can run on Windows: the async API client's server spawn (`src/api/async/client.ts`), the sync client's
named-pipe spawn (the Windows branch of `src/api/syncChannel.ts`) and the `execFileSync` fallback of the `lib/tsc.js`
launcher, so a caller without a console (a service, an editor's extension host, a detached worker) no longer gets a
console window for each server or compile. No Go source, fixture or baseline changes.

tsrs already passed `windowsHide` in both API clients through its SDK patches; upstream now does it itself. The SDK
copy is synced to this commit, and, as in entries 22 to 24 and 36, `npm/tsrs/UPSTREAM.json` now records it. The
async connection-loss patch drops its `windowsHide` hunk and the header line about it and moves down one line; the
patched `npm/tsrs/src/api/async/client.ts` is byte for byte unchanged. `sync-channel-windows-hide.patch` is retired
(removed from `sync-upstream.mjs`'s patch list): upstream's line covers the only spawn that runs on Windows, and the
patch's remaining hunk would only add the option to the POSIX branch, where Node ignores it. `src/api/syncChannel.ts`
is now an unpatched copy, which loses only that POSIX line, as `npm/README.md` already describes the sync client.
`lib/tsc.js` is not copied; tsrs's own launcher, `npm/tsrs/lib/tsrs.js`, passes `windowsHide: true` to its spawn
fallback like upstream's (`npm/README.md` is left as it is: README edits wait for a maintainer). No Rust code changes;
no deviation from upstream. The published pin is unchanged.

Locally `sync-upstream.mjs --check --source-commit` matches all 205 files, `npm/build.mjs --sdk-only` compiles the SDK,
the SDK's own tests pass from source against tsrs (1,015 of 1,015), the upstream sync and async Node API suites at this
commit pass against tsrs (931 of 931), the launcher's spawn fallback (run with `process.execve` removed) runs tsrs and
passes on its exit code, and the source lint and script checks pass. The gate should show identical pass lists in both
histories and, with `--node-api`, a matching SDK copy recorded at `622d4f779` and unchanged Node API results on both
servers. Gate: `g60-622d4f779`; results in the batch 2 gate table at the end of this file.

### 61. `e8bd19f8b4` — Preserve list and paths options in cached build info

Upstream `e8bd19f8b4ca6ec609dc4d9ef2383955949248f0` (#65116) fixes the `-b --watch` regression of entry 58: a project's
next build reads the build info its previous build wrote from the task's in-memory cache, whose option values are still
Go-typed, and `ParseStringArray`/`parseStringMap` accepted only decoded JSON, so `types`, `paths` and the other list
options except `lib` (whose parse case already took a `[]string`) came back unset, the option comparison saw a change,
and the whole project was rechecked and its unchanged JavaScript rewritten. `ParseStringArray` now returns a `[]string`
as it is and `parseStringMap` an `*OrderedMap[string, []string]`, which removes those rechecks and rewrites from the four
`tsbuildWatch` baselines entry 58 lists. The new Go test `TestBuildInfoCompilerOptionsCachedRoundTrip` checks that the
options of a build info just built from a program read back like the ones decoded from its JSON, with values and with
empty lists. No `packages/typescript/` file changes, so the SDK copy stays recorded at its earlier commit.

tsrs already had the round trip right, so its output does not change. `BuildInfo::options` is a `JsonMap`:
`set_compiler_options` (`snapshottobuildinfo.rs`) stores every value through `option_value_to_json`, so the build info
a build task keeps for the next build (`on_build_info_emit`/`load_or_store_build_info` in tsrs_execute's
`build/buildtask.rs`) holds the same JSON values as one read from disk, and `BuildInfo::get_compiler_options` decodes
both through `json_to_option_value` into the `Array` and `Object` values that `parse_string_array` and `parse_string_map`
always read; that is why the four baselines already matched. The Go change is ported anyway: `parse_string_array`
(tsrs_tsoptions `parsinghelpers.rs`) returns a `StringArray` value (tsrs's Go `[]string`) as it is. `parse_string_map`
needs no new branch: tsrs has no counterpart of a typed `*OrderedMap[string, []string]` value, since a typed `paths`
value (`ToOptionsValue`) is an `Object` of `StringArray`s, which the existing `Object` branch now reads through
`parse_string_array` (a comment there says so). The one typed list that reaches option parsing in tsrs, as in Go, is the
empty list the command-line parser records for a list option given last without its argument (`tsc --types`), which now
parses as an empty list instead of unset in both. Go's test is ported as `build_info_compiler_options_cached_round_trip`
(tsrs_incremental `programtosnapshot_test.rs`, beside the other tests built on Go's `newDeletionTestProgram`, ported here
as `deletion_test_program_with_options`); tsrs_incremental re-exports `snapshot_to_build_info` for it, as entry 58 did
`global_file_order_changed`. It passes with and without the `parse_string_array` change. No deviation from Go. The
published pin is unchanged.

Locally the Go scenario tables dumped at this commit (765 scenarios) replay group by group (`tsbuild` one subgroup at a
time, since its 300 scenarios in one process exhaust the debug build's arena address range) with 735 passing:
`tsbuildWatch` 65 of 65, including the four scenarios lost at entries 58 to 60, `tsbuild` 297 of 300, `tscWatch` 40 of
42 and `tsc` 333 of 358; the 30 failures are the known ones. The `tsrs_tsoptions` (64), `tsrs_incremental` (25) and
non-scenario `tsrs_execute` (16) integration tests, the `tsrs_cli` build, build-info, incremental, watch and option-name
tests (except the macOS-only idle-wakeup test, which counts 4 wakeups on this loaded laptop as in entry 58),
warnings-denied Clippy and rustfmt on the two crates, the source lint and `tools/check-scripts.mjs` pass. The gate should
show no conformance pass-list change and tsctests at 735 of 765: compared with entries 58 to 60, the four `tsbuildWatch`
scenarios gained back and nothing lost. Gate: `g61-e8bd19f8b`; results in the batch 2 gate table at the end of this file.

### 62. `df2049ceb0` — Add a readability note on filename directives to upstream's test-writing skill

Upstream `df2049ceb07db4867973e6a456035a9ad962efcc` (#65119) adds one sentence to
`.github/skills/compiler-and-fourslash-tests/SKILL.md`, its guide for agents writing compiler and fourslash tests: leave
an empty line between a file's contents and the next `// @filename` directive. tsrs has no copy of that guide, and no
tsrs tool reads upstream's `.github/` tree; upstream fixtures and fourslash tests run from `ts-ref` as they are. The
upstream `tsc/` tree (`34959aa2c36a`) and `packages/typescript/` tree (`5fa14774dc28`) are identical before and after
the commit, so no compiler, SDK, fixture or generated input changes: this is an evidence-only entry, the result of gate
`g61-e8bd19f8b` applies unchanged, and the commit gets no gate of its own. The published pin is unchanged.

### 63. `042e0fb957` — Make auto-import fix ranking a consistent order

Upstream `042e0fb9574980bd67964165df295e629f834fe3` (#65117) fixes the order of the module specifiers offered by
auto-import code fixes and completions when fixes of different kinds compete. `compareModuleSpecifiersForRanking`
compared `node:` against bare node core modules only when both specifiers were ambient, and penalized a barrel
`index` that may re-export the importing file only when both were relative; across kinds it fell through to the
directory-separator count, so the comparator was not a consistent order (with `example`, `./a` and the barrel `.`:
`./a` beats `.`, `.` ties `example` in rank and wins on spelling, but `example` beats `./a` on depth), and the list
depended on how the sort happened to visit the fixes. Both checks now apply to every pair, so `node:fs` outranks `fs` and `lodash` in a
file that already imports `node:` modules (and comes last in one that doesn't), and the barrel `.` ranks after the
ambient `example` and `./a`. Two Go fourslash tests are added for these cases
(`TestImportNameCodeFix_barrelExportMixedModuleKinds`, `TestImportNameCodeFix_uriStyleMixedModuleKinds`). No compiler
fixture, baseline or `packages/typescript/` file changes, so the SDK copy stays recorded at its earlier commit.

tsrs follows it in `View::compare_module_specifiers_for_ranking` (tsrs_ls `autoimport/fix.rs`), which drops the same
two `ResultKind` guards; the comparison order is unchanged. Its callers already sort through
`tsrs_core::goslices::sort_func`, the port of Go's `slices.SortFunc`, so they need no change. Because the barrel
check now runs for every pair, tsrs's `is_fix_possibly_re_exporting_importing_file` also takes Go's comparison: it
used a case-sensitive prefix test (Go's before #64159, strongly typed paths, not ported; listed in
`notes/upstream-gaps-2026-10-08.md`), where Go has called `CaseSensitivity.StartsWithDirectory` with the program's case
sensitivity since then. On a case-insensitive file system, an importing file `/Repo/src/main.ts` and a barrel
`/repo/src/index.ts` are in the same directory to Go but not to the old prefix test, so tsrs ranked that barrel too
high. It now calls `tspath::starts_with_directory` with `Program::use_case_sensitive_file_names`, which gives Go's
answer for the absolute paths a program holds. Go's rooted-path version also compares a Windows drive letter
case-insensitively and a dynamic `^/` name case-sensitively; tsrs's helper does neither, which matters only for a
drive letter spelled two ways on a case-sensitive file system or an unsaved editor file named `index`. An independent
review of the batch found this. No other deviation from Go. The published pin is unchanged.

Checked with a throwaway Go fourslash test (not committed; upstream has no case-insensitive barrel test) built on
upstream's `TestImportNameCodeFix_barrelExport`: `// @useCaseSensitiveFileNames: false`, `/repo/src/a.ts`
(`export const A = 0;`), `/repo/src/index.ts` (`export * from "./a";`) and the importing file `/Repo/src/b.ts`, asking
for the import fixes for `A`. Go's own language server gives `[./a .]`; through `tools/go-fourslash/run.mjs`, tsrs gave
`[. ./a]` before the case change and gives `[./a .]` after it. The same test with `/repo/src/b.ts` gives `[./a .]`
from all three. The gate after the case change, `f63-042e0fb95`, is in the review section at the end of this file.

Locally, run at this commit through `tools/go-fourslash/run.mjs` (reference extracted at `042e0fb95`), both new tests
fail against the fourslash server built before the change (`[./a . example]` and `[fs lodash node:fs]`) and pass
against the one built from this commit, and all 483 auto-import and import-fix groups (`AutoImport*`,
`ImportNameCodeFix*`, `CompletionsImport*`, `*ImportFix*`, `*MissingImport*`, `ImportStatementCompletions*`,
`*ModuleSpecifier*`, matched case-insensitively) give 402 passed, none failed and 81 skipped (upstream's own known
failing and unsupported-option skips). The `tsrs_ls` auto-import integration tests (10), warnings-denied Clippy and
rustfmt on `tsrs_ls`, and the source lint pass. The gate's fourslash stage should gain the two new groups and lose
none; with no fixture changes, no conformance pass-list change, and tsctests unchanged. Gate: `g63-042e0fb95`; results
in the batch 2 gate table at the end of this file.

### Pin move — `typescript@7.1.0-dev.20261103.1`

The batch ends on the published nightly `typescript@7.1.0-dev.20261103.1`, whose `gitHead` is
`042e0fb9574980bd67964165df295e629f834fe3` (entry 63), and moves the published pin to it, as batch 1's pin move did.
Cargo's `[workspace.metadata.typescript]` (version, commit and nightly), the root and `npm/` TypeScript dev
dependencies, `bench/projects.json`'s `tsgo` and `reference` (no recipe changed) and the release stamp generated from
Cargo (`crates/tsrs_execute/src/release_generated.rs`, the only change `tools/gen-check.sh --write` makes) now name it.
The lockfile resolves the nightly with its seven native packages; their integrities match the npm registry's, and a
frozen install succeeds. No workspace manifest changes: since batch 1, `pnpm-workspace.yaml` has no TypeScript
exceptions. The SDK copy was last synced at `622d4f779` by entry 60, and no `packages/typescript/` file changes in
`622d4f779..042e0fb95` (entries 61 to 63), so `sync-upstream.mjs --source-commit` at the pin rewrites only the commit in
`npm/tsrs/UPSTREAM.json`; `sync-upstream.mjs --check`, which CI runs against Cargo's commit, matches its 205 files.
`tools/port/generated.mjs --write` changes only the API inventory header: `proto.go` does not change in this batch (177
methods), so no method needs classifying. The root package version stays `7.1.0-beta.tsrs9`. Documents that name the
current pin follow it (COMPATIBILITY, DEFAULTS, EMIT, LSP, NODE_API, NODE_API_VALIDATION, the npm README, the codec and
checker-lane READMEs and the codec and transport Node test oracles); mentions of what changed "since `0b0aeb31e`" stay,
as do release notes, STATUS entries and benchmark records.

Version string: Go's source default is still `7.1.0-dev` at the pin (`tsc/internal/core/version.go` does not change in
this batch), so `crates/tsrs_core/src/version.rs` keeps it and nothing recorded from it changes: the module resolver
oracle is not re-recorded (no upstream `module` or `packagejson` change either), and the 45 `tsrs_module` tests pass.
The nightly's standard libraries hash the same as the previous nightly's. `build-published.mjs` builds a `noembed` CLI
that reports `Version 7.1.0-dev.20261103.1 (tsrs 7.1.0-beta.tsrs9, microsoft/TypeScript@042e0fb95749)`, and
`version-check.mjs` passes against the published compiler (tsbuildinfo `version`, `typesVersions` selection, version
and source stamps, library hash).

Benchmark oracle snapshots: `tsrs_determinism snapshot` rewrote all 22 from the published nightly's Go compiler
(`@typescript/typescript-linux-arm64@7.1.0-dev.20261103.1`, on a Linux arm64 machine with all 22 catalog projects
already prepared), in CI's work directory (`/home/runner/work/_temp/determinism-work`) for the reasons batch 1's pin
move gives; all 22 cases passed. Every snapshot's diagnostics and exit status equal the previous nightly's; only
`typescript_commit` and the reference provenance (version, native version, binary hash) change.

Node API: the published oracle was installed with `tools/lib/typescript-reference.mjs --install-oracle`, the step
`setup.sh --published-reference` runs once ts-ref is ready (setup.sh itself stops on this checkout: it takes a ts-ref
whose `.git` is a file, as in a linked worktree, for a missing one and fails adding its remote). The upstream and parity
suites, 986 tests, give 980 passes, 4 skips (Linux-only parity tests) and 2 todos on both the published Go compiler and
the nightly-stamped tsrs, with no failures and the same soft mismatches as at batch 1's pin. No golden changed or was
re-recorded. `method-coverage.mjs --require-pass` against the published Go compiler and the nightly-stamped tsrs passes
1,015 of 1,015 SDK tests on both, with responses for 170 of 177 methods on both; `npm/sdk/METHODS.md` is regenerated
(its header and the order of the plumbing requests change). The tsrs server has to be given by its resolved path:
through the in-repo `target/published` symlink, the two "full file system with lib resolves the default library" tests
fail (1,013 of 1,015), because the `noembed` server reads its libraries beside its resolved executable while the test
mounts the directory of the path it was given; batch 1's first run did the same.

Known Node API differences, unchanged: a fresh recording of the checker lane's Go probe at the pin (`regen.sh`, kept
out of the tree) equals the committed goldens after the tests' id normalization except for the same 15 shape responses
(14 wrong-kind requests answered with `panic: Invalid type cast`, and `getSymbolAtPosition` without `file` with
`panic: path must not be empty`), which keep tsrs's earlier answers as `docs/NODE_API.md` lists, and the documented Go
json/v2 wording change for a malformed `type` parameter. Its raw symbol ids differ from batch 1's recording: since
entry 46, Go numbers merged symbols from its reserved id blocks (`0x1_0000_0000_0000` and above), and other symbols get
different ordinary ids. The tests normalize symbol ids, so no golden changes, and the flags recording matches the
committed one line for line once its symbol ids are renumbered.

Checked locally on macOS: the dev CLI, test runner and determinism task build; the `noembed` nightly-stamped CLI builds;
`cargo check -p tsrs_wasm -p tsrs_lint --lib --target wasm32-wasip1` with the nightly version stamp passes;
`tools/gen-check.sh` and `generated.mjs --check` report no stale output; `sync-upstream.mjs --check`, the source lint,
the script check and `git diff --check` pass; the `tsrs_core` (160), `tsrs_execute` (17), `tsrs_api_transport` (38,
including the pinned Node client round trip), `tsrs_module` (45) and `tsrs_api` checker (43, including the method
inventory and the pinned Go differential) tests pass, and the nightly's JavaScript client decodes tsrs's codec
encodings like the Go server's (19 encodings, 2,687 lines, no mismatch). Not run: the packed-package consumer smoke
test, for the reason batch 1's pin move gives (the main package's optional dependency names the already published
`@tsrs/darwin-arm64@7.1.0-beta.tsrs9`). Gate: `g64-pin-042e0fb95`; results below.

Gate `g64-pin-042e0fb95` (Linux, the pin at `042e0fb95` in both Cargo and ts-ref) passes every stage: both conformance
histories keep 13,755 diagnostic passes with all twelve pass lists equal to entry 63's; regressions, source lint, the
eight generators and Clippy pass; the workspace runs 1,586 tests; Go's tsc, tsbuild and watch scenarios pass 735 of 765
with the same pass list as entry 63 (the 30 failures are the same 30 as at batch 1's pin; all 212 scenarios upstream
added in entry 58 pass); Go Fourslash passes 4,170 groups and skips 409, the same list; the SDK copy matches
`042e0fb95`; and the Node API suites pass 983 of 986 on both the Go server built at the pin and tsrs (3 upstream
`todo`).

### Batch 2 gate table

Entries were ported while the previous entry's gate ran, so their notes point here. The gates ran on a new Linux arm64
build machine; its first run, `b2-base-13cba782` (batch 1's pin commit, compared with batch 1's last gate
`c38-rebased-tip`), reproduced batch 1's results exactly: 13,733 passes in both histories, workspace 1,572, scenarios
523 of 553, Fourslash 4,163, Node API 983 of 986 on Go and tsrs. Each later gate builds the commit with the `ci`
profile, runs the full conformance suite in Go history and fast mode with ts-ref at the entry's upstream commit, and
compares all twelve pass lists with the previous passing gate; then regressions, source lint, generated code, Clippy,
workspace tests and Go's tsc/tsbuild/watch scenarios, plus Fourslash and the Node API suites where the entry touches
them. "Gained" counts entries across the twelve lists. Entries without a gate change no Rust, test or generated code;
the next gate's suite covers their upstream fixtures. Entries 39 and 53 are evidence-only: their ports landed on `main`
before this batch, through https://github.com/oxc-project/tsrs/pull/1229 (entries 1 and 2 of
[typescript-post-beta-speedups.md](typescript-post-beta-speedups.md)). The gates in this table ran before the batch
was rebased onto that `main`, while the branch still carried its own copies of those two commits: `g53` gated the copy
of `6f5304d89`, and no gate in the table had #1229's other changes or https://github.com/oxc-project/tsrs/pull/1236.
The rebased tip's gate is in the last section of this file.

| Entry | Upstream | Gate | Passes (both histories) | Pass lists | Other stages |
| --- | --- | --- | ---: | --- | --- |
| 37-39 | `c13270d5f`, `cb5f34625`, `3ed3a7d93` | none (no code) | | | |
| 40 | `c7d9c73e9` | `g40-c7d9c73e9` | 13,749 | +126 (entry 37's 16 fixtures) | |
| 41 | `b2cfccf25` | `g41-b2cfccf25` | 13,749 | unchanged | |
| 42-43 | `02ae10dee`, `f2c93ea86` | none (no code) | | | |
| 44 | `0ccce9dcf` | `g44-0ccce9dcf` | 13,749 | unchanged | |
| 45 | `af1575cf2` | `g45-af1575cf2` | 13,749 | unchanged | |
| 46 | `292e4f208` | `g46-292e4f208` | 13,749 | unchanged | workspace 1,574 |
| 47 | `60cab4b37` | `g47-60cab4b37` | 13,749 | unchanged | workspace 1,574; Fourslash 4,168 (+5) |
| 48 | `1f6d8e331` | `g48-1f6d8e331` | 13,749 | unchanged | workspace 1,575 |
| 49 | `9fa923a84` | `g49-9fa923a84` | 13,749 | unchanged | Fourslash 4,168 (conformance and Fourslash only) |
| 50 | `9973e1c8b` | `g50-9973e1c8b` | 13,751 | +16 | Fourslash 4,168 |
| 51 | `f995d487a` | `g51-f995d487a` | 13,752 | +8 | |
| 52 | `6161772c1` | `g52-6161772c1` | 13,752 | unchanged | |
| 53 | `6f5304d89` | `g53-6f5304d89` (before the rebase) | 13,753 | +4 (`sharedInterfaceBaseTypes` has no `.types`/`.symbols`) | |
| 54 | `e4b2d9af2` | `g54-e4b2d9af2` | 13,753 | unchanged | workspace 1,576 |
| 55 | `f71e70d4f` | `g55-f71e70d4f` | 13,753 | unchanged | workspace 1,578; Fourslash 4,168; Node API 983/986 |
| 56 | `059d4c034` | `g56-059d4c034` | 13,754 | +8 | |
| 57 | `4e5836fb6` | `g57-4e5836fb6` | 13,754 | unchanged | workspace 1,579 |
| 58 | `ba6c27b2f` | `g58-ba6c27b2f` | 13,754 | unchanged | workspace 1,585; scenarios 765 (731 pass: +212, 4 lost, below) |
| 59 | `988d468c2` | `g59-988d468c2` | 13,755 | +8 | scenarios as entry 58 |
| 60 | `622d4f779` | `g60-622d4f779` | 13,755 | unchanged | Node API 983/986; scenarios as entry 58 |
| 61 | `e8bd19f8b` | `g61-e8bd19f8b` | 13,755 | unchanged | workspace 1,586; scenarios 735 of 765, none lost vs entry 57 |
| 62 | `df2049ceb` | none (no code) | | | |
| 63 | `042e0fb95` | `g63-042e0fb95` | 13,755 | unchanged | Fourslash 4,170 (+2) |
| pin | `042e0fb95` | `g64-pin-042e0fb95` | 13,755 | unchanged | workspace 1,586; scenarios 735 of 765; Fourslash 4,170; Node API 983/986 on Go and tsrs |

Gates `g58` to `g60` reported FAIL in one stage only, the scenario pass-list comparison: four `-b --watch` scenarios
that passed before (`tsbuildWatch/roots/when-root-file-is-from-referenced-project` and its `-and-shared-is-first`
variant, `tsbuildWatch/moduleResolution/handles-the-cache-correctly-when-two-projects-use-different-module-resolution-settings`
and `tsbuildWatch/dependencyUpdate/watches-absolute-non-root-dependency-updates`) did not match Go's baselines at
upstream `ba6c27b2f` to `622d4f779`. In those three commits Go rereads the build info its previous build kept in memory
and loses the `types` and `paths` options (entry 61 explains why), so it rechecks and re-emits whole projects; tsrs
never lost them and rechecks only the changed files. Upstream fixed this in `e8bd19f8b` (entry 61), whose four new
baselines tsrs already matched, and `g61` passed with all four back and no scenario lost against entry 57. tsrs does not
copy the transient upstream bug. Every other stage of those three gates passed.

### Batch 2 catalog check

Release builds of batch 1's pin commit (`13cba782`) and of this batch's pin commit, on one AWS m8g.4xlarge, all 22
benchmark catalog projects (`-p <project> --noEmit --incremental false --pretty false`). Against the published Go
compiler `typescript@7.1.0-dev.20261103.1`, the pin commit prints byte-identical diagnostics and exit codes on all 22
projects, both in default mode and with `--fast`. Types and Instantiations in `--extendedDiagnostics` keep exactly
batch 1's gap to Go, single-threaded and with four checkers: no project's gap moved by more than 0.01 percentage points
(tsrs still reports 0.5-13.4% fewer types and 0.1-6.3% fewer instantiations than Go). Symbols are unchanged from batch 1
too. They equal Go's on 17 projects in both modes; lobehub (2 fewer single-threaded, 6 fewer with four checkers) and
mikro-orm (3 and 134 fewer) differ in both, and with four checkers mui-docs (565 more), sentry (562 more) and nuxt (539
fewer) differ, each by exactly the amount it did at batch 1's pin. Batch 1's catalog section above calls Symbols a
match apart from nuxt; the lobehub, mikro-orm, mui-docs and sentry differences were already there.

Batch 1's pin against this pin, single-threaded user-space instructions and peak RSS, two alternating runs each:
default mode +0.23% instructions (geometric mean; -0.19% to +0.58%) and -0.23% peak RSS (-3.6% to +1.8%); `--fast`
+0.21% instructions (-0.20% to +0.58%) and +0.09% peak RSS (-0.6% to +0.7%). No project got more than 0.6% slower, and
the two builds print identical output and exit codes on all 22 projects in both modes. Single-threaded wall time moved
by less than 2% on every project except the small Compiler project with `--fast` (-4.3%); two runs cannot tell changes
that size from noise.

### Batch 2 review fixes

A second independent review of the batch, after its pull request opened, found two differences from Go. The low one
is fixed in entry 63: the barrel re-export check now compares directories with the program's case sensitivity. The
medium one, an invalid byte at the end of a character class range in a regular expression with the `u` or `v` flag,
stays a known difference; entry 54 has the repro and the reason, and docs/DEFAULTS.md and docs/COMPATIBILITY.md list
it. The branch was then rebased onto `main` after batch 1 landed; `main`'s tree is identical to batch 1's last head, so
every commit of this batch kept its tree.

Both gates ran on a new build machine against `g64-pin-042e0fb95`: `f63-042e0fb95` (entry 63 after the change, with
Fourslash) and `f64-tip-9770f135` (the pin commit, with Fourslash and the Node API suites). Both passed every stage:
13,755 passes in both histories with all twelve pass lists unchanged, regressions, source lint, generated code,
Clippy, workspace tests 1,586, scenarios 735 of 765 with none lost, Fourslash 4,170 with none lost, and Node API 983 of
986 on Go and tsrs. The commits after those gates change only notes. On the 22 catalog projects, a release build of
the pin commit again prints byte-identical diagnostics and exit codes to the published Go compiler
`typescript@7.1.0-dev.20261103.1` in default mode and with `--fast`, and its Types, Instantiations and Symbols equal
the earlier pin commit's on every project, single-threaded and with four checkers.

### Batch 2 rebase over #1229 and #1236

After batch 1 landed, `main` gained https://github.com/oxc-project/tsrs/pull/1236 (the default mode makes the
instantiations tsgo makes, so TS2589 matches and Types and Instantiations move) and
https://github.com/oxc-project/tsrs/pull/1229 (four post-pin speed-ups, two of them this batch's entries 39 and 53),
and the batch was rebased onto it. Entries 39 and 53 became evidence-only: `main`'s code, the 22-level regression
fixture and the 40-level timing test are kept, and their notes above point at #1229. Every other commit rebased with
the same patch; none uses the removed `TSRS_LAZY_PROP_CACHE` switch or the two shortcuts #1236 moved under `--fast`.
The published 7.1.0-dev.20261103.1 compiler prints the 22-level fixture's `expected.txt` and the output of #1236's
`key-property-search` fixture unchanged, and finishes the 40-level file in 0.3 s with the three errors the timing test
expects, so no fixture changed.

Gate `r64-tip-0449205f` (the rebased pin commit, against `g64-pin-042e0fb95`) passes every stage: 13,755 passes in
both histories with all twelve pass lists unchanged, regressions, source lint, the eight generators, Clippy, workspace
tests 1,589 (the three new ones are #1229's and #1236's), scenarios 735 of 765 with none lost, Fourslash 4,170 with
none lost, the SDK copy, and the Node API suites 983 of 986 on Go and tsrs.

Release builds of `main` (`847a219f`) and the rebased pin commit on one AWS m8g.4xlarge, all 22 catalog projects:
`main` against the published `typescript@7.1.0-dev.20261030.1`, and the pin commit against
`typescript@7.1.0-dev.20261103.1`, both print byte-identical diagnostics and exit codes in default mode and with
`--fast`. #1236 moved the counters, so `main`'s gap to its nightly is the new baseline: tsrs reports 0.06-10.8% fewer
Types single-threaded and 0.06-8.9% fewer with four checkers, Instantiations within 0.08% of Go's, and the same
Symbols as Go except on lobehub (2 fewer single-threaded, 6 fewer with four checkers). The pin commit's gaps to its
nightly equal `main`'s on every project in default mode with one and four checkers:
no Types or Instantiations gap moved by 0.005 points, and the
Symbols differences are the same. Against the batch 2 catalog check above, #1236 narrowed each project's Types gap by
0.4 to 6.2 points and its Instantiations gap to at most 0.08%, and the Symbols differences on mikro-orm, mui-docs,
nuxt and sentry are gone.

## Batch 3: `7.1.0-dev.20261103.1` → `7.1.0-dev.20261106.1`

### 64. `cf567eb670` — Compute signatures of dependent files in parallel on incremental rebuilds

Upstream `cf567eb6707f8337bac4b57d83b072c307272aa3` (#64659) makes incremental rebuilds compute the declaration
signatures of the files that depend on a changed file in parallel. `collectAllAffectedFiles` now queues every changed
file, and through the new `collectReferencingFiles` every file that references a file whose signature changed, on one
work group capped at `GOMAXPROCS` goroutines, collecting into one set shared by all changed files instead of a
depth-first walk per changed file (`getFilesAffectedBy` over `forEachFileReferencedBy`). `core.NewWorkGroup` now takes
a concurrency (0 unlimited, 1 single-threaded, otherwise a semaphore taken inside each goroutine so `Queue` never
blocks), and the other callers pass `WorkGroupConcurrency(singleThreaded)`, which keeps their behavior. It also fixes
`updateShapeSignature`: for a file whose signature was already computed, by another changed file's walk for example,
it now returns whether that signature changed instead of false. Before, a changed file that affects the global scope
invalidated every file only if its own visit computed its signature first. No baseline changes; two Go tests are new.

tsrs follows it in `affectedfileshandler.rs`: `get_files_affected_by` becomes `collect_files_affected_by` and
`collect_referencing_files`, which collect into one set for all changed files, and `update_shape_signature_with`
returns `is_changed_signature` for a file it already updated. tsrs already computed these signatures in parallel, and
keeps doing it its own way: the walk goes a level at a time with one emit per level, which runs each checker's files
on that checker's thread (`notes/perf-dev-loop.md`, item 8), so its parallelism is the checker count and Go's
goroutine cap has no counterpart. The collected files and the signatures are the ones any Go order gives. Because
tsrs visits the changed files in sorted path order, before this change it always missed the global-scope case when an
earlier changed file's walk reached a later one; Go missed it only when that walk won the race. `new_work_group` in
`tsrs_core` takes a concurrency like Go's (its sequential stand-in ignores it) and `snapshotfs.rs` passes 0 as Go now
does. `WorkGroupConcurrency` and the semaphore are not ported: Go's other callers (checker pool, file loader, binding,
diagnostics, emit, build orchestrator, incremental emit and snapshot) run on tsrs's own threads or sequentially, and
their change is a rename. Go's `TestWorkGroupConcurrencyLimit` checks real concurrency, which the sequential stand-in
does not have. The published pin is unchanged.

Go's two new tests are ported as `tsrs_incremental` integration tests (`affectedfileshandler_test.rs`). The handler is
private, so they run the same builds through the incremental program and read its testing data:
`update_shape_signature_cached_result` (a.ts and b.ts change, a.ts's walk reaches b.ts first, b.ts declares a global;
c.ts, which imports nothing, must get a computed signature and fresh diagnostics) fails before the change, and
`collect_files_affected_by_changed_default_library` passes before and after. All 27 `tsrs_incremental` integration
tests, warnings-denied Clippy and rustfmt on `tsrs_core`, `tsrs_incremental` and `tsrs_project`, and the source lint
pass. Against Go's `tsc` built at this commit, two scenarios run as successive `tsc -p` builds (the cached-result
test's three builds, and six builds of a chain and diamond of modules with declaration emit where two changed files'
walks overlap and one declares a global) print the same output and write the same build info (apart from `version`)
in tsrs and Go; with the old cached-result line restored, tsrs's third build of the first scenario differs. The
published Go compiler at the batch 2 pin wrote the same build info there too: in its race, b.ts's own visit came
first. No conformance, fourslash or Node API input changes, so the gate should show no pass-list
change there; upstream changes no tsc/tsbuild scenario baseline, so the scenario pass list should stay as it is (a
scenario of this global-scope shape could only gain).
Gate: `g64-cf567eb67`; results in the batch 3 gate table at the end of this file.

### 65. `1b86397ef5` — Fix AST optionality

Upstream `1b86397ef5651ec53c36e3e60409f8d86c24e004` (#65063) corrects which AST children the schema (`ast.json`) and
the JS API's types treat as optional. `CaseOrDefaultClause` splits into `CaseClause` (a required `Expression`) and
`DefaultClause` (no `Expression`), which share a new `CaseOrDefaultClauseBase` (statements, fallthrough flow node)
reached through a new `Node.CaseOrDefaultClauseData()` accessor. The children the parser leaves nil become optional
(`ExportAssignment.Type`, `PropertySignatureDeclaration.Type`/`Initializer`, `TaggedTemplateExpression.QuestionDotToken`,
`PropertyAssignment.Type`, `ShorthandPropertyAssignment.Type`, `JSDocTemplateTag.Constraint`,
`JSDocSeeTag.NameExpression`), and `NewArrowFunction` creates the `=>` token when given nil, so arrows the node builder
synthesizes now have one. Visible on the Node API: a default clause is encoded with its statements only (its child
mask bit 0 now means statements, not an absent expression), and `signatureToSignatureDeclaration(…, ArrowFunction)`
returns an arrow with an `equalsGreaterThanToken`. The SDK's generated AST code and tests follow. No compiler fixture or
baseline changes.

tsrs regenerates its AST from the same schema. `gen-ast.ts` gains Go's `CaseOrDefaultClauseData` accessor
(`case_or_default_clause_data()`), the arrow factory's token default (Go's generator special-cases `ArrowFunction` the
same way) and surface rows for the two clause structs; `nilable-fields.json` drops the stale
`CaseOrDefaultClause.Expression`, so `CaseClause.expression` is a required `P<Node>` as in Go (the parser always builds
one). The newly optional fields were already `Option` in tsrs (widened from the nil-field oracle), so no field type
changes. `ArrowFunction.equals_greater_than_token` stays `Option`: Go's factory takes nil and tsrs factory parameters
have the field's type; it is never nil after construction. The hand-written users follow Go: `Node::expression` and
`statement_list`, subtree facts, the binder (fallthrough flow node through the base, case expression bound only for a
`CaseClause`), the checker's fallthrough check, the parser, the printer, the CommonJS transform's top-level nested
clause visitor, folding and exhaustive-case completions; tsrs's own switch-exhaustiveness lint rule reads
`as_case_clause().expression`. As for every required child, the generated `CaseClause` visitor keeps the original
expression if a visitor drops it, where Go would pass nil. The API codec (`gen-codec.ts`) gives the two clauses
separate mask and decoder arms like Go's `encoder_generated.go`/`decoder_generated.go`. Its goldens are re-recorded
with Go's `tsc` and the SDK client built at this commit (`oracle.mjs`, `goprobe.sh`): one byte changes (the default
clause mask in `complex.ts`) in three encodings and three Go re-encodings, `get_index.txt` is unchanged. The probe
(`gen/goprobe/main.go`) needed Go's current `SourceFileParseOptions` fields to build again; the codec README still
names the old golden commit (README edits wait for a maintainer). The AST oracle's field tables are regenerated and the
binder oracle (Go and Rust) reads the fallthrough node through the base. The SDK copy is synced to this commit and
`npm/tsrs/UPSTREAM.json` records it; no patch is affected. Go's new `TestArrowFunctionToken` and
`TestClauseNodeAccessors` are ported as `tsrs_ast` integration tests, and the `CaseOrDefaultClause` row leaves the
factory-kind test as in Go. `printer_test.go`'s change has no counterpart (that Go test is not ported). `docs/AST.md`
is updated. No deviation from Go. The published pin is unchanged.

Locally `tools/gen-check.sh` reports no stale generated code, `sync-upstream.mjs --check --source-commit` matches all
205 files, all 33 `tsrs_ast` and 16 `tsrs_api_codec` integration tests pass (the codec's four golden tests fail
before the re-recording), as do the `tsrs_parser` and `tsrs_printer` integration tests and the switch-exhaustiveness
lint tests; warnings-denied Clippy on the nine touched crates and the source lint pass. The upstream Node API `sync`
suite at this commit passes against tsrs (546 of 546), including the seven new `AST property contracts` tests; the
synthesized-arrow one needs the factory's token. Two Go Fourslash runs, over the switch, case, folding and outlining
groups and over the missing-member, arrow, signature help and quick info groups, give 66 and 529 passed, none failed
(1 and 84 skipped by upstream), and 961 switch, arrow, CommonJS, hoisting and control-flow conformance variants show
no failure or crash with all baselines. The gate should show no pass-list change in either history or in the
tsc/tsbuild/watch scenarios, unchanged Fourslash results and, with `--node-api`, the SDK copy recorded at `1b86397ef`
and seven more passing `sync/ast` tests.
Gate: `g65-1b86397ef`; results in the batch 3 gate table at the end of this file.

### 66. `2d7625744f` — Compute CommonJSModuleIndicator in the parser

Upstream `2d7625744f33c6e0a3c943004d563052f52a2cce` (#65073) moves the detection of CommonJS JavaScript files from the
binder to the parser, so an unbound file already says whether it is a CommonJS module. The user-visible effect is in
program reuse: an edit to a CommonJS file that keeps it CommonJS now reuses the program (the language service's
single-file update and the `--watch` fast path) instead of rebuilding it, because the old program's bound file and
the new unbound one now agree. The parser records the first `require(...)` call or `module.exports`/`exports`
assignment or `Object.defineProperty(exports, …)` call it builds, notes only that the final tree needs a search when
the construct is inside JSDoc (only reparsed clones are bound), saves and restores both across speculative parses,
recomputes from the final tree after a top-level `await` reparse, rechecks a node the JSDoc reparser mutates, and keeps
the indicator only for files without ES module syntax. The binder no longer writes the field: it tracks the first
CommonJS construct its walk reaches (so the file symbol is still created there, keeping symbol order), asserts that
it agrees with the parser, and uses its own `isExternalOrCommonJSModule` for the file's module checks during binding.
No conformance baseline changes.

tsrs follows Go one to one. `tsrs_parser`: the `Parser` fields and `ParserState` mark/rewind copies,
`check_common_js_module_indicator` (called from `make_binary_expression`, the call-expression loop of
`parse_call_expression_rest` and `finish_mutated_node`), `find_common_js_module_indicator`,
`is_common_js_module_indicator`, and the `finish_source_file` and top-level-await reparse steps (parser_1.rs,
parser_3.rs, reparser.rs). The tsrs-only parse paths need nothing more: every file gets a fresh parser,
`rewind_keeping_nodes` (the await reparse) restores the fields like Go's `rewind`, and lazy declaration-file lists and
lazy JSDoc never contain JavaScript nodes. `tsrs_binder`: `seen_common_js_module_indicator`, the new
`set_common_js_module_indicator` with Go's assertion, the binder's `is_external_or_common_js_module`, and its three
callers plus the end-of-walk assertion (binder.rs). The `if !jsdoc {…} else {…}` in the parser check is written with
the branches swapped for Clippy's `if_not_else`; no other deviation from Go. Go's `TestCommonJSModuleIndicator` (21
cases) is ported as a `tsrs_parser` integration test and `TestUpdateProgramCommonJSFile` as a `tsrs_compiler` one
(`update_program_common_js_file`; before this change the new, unbound file never had an indicator, so its
first edit could not be reused). The published pin is unchanged.

Locally, both new integration tests pass, as do all `tsrs_parser`, `tsrs_compiler` `program_test` and `tsrs_project`
integration tests (163). The 969 test variants whose inputs include a JavaScript file (`@allowJs`/`@checkJs` or a
`.js`/`.cjs`/`.mjs`/`.jsx` unit), which cover the CommonJS, `module`, `moduleDetection` and top-level-await cases,
pass with all baselines in both the Go history and fast mode with canonical history, with no crash (so neither binder
assertion fires there). A scratch Go program built at this commit and the `ast_oracle` example print the same
indicator (node kind and range) for all 1,452 JavaScript units of those fixtures under the default, Force and JSX
module-detection options (999 of the 4,356 parses have one). The 275 Go Fourslash groups whose sources use
`require`, `exports.` or `module.exports` give 232 passed, none failed (43 skipped by upstream), with the reference
extracted at the batch pin (this commit changes no Fourslash test). Warnings-denied Clippy on `tsrs_parser`,
`tsrs_binder` and `tsrs_compiler`, rustfmt and the source lint pass. The gate should show no pass-list change in
either history and no change in the tsc/tsbuild/watch scenarios (Go's scenario baselines are unchanged; CommonJS
edits in watch mode now take the reuse path in both).
Gate: `g66-2d7625744`; results in the batch 3 gate table at the end of this file.

### 67. `6df5e729f9` — Fix call hierarchy file node paths

Upstream `6df5e729f907439a84a452054052fa189547ea0f` (#64108) changes how call hierarchy shows a file that calls a
function from its top level: the item's name is now the file's base name (`callers.ts` instead of
`/src/callers.ts`), and its detail is the file's directory, written relative to the innermost workspace folder that
contains it (prefixed with the folder's name when the client has more than one folder), or the absolute directory
when no folder contains it. As in VS Code's `asRelativePath`, a folder that is the directory itself does not count.
The server keeps the initialize request's workspace folders (or, without them, the workspace roots taken from
`rootUri`/`rootPath`, named by their base names) in a new session option that the language service reads through a
new `Host` method. Six call hierarchy baselines change and five new ones cover the workspace cases.

tsrs follows Go one to one: `WorkspaceFolder` and `Host::get_workspace_folders` (host.rs), the file branches of
`get_call_hierarchy_item_name` and `create_call_hierarchy_item` and the new `get_containing_workspace_folder`
(callhierarchy.rs, now a public module so the test can reach it), `SessionOptions::initial_workspace_folders`
(session.rs; the Node API session leaves it empty, as Go's does), the `Snapshot` host method (snapshot.rs), and the
folder list built in `handle_initialized` (server.rs). Go's `CaseSensitivity.ComparePaths`, `ContainsPath` and
`RelativePathWithinDirectory` map to `tspath::compare_paths` and `relative_file_path_from_directory`, as at the other
call sites. One tsrs-only guard: a workspace folder URI that `DocumentUri::check` rejects adds no folder, where Go
panics, matching what `get_initial_workspace_roots` already does. The LSP protocol generator now makes
`WorkspaceFolder::name` public (it was trimmed from the public surface while unused). Go's new
`TestGetContainingWorkspaceFolderCaseFolding` is ported as a `tsrs_ls` integration test (`file_rename_test.rs`, like
Go's file). The `refs_smoke` and `refs_smoke2` expectations, recorded from the Go server, are re-recorded with a Go
server built at this commit; the only change is the three file items (`b.ts` with detail `/`), and the recorder now
also maps the bare project directory, which Go now reports as a detail, to `/`. The published pin is unchanged.

Locally, the 40 Go Fourslash call hierarchy groups (`^TestCallHierarchy`, with the reference extracted at this
commit) all pass, including `TestCallHierarchyFile` and the five `TestCallHierarchyFileWorkspace` cases (root URI,
folder equal to the directory, two folders with a wrong root URI, nested folders, a root outside the project). All
82 `tsrs_ls` and 72 `tsrs_lsp` integration tests pass; warnings-denied Clippy on `tsrs_ls`, `tsrs_project`,
`tsrs_lsp`, `tsrs_lsproto` and `tsrs_api`, the source lint and a rerun of the LSP protocol generator (no further
change) pass. No compiler code changes, so the gate should show no pass-list change in either history or in the
tsc/tsbuild/watch scenarios; with `--fourslash` it should gain `TestCallHierarchyFileWorkspace` and its five subtests
(new upstream) and keep `TestCallHierarchyFile` and the other call hierarchy groups whose baselines changed passing.
Gate: `g67-6df5e729f`; results in the batch 3 gate table at the end of this file.

### 68. `f0accfdfe0` — Use SymbolTables instead of maps for member layouts

Upstream `f0accfdfe02cb199b0f6c8ccab68e3419f33862a` (#65093) changes the member order of classes and interfaces: a
member layout (entry 09) no longer sorts its members (declared ones first, each part in declaration order) but keeps
them as they are added, the type's own named members in declaration order and then each base type's layout in turn
(a name in several bases comes from the first). So an interface that only inherits (`interface C<T> extends B<T> {}`) lists `B`'s
own members before `A`'s, and issue #65052 is fixed: the new fixture `inheritedMemberOrder` reports
`own, inherited` instead of `inherited, own` in TS2739, and `C<{ a: string }>` is no longer accepted where
`C<{ a: string; b?: number }>` is expected (the same assignment of `B`s was already an error); the implement-interface
code fix of `codeFixClassImplementDeepInheritance` now adds `e f a b d c` instead of `c a b d e f`. The layout's
member map and sorted `MemberInfo` list become one `SymbolTable` (an entry's position is its slot) plus `baseIndices`,
built in a reused scratch table with the new `SymbolMap.AddIfAbsent` and `Clear`. `getNamedMembers` drops its
container argument and the declared-members-first split (`isDeclarationContainedBy` goes), so the anonymous type of a
class (its static side, with inherited statics) sorts all its members together, and `resolveAnonymousTypeMembers`
sets those members once, after adding the inherited statics, and stores index infos and signatures only when there
are some. `SymbolMap` exports `Find`/`KeyAt`/`SymbolAt`, and its `Clone` builds an index only past the linear limit.

Entry 09 had mapped `memberInfoMap` to a `SymbolTable` whose entry positions were the slot indexes, beside a sorted
`MemberInfo` slice; tsrs now follows Go exactly. `MemberLayout` (types.rs) holds `members` and `base_indices` and
`MemberInfo` is gone; `get_member`, `get_property_at`, `get_properties`, `has_properties`, `peek_member_hashed` and
`LazyState::get_slots` read them; `create_member_layout` (checker_09.rs) adds members to `Checker::layout_members` /
`layout_base_indices` (replacing `layout_member_infos`) with `insert_if_absent`, walks each base layout by position,
clones the table into the layout and clears the scratch; `get_layout_properties_of_type`,
`propagate_resolved_declared_members`, the augment-name filter and the spread sizing in checker_07.rs follow;
`get_named_members` (checker_11.rs) and its callers in checker_12.rs and services.rs drop the container; and
`resolve_anonymous_type_members` (checker_10.rs) is reordered as Go's. `tsrs_ast` gains `SymbolTable::clear` (Go
`Clear`: keeps the entry buffer, drops the index and key filter, so a refilled small table and its clone are linear as
in Go) and `symbol_at` (Go `SymbolAt`); `Find` and `AddIfAbsent` already had counterparts (`index_of_hashed`,
`insert_if_absent`), and Go's other `SymbolMap` changes (index kept on `Delete`, reused on rebuild, `Keys`/`Values`
without `All`) change no lookup or order. The order also reaches the Node API: Go's `getPropertiesOfType` for
`string` (the `properties.empty` shape) now lists `String`'s late-bound `[Symbol.iterator]` member last, after the
members of every lib file, where the sorted layout put it between `sup` and `padStart`; tsrs answers the same. That
response, recorded from Go's API session built at this commit (the `regen.sh` probe, run from a copy of this commit's
`tsc` since `ts-ref` is shared), is the new override `go_shapes_f0accfdf_layouts.jsonl`, read after the 6b2907c5 one
in `session_tests.rs`; the other 83 shape, 71 probe and 17 flags responses recorded at this commit equal those at its
parent. `crates/tsrs_api/src/checker/README.md` still lists only the two older override files (READMEs wait for a
maintainer). No deviation from Go. The published pin is unchanged.

Locally `inheritedMemberOrder` passes its error, `.types`, `.symbols` and `.js` baselines in Go history and fast mode
(`TSRS_FAST=1`); tsrs built before the change gave the old TS2739 order and missed the `wideC` error, as Go before
this commit does. The 2,397 compiler and conformance variants matching class, interface, inherit, extend, implement,
mixin, base type, layout, lazy, weak type, missing property or discriminant pass every baseline kind they have in
both modes. With the Go Fourslash reference extracted at this commit, the 488 code fix, missing-member, inheritance,
implement, override, class completion, mixin and class/interface quick info groups give 438 passed, none failed and 50
skipped (upstream's skips); `TestCodeFixClassImplementDeepInheritance` fails against the batch pin's expectation.
Single-threaded on typeorm (3,372 files, no `node_modules`), Go's tsc built at the parent and at this commit and tsrs
before and after print the same diagnostics, and both gain 11 Symbols (Go 351,416 to 351,427; tsrs the same, and
351,340 to 351,351 with `--fast`) with Types and Instantiations unchanged in both (Go 197,508 and 320,622; tsrs
194,526 and 314,328); on the benchmark suite's Compiler solution no counter moves in either. A new `tsrs_ast` test
refills a cleared table past the linear limit. The `tsrs_ast` (34), `tsrs_checker` (25) and `tsrs_api` (138)
integration tests, all 89 regressions, warnings-denied Clippy and rustfmt on the three crates and the source lint pass.
The first gate run (`g68-f0accfdfe`) passed every stage except the workspace tests, which stopped at
`session_responses_match_go_with_overrides` (`properties.empty`, before the new override); since cargo stops at the
first failing test binary, the `tsrs_ls`, `tsrs_lsp`, `tsrs_lint`, `tsrs_compiler`, `tsrs_execute`,
`tsrs_incremental`, `tsrs_project` and `tsrs_transformers` integration tests were run locally and pass, as do all but
four of `tsrs_cli`'s, which are path tests that cannot pass on macOS (a lone-surrogate file name the file system
refuses, and a temporary directory reported through `/private/var`). The gate should show `inheritedMemberOrder`
gained in the error, `.types`, `.symbols` and `.js` lists of both histories, no other pass-list change, unchanged
tsc/tsbuild/watch scenarios, with `--fourslash` the same pass list (`TestCodeFixClassImplementDeepInheritance`
passing against its new expectation), and with `--node-api` the SDK tests passing for both the Go oracle and tsrs.
Gate: `g68-f0accfdfe`; results in the batch 3 gate table at the end of this file.

### 69. `adbf95d2b3` — Reject malformed API string table offsets

Upstream `adbf95d2b3a3cca32465dc761e18eef654f8ecdd` (#65285) makes the Node API's AST decoder (used by `printNode`
and `formatNodeForInsertion` on client-encoded trees) return an error instead of panicking or reading past its
section when a string index or offset pair is bad: `getString` now checks the index's offset pair against the
string offsets section (`invalid string index N: offset pair exceeds string offsets section`) and the pair against
the string data section, which now ends at the extended data offset instead of the end of the buffer (`invalid
string offsets for index N: [start:end] exceeds string data length L`); every caller (the generated
`createStringNode`, the source file, template and literal extended-data readers) passes the error up. Go's encoder
generator changes only the Go output.

tsrs's decoder already bounds-checked these reads, but let a string run past the string data section into the
extended data and node records, and used its own wording. `Decoder::get_string` (decoder.rs) now follows Go: 64-bit
offset arithmetic, a new `all_string_data` slice (`strData..extData`) as the bound, and two new `DecodeError`
variants, `InvalidStringIndex` and `InvalidStringOffsets`, whose text is Go's. Its callers and the generated
`create_string_node` already propagated errors, so `gen-codec.ts` output is unchanged. tsrs keeps its extra WTF-8
check on the bytes (`InvalidString`). No deviation from Go beyond what was there: Go wraps the error with `at node
N (kind K): ` and tsrs wraps only tree errors that way. No SDK change. The published pin is unchanged.

Go's two new tests are ported to the codec's integration tests (`decode_nodes_rejects_invalid_string_offsets`,
`decode_nodes_rejects_invalid_string_indices`): four corrupted offset pairs of an encoded identifier (reversed, past
the string data, past the buffer, start past the buffer) and, for ten node kinds, each string index the node reads.
Both fail on the decoder before this change (wording, and the past-string-data pair decoded) and pass after. All 18
`tsrs_api_codec` integration tests (Go decode/re-encode and printNode parity goldens included), warnings-denied
Clippy and rustfmt on `tsrs_api_codec`, the source lint and a rerun of the codec generator pass. No compiler code
changes, so the gate should show no pass-list change in either history or in the tsc/tsbuild/watch scenarios, and
with `--node-api` unchanged Node API results.
Gate: `g69-adbf95d2b`; results in the batch 3 gate table at the end of this file.

### 70. `9286e17337` — Fix inline JSDoc links in optional type positions

Upstream `9286e1733771ca1496d0c4bf8a77aa50501f1ae6` (#64732) stops the JSDoc parser from reading an inline link
such as `{@link C}`, `{@linkcode C}` or `{@linkplain C}` as a type annotation when it sits where a tag's optional
type goes, so `@throws {@link C}` and `@returns {@link C}` keep the link in the tag's description (hover shows it and
go-to-definition on `C` works) instead of producing a broken type expression. Go moves the "not a link" lookahead
that `parseParameterOrPropertyTag` already did for the name-first `@param value {@link C}` form into
`tryParseTypeExpression`, so every caller (`@param`/`@property` in both positions, `@returns`, `@throws`,
`@typedef`) gets it.

tsrs follows the same move in `crates/tsrs_parser/src/jsdoc.rs`: `try_parse_type_expression` now parses a type
expression only when `look_ahead(|p| p.parse_jsdoc_link_prefix().is_none())`, and `parse_parameter_or_property_tag`
drops its own copy of that check. No deviation from Go. No AST shape, generated code or SDK change. The published
pin is unchanged.

Go's two new parser tests are ported to `crates/tsrs_parser/tests/integration/parser_test.rs`
(`test_jsdoc_inline_links_in_optional_type_positions`: for `@throws`, `@returns` and `@param value` with each link
kind, no type expression and one link of the right kind in the comment; `test_jsdoc_types_in_optional_type_positions`:
`{C}` in the same positions is still a type). The link test fails on the parser before this change and passes after;
all 12 `tsrs_parser` integration tests, warnings-denied Clippy and rustfmt on `tsrs_parser` pass. Run locally at this
upstream commit: Go's new fourslash test `TestJsdocInlineLinksInTypePosition` (hover and go-to-definition baselines)
passes, as do the 118 non-skipped Go fourslash tests that use `{@link`, `@throws` or typed `@param`/`@returns` tags;
the 287 conformance fixtures matching jsdoc/link/throws/returnTag/paramTag pass every compared baseline with no
failures. No upstream compiler fixtures change, so the gate should show no conformance or tsc/tsbuild/watch pass-list
change in either history, and with `--fourslash` one gained test, `TestJsdocInlineLinksInTypePosition`.
Gate: `g70-9286e1733`; results in the batch 3 gate table at the end of this file.

### 71. `ce22b000c6` — Erase types in preserved const enum initializers

Upstream `ce22b000c6c74465c5408227c888bb871225c629` (#65279) strips TypeScript-only syntax (`as`, `<T>` casts, `!`,
`satisfies`) from the member initializers of a `const enum` that is emitted because of `preserveConstEnums` or
`isolatedModules`, so the emitted enum reads `Token["Word"] = "word"` instead of carrying `"word" as string` into the
JavaScript. Go's type eraser used to return every const enum untouched; it now still does that when const enums are
not preserved, but when they are it rebuilds the declaration with its modifiers (keeping `const`, which the runtime
syntax transform checks) and name as they are and only the members visited.

tsrs follows the same change in the `EnumDeclaration` arm of `TypeEraserTransformer::visit_worker`
(`crates/tsrs_transformers/src/tstransforms/typeeraser.rs`), via `update_enum_declaration` with the members passed
through `visit_nodes`. No deviation from Go. No checker, generated code or SDK change. The published pin is
unchanged.

Validation: upstream's two new compiler fixtures, `constEnumInitializerTypeErasure` (`preserveConstEnums` true and
false) and `constEnumInitializerTypeErasureIsolated`, pass all three variants on errors and JS (types and symbols are
off via `@noTypesAndSymbols`); before this change the `preserveconstenums=true` and `Isolated` JS baselines fail.
All 312 compiler and conformance variants whose names contain "enum" pass or skip with no failures on the JS
baselines, and the `tsrs_transformers` integration tests, warnings-denied Clippy and rustfmt on `tsrs_transformers`
pass. Expected at the gate: in both histories, three gained variants in the diagnostics and JS pass lists (the new
fixtures), no losses, and no tsc/tsbuild/watch scenario change.
Gate: `g71-ce22b000c`; results in the batch 3 gate table at the end of this file.

### 72. `fcf9a048af` — Report strict-mode errors for class names eval and arguments

Upstream `fcf9a048aff03620686bb1974c9d3b8544fdb84a` (#64682) reports TS1210 ("Code contained in a class is evaluated
in JavaScript's strict mode which does not allow this use of '{0}'") on a class declaration or class expression named
`eval` or `arguments`, in TypeScript and JavaScript files and whether or not the file is otherwise in strict mode,
because class code is always strict. Ambient classes (`declare class eval {}`) are not reported. Go's binder now calls
`checkStrictModeEvalOrArguments` on the class name at the top of `bindClassLikeDeclaration` unless the node is
ambient, and `getStrictModeEvalOrArgumentsMessage` picks the class message when the node itself is class-like, not
only when it is inside a class.

tsrs makes the same two changes in `crates/tsrs_binder/src/binder.rs` (`bind_class_like_declaration` and
`get_strict_mode_eval_or_arguments_message`). No deviation from Go. No checker, generated code or SDK change. The
published pin is unchanged.

Validation: upstream's two new compiler fixtures, `strictModeEvalOrArgumentsInClassName` (declarations, an
expression, an ambient class and a checked JS file in strict mode) and `strictModeEvalOrArgumentsInNonStrictScript`
(a non-strict script), pass every compared baseline in the default run and in fast mode with canonical history;
before this change tsrs reported none of their eight TS1210 errors. No other upstream fixture, tsrs test or Go
fourslash test names a class `eval` or `arguments`. Warnings-denied Clippy and rustfmt on `tsrs_binder` pass.
Expected at the gate: in both histories, two gained variants (the new fixtures) in each of the diagnostics, types,
symbols and JS pass lists, no losses, and no tsc/tsbuild/watch scenario change.
Gate: `g72-fcf9a048a`; results in the batch 3 gate table at the end of this file.

### 73. `bc4b3037a7` — Erase decorated abstract properties under experimentalDecorators with define semantics

Upstream `bc4b3037a731fe32a7a562ba041a73061890a5fa` (#64982) stops emitting a class field for an `abstract` property
that has a legacy decorator when `experimentalDecorators` and `useDefineForClassFields` are on: the decorator call
(`__decorate([dec], Base.prototype, "data", void 0)`) is still emitted, but `Base` no longer gets a `data;` field that
would shadow what the decorator defined on the prototype, and a computed name such as `[sym]` is passed straight to
`__decorate` as it already was for a `declare` property. Go's type eraser keeps a decorated `declare`/`abstract`
property for the decorator transform, and the rebuilt node lost the `abstract` modifier, so the decorator transform
kept it as a field; the type eraser now marks that rebuilt node `NodeFlagsAmbient` when it was abstract rather than
declared, and the decorator transform already erases ambient-flagged properties and skips the temporary for their
computed names.

tsrs makes the same change in the PropertyDeclaration arm of the type eraser
(`crates/tsrs_transformers/src/tstransforms/typeeraser.rs`); the decorator transform already matched Go. No deviation
from Go. No checker, generated code or SDK change. The published pin is unchanged.

Validation: upstream's two new compiler fixtures, `legacyDecoratorAbstractPropertyDefine` (a decorated abstract
property overridden by a `declare` property in a subclass) and `legacyDecoratorAbstractComputedProperty` (decorated
abstract properties with a unique-symbol and a string-literal computed name), pass errors and JS in the default run
and in fast mode with canonical history (types and symbols are off via `@noTypesAndSymbols`); before this change both
JS baselines fail. All 689 compiler and conformance variants whose names contain "decorat" pass or skip with no
failures on the JS baselines, and the `tsrs_transformers` integration tests, warnings-denied Clippy and rustfmt on
`tsrs_transformers` pass. Expected at the gate: in both histories, two gained variants in the diagnostics and JS pass
lists (the new fixtures), no losses, and no tsc/tsbuild/watch scenario change.
Gate: `g73-bc4b3037a`; results in the batch 3 gate table at the end of this file.

### 74. `e3d3877568` — Make index signature declarations without a type annotation an implicit any

Upstream `e3d38775689caae56080cc74d6c77949aeb91dfb` (#65283) stops rejecting an index signature with no type
annotation (`interface I { [key: string]; }`): the grammar error TS1021 "An index signature must have a type
annotation." is removed, the signature's value type is `any` as before, and under `noImplicitAny` the checker now
reports the new TS7062 "Index signature, which lacks type annotation, implicitly has an 'any' type." on the
signature, next to the call and construct signature cases in `checkSignatureDeclaration`. The schema (`ast.json`)
marks `IndexSignatureDeclaration.Type` optional, so the JS API types `type` as optional and its factory takes it as
an optional argument; the 13 runtime locale archives are regenerated without TS1021 (the handbacks keep it).

tsrs makes the same two checker changes (`check_grammar_index_signature_parameters` in `grammarchecks.rs` drops the
TS1021 check; `check_signature_declaration` in `checker_02.rs` gains the `IndexSignature` arm), and
`tools/gen-check.sh --write` regenerates `crates/tsrs_diagnostics/src/generated.rs` (TS1021 out, TS7062 in, still
2,230 messages). The schema change needs no Rust change: the field was already `Option` (widened from the nil-field
oracle), and the AST, codec and AST-oracle generators produce no diff. The 13 `<locale>.json.gz` archives are copied
from upstream byte for byte (all 26 locale files again match upstream's blobs), and the `--locale` row of
`docs/COMPATIBILITY.md` now names this commit as the archives' source; `tools/gen-diagnostics/README.md` still names
`2567eb917` (README edits wait for a maintainer). The SDK copy is synced to this commit and `npm/tsrs/UPSTREAM.json`
records it; no patch is affected. No language service code fix handles either code. No deviation from Go. The
published pin is unchanged.

Validation: the new upstream fixture `indexSignatureMissingType` (both `noImplicitAny` variants: missing types in an
interface, a class, a type literal and number/symbol/template keys, reads and writes through them, declaration emit,
and the other index-signature grammar errors still reported) and the 14 compiler and conformance fixtures whose
errors baselines change (`arraySigChecking`, `giant`, `indexSignatureMustHaveTypeAnnotation`,
`indexSignatureTypeCheck`, `indexSignatureTypeCheck2`, `indexSignatureWithoutTypeAnnotation1`, `indexTypeCheck`,
`indexWithoutParamType`, `indexerConstraints2`, `parserIndexSignature6`/`7`/`8`/`11`, `parserObjectType6`) pass every
compared baseline in the default run and in fast mode with canonical history; without the checker change all 16
fail their errors baselines (types, symbols and JS already passed). All 371 variants whose names contain "index",
"parserObjectType" or "giant" pass or skip in both modes. The upstream Node API `sync/ast` suite at this commit passes
against tsrs (125 of 125, including the new "index signatures allow an omitted type"), `sync-upstream.mjs --check`
matches all 205 files, `tools/gen-check.sh`'s locale check validates the 13 pairs, and the `tsrs_diagnostics`
integration tests, warnings-denied Clippy on `tsrs_checker` and `tsrs_diagnostics`, and the source lint pass.
Expected at the gate: in both histories, two gained variants (the new fixture) in each of the diagnostics, types,
symbols and JS pass lists, no losses, a clean generated-code stage, no tsc/tsbuild/watch scenario change and, with
`--node-api`, the SDK copy recorded at `e3d387756` with one more passing `sync/ast` test.
Gate: `g74-e3d387756`; results in the batch 3 gate table at the end of this file.

### 75. `86b1f67e62` — Retain configured projects for API-opened files on closeProjects

Upstream `86b1f67e627e164568e50aff08bd5ac49645b1bf` (#65160) stops an API `closeProjects` change from closing a
configured project that is still the default project of a file an API client opened: before, opening a project and a
file in it, then closing only the project, deleted the project even though the file stayed open. `HandleAPIRequest`
now walks the API-opened files after the overlays and drops each one's default configured project from the set of
projects to close. tsrs makes the same change in `handle_api_request`
(`crates/tsrs_project/src/projectcollectionbuilder.rs`), the new loop sitting between the overlay loop and the
deletes, as in Go; the API-opened files are copied out of the `RefCell` before the lookups, as the builder's cleanup
already does. No deviation from Go. The published pin is unchanged.

Validation: Go's new `TestGetCurrentLanguageServerSnapshotCloseProjectRetainsProjectForOpenFile` is ported to
`session_apistate_test.rs` (open a project and a file in it, close the project, the configured project is still
loaded); it fails without the builder change and passes with it. The `tsrs_api` session integration tests (41) and
all 163 `tsrs_project` integration tests pass, as do warnings-denied Clippy on `tsrs_project` and `tsrs_api`, rustfmt
and the source lint. No compiler, checker or language service code changes and upstream adds no fixtures, so the gate
should show no conformance pass-list change in either history, no tsc/tsbuild/watch scenario change, one more
workspace test and, with `--node-api`, an unchanged upstream and parity Node API result (the SDK copy is untouched).
Gate: `g75-86b1f67e6`; results in the batch 3 gate table at the end of this file.

### 76. `9aaf14873a` — Remove unused parameters from recursive functions

Upstream `9aaf14873ad3e123faa253c5ce486cab2500a3a5` (#65129) drops parameters that recursive functions only passed
to themselves, with no change in behavior: `getIterationTypesOfIterableWorker` loses `noCache`, and in the language
service `getExhaustiveCaseSnippets` loses its compiler options (and the unused emit-target local),
`typeNodeToExpression` loses `target`, and `entityNameToExpression` loses `target` and `quotePreference`. tsrs had
the same parameters, each marked with an `only_used_in_recursion` Clippy exception that pointed at the Go signature,
so it makes the same removals: `get_iteration_types_of_iterable_worker` in `crates/tsrs_checker/src/checker_03.rs`,
and `get_exhaustive_case_snippets`, `type_node_to_expression` and `entity_name_to_expression` in
`crates/tsrs_ls/src/completions_4.rs` with the caller in `completions_2.rs`. Both Clippy exceptions go away with the
parameters. No deviation from Go. The published pin is unchanged.

Validation: locally, the 246 compiler and conformance variants whose names contain "forOf", "iterable" or "iterator"
pass or skip every compared baseline in the default run and in fast mode, the 14 Go `TestExhaustiveCaseCompletions*`
fourslash tests pass through `tools/go-fourslash/run.mjs`, and warnings-denied Clippy on `tsrs_checker` and
`tsrs_ls`, rustfmt and the source lint pass. Upstream adds no fixtures or tests, so the gate should show no
conformance pass-list change in either history, no tsc/tsbuild/watch scenario change and, with `--fourslash`, an
unchanged fourslash result.
Gate: `g76-9aaf14873`; results in the batch 3 gate table at the end of this file.

### 77. `b5f1effdc2` — Add `--disableDynamicImportExtensionRewriting`

Upstream `b5f1effdc23781f8ff8b0e3b9f0f1dd760a176cd` (#65289) adds the boolean compiler option
`disableDynamicImportExtensionRewriting` (category Modules, message TS6810; it affects semantic diagnostics, emit and
build info). With `rewriteRelativeImportExtensions` on, it stops the runtime rewrite of non-literal `import()` and
`require()` specifiers: the call is left as written, no `__rewriteRelativeImportExtension` helper is emitted, and the
checker no longer asks for that helper (so `importHelpers` no longer reports a missing or outdated tslib for such
calls). Literal specifiers are still rewritten, and `rewriteModuleSpecifier` now also rewrites no-substitution
template literals (`` import(`./a.ts`) `` becomes `` import(`./a.js`) ``, keeping the template form), with or without
the new option. `tsc --help --all` lists the option, and the SDK's JSON schemas and option types gain it.

tsrs follows it: `CompilerOptions` gains `disable_dynamic_import_extension_rewriting` in Go's field position (after
`remove_comments`, so build info and `--showConfig` list it where Go does), with the parser arm, the reflective field
list (`for_each_compiler_options_field`, which drives option comparison, build info, merging and the API JSON) and the
`serialize_compiler_options` entry; the test runner's `compilerVaryBy` inventory adds it. The checker's
`check_import_call_expression` and `check_call_expression` (`checker_04.rs`) and the ES module and CommonJS
transformers' `visit_call_expression` (`esmodule.rs`, `commonjsmodule_4.rs`) gain Go's conditions,
`visit_import_call_expression` tests `is_string_literal_like`, and `rewrite_module_specifier` (`utilities.rs`)
accepts template literals and rebuilds them with their template flags. `tools/gen-diagnostics/gen.mjs` adds TS6810
(2,231 messages); `declscompiler.rs` is regenerated with `gen_decls.mjs --model` by hand, since
`tools/port/generated.mjs` refuses to run while ts-ref is ahead of the pin (`declsbuild.rs`, the generated tsconfig
tests and the API method inventory are unchanged; `tools/gen-check.sh --write` changes nothing more). The SDK copy is
synced to this commit and `npm/tsrs/UPSTREAM.json` records it; no patch is affected. Go's new
`TestDisableDynamicImportExtensionRewritingInvalidation` is ported to `compileroptions_test.rs`. No deviation from
Go. The published pin is unchanged.

Validation: the two new upstream fixtures (`disableDynamicImportExtensionRewriting`, six variants over `module`
commonjs/esnext/preserve, and `disableDynamicImportExtensionRewritingImportHelpers`, two variants, the `false` one
with TS2343/TS2354 helper errors) and the renamed `rewriteRelativeImportExtensionsDynamicImportCjs` (now two
variants, with a template-literal import) pass errors and JS baselines (types and symbols are off in all three), and
all 42 variants of the fixtures that set `rewriteRelativeImportExtensions` pass or skip (13 content-mapper skips) in
the default run and in fast mode. The Go `TestTscCommandline` scenarios dumped at this commit replay with the same
known failures (the help, locale and `--init` scenarios, `help-all` among them, print tsrs's own output).
The 65 `tsrs_tsoptions` integration tests, `sync-upstream.mjs --check` (205 files), warnings-denied Clippy on the six
touched crates, rustfmt and the source lint pass. Expected at the gate: in both histories, the errors and JS pass
lists gain the ten new variant names and lose `compiler/rewriteRelativeImportExtensionsDynamicImportCjs`, which
upstream renames into its two variants; types and symbols lists unchanged; no tsc/tsbuild/watch scenario change; and,
with `--node-api`, the SDK copy recorded at `b5f1effdc` with unchanged upstream and parity results.
Gate: `g77-b5f1effdc`; results in the batch 3 gate table at the end of this file.

### 78. `ce8b744a00` — Resolve relative content mapper packages, always resolve from the config that declares the mapper

Upstream `ce8b744a00ec47dc5d0e76d19423cc0a3084916d` (#65105) lets a `contentMappers` entry name its package by a
relative or absolute directory path (`./mapper`, `../mapper`, `.\mapper`, `/opt/mapper`, `C:\mapper`) as well as by a
package name looked up in `node_modules`, and resolves every mapper package from the config file that declares the
list: a list inherited through `extends` now resolves both kinds from the extended config's directory, not from the
extending config's. The language server, which loads mapper packages only from inside its workspace folders, now also
accepts a package whose directory (before symlinks) is inside a workspace folder, not only one under a `node_modules`
directory there.

tsrs follows it. `Resolver::resolve_package_directory` (`crates/tsrs_module/src/resolver.rs`) resolves a relative or
rooted name to the directory it names when that exists, with Go's symlink handling (the logical path goes in
`original_path`); the program's package.json dependency lookup in `program.rs` calls it too, as in Go. In
`crates/tsrs_tsoptions/src/tsconfigparsing.rs`, `ParsedTsconfig` and `ExtendsResult` gain `content_mappers_config_file`:
both own-config parsers set it, it travels with an inherited `contentMappers` list, and
`parse_json_config_file_content_worker` resolves the mappers from it (falling back to the config file name, then
`<base>/tsconfig.json`, as before). One adaptation: Go's `ParseExtendedConfig` passes the extended config's full name,
while tsrs's `parse_extended_config` passes its base name with its directory as the base path, so the new helper
`declaring_config_file` joins and normalizes them (an empty name stays empty); this also normalizes the main config's
name, as Go's rooted path is. `ConfigFileRegistryBuilder::is_content_mapper_package_allowed` (`crates/tsrs_project`)
checks the package directory against the workspace roots before the `node_modules` check. The `contentmappers.rs`
comment follows Go's, and `docs/LSP.md` and `docs/COMPATIBILITY.md` describe the new rule. No deviation from Go. The
published pin is unchanged.

Validation: Go's new tests are ported: `TestResolveContentMapperManifestPaths` (eight path forms, each denied then
allowed) and `TestResolveContentMapperManifestMissingPaths` (six) to `tsrs_tsoptions`'s `contentmappers_test.rs`,
`TestInheritedContentMapperPackagePathIsResolvedFromDeclaringConfig` (both parse APIs) to `tsconfigparsing_test.rs`,
and the three new `TestContentMapperPackageMustBeInWorkspace` cases and
`TestRelativeSymlinkedContentMapperPackageManifestChangeReloadsConfig` to `tsrs_project`'s `contentmapper_test.rs`. The
three tsoptions tests fail without the resolver and parser changes, and the workspace test fails on "directory mapper
in workspace" without the registry change. Locally, the `tsrs_tsoptions` (68, 1 ignored) and `tsrs_module` (45, 1
ignored) integration tests, the 23 `tsrs_project` and 12 `tsrs_compiler` content-mapper tests,
`tools/contentmapper-e2e.sh` (both cases), the 58 Go `TestContentMapper*` fourslash groups through
`tools/go-fourslash/run.mjs`, warnings-denied Clippy on `tsrs_module`, `tsrs_tsoptions` and `tsrs_project`, rustfmt and
the source lint pass; the 28 `contentMapper` conformance variants stay skipped (the runner skips `runExternalCode`
fixtures). Upstream changes no fixtures or baselines, so the gate should show no conformance pass-list change in either
history, no tsc/tsbuild/watch scenario change and, with `--fourslash`, an unchanged fourslash result.
Gate: `g78-ce8b744a0`; results in the batch 3 gate table at the end of this file.

### 79. `e2bc2bcb83` — Preserve single evaluation of wrapped compound assignment targets

Upstream `e2bc2bcb838e60fd44c02f0b224b8201a4d7ff5b` (#65297) fixes downlevel emit of `**=` (below ES2016) and of
`||=`, `&&=` and `??=` (below ES2021) when the target is wrapped in a type-only expression such as `x!`, `x as T`,
`x satisfies T` or `<T>x`: the object and element expressions of `getObject()[++key]!` are now captured in temporaries
and evaluated once, as for an unwrapped target, instead of being emitted twice. Both transforms now strip parentheses
and partially emitted expressions (what the type eraser leaves for those wrappers) from the visited left operand,
where they stripped only parentheses (logical assignment) or nothing (exponentiation). The exponentiation transform
also hoists the shared temporary for property and element access, and uses `super` directly instead of copying it into
a temporary, so `super.x **= 2` emits `super.x = Math.pow(super.x, 2)` and parenthesized targets lose their redundant
parentheses.

tsrs makes the same changes in `visit_exponentiation_assignment_expression`
(`crates/tsrs_transformers/src/estransforms/exponentiation.rs`) and `visit_binary_expression`
(`crates/tsrs_transformers/src/estransforms/logicalassignment.rs`). No deviation from Go. Emit only: no checker,
generated code or SDK change. The published pin is unchanged.

Validation: upstream's new compiler fixture `compoundAssignmentWithTypeOnlyExpressions` (targets es2015, es2020 and
es2021; types and symbols off) and the two changed conformance baselines
`compoundExponentiationAssignmentLHSIsReference` and `compoundExponentiationAssignmentLHSIsValue` pass errors and JS in
the default run and in fast mode; without this change the es2015 and es2020 variants and both conformance baselines fail
JS. All 148 compiler and conformance variants whose names mention exponentiation, logical, compound or nullish
assignment, or super property or element access pass or skip with no JS failures, and the `tsrs_transformers`
integration tests, warnings-denied Clippy, rustfmt and the source lint pass. Expected at the gate: in both histories,
three gained variants (the new fixture) in the diagnostics and JS pass lists, no losses, and no tsc/tsbuild/watch
scenario change.
Gate: `g79-e2bc2bcb8`; results in the batch 3 gate table at the end of this file.

### 80. `b8cc69cf11` — Respect parameter-initializer scope for body function declarations

Upstream `b8cc69cf11c16a6619fca778d1bb292b5431d9c7` (#65299) makes a name in a parameter initializer skip function
declarations in the function body, as it already skipped body variables: in `function read(value = styles.root) {
function styles() {} }` the initializer now resolves `styles` to the outer `const` instead of the inner function, and
`function f(value = missing) { function missing() {} }` now reports TS2304 "Cannot find name 'missing'". The name
resolver's function-like scope check applies `useOuterVariableScopeInParameter` when the looked-up symbol is a
function as well as a variable (meaning `Variable | Function` instead of `Variable`).

tsrs makes the same one-line change in `NameResolver::resolve` (`crates/tsrs_binder/src/nameresolver.rs`), with
upstream's comment. No deviation from Go. Name resolution only: no emit, generated code or SDK change. The checker
creates the same types and symbols as Go for the new fixture, so the Types and Symbols counters move with Go's. The
published pin is unchanged.

Validation: upstream's new compiler fixture `defaultParameterBodyFunctionScope` passes errors, types, symbols and JS
in the default run and in fast mode; without this change it fails errors, types and symbols. All 1069 compiler and
conformance variants whose names mention parameters, initializers, scope, shadowing or hoisting pass or skip with no
failures (errors, types, symbols, JS), and warnings-denied Clippy on `tsrs_binder`, rustfmt and the source lint pass.
Expected at the gate: in both histories, one gained variant (the new fixture) in the diagnostics, types, symbols and JS
pass lists, no losses, and no tsc/tsbuild/watch scenario change.
Gate: `g80-b8cc69cf1`; results in the batch 3 gate table at the end of this file.

### 81. `ead7bceebb` — Flip files from CRLF to LF

Upstream `ead7bceebb0c069e9fd4b0a46a1972c910946810` (#64046) converts the repository's text files from CRLF to LF and
has git keep them that way (`.gitattributes` `* text=auto eol=lf`, `tsc/testdata/**` left byte for byte, and a new
`.editorconfig`). What reaches tsrs's output is the bundled lib text: each lib file loses the extra blank line after
the copyright notice (`generate.go` now requires the notice followed by exactly one blank line, and drops its
LF-only and final-newline checks), so every lib position after the header moves up one line and one byte, and the
lib files' content hashes change. Three lib files (`lib.es2026.iterator.d.ts`, `lib.es2026.json.d.ts`,
`lib.esnext.iterator.d.ts`) are also reformatted (a `;` after the last member of an inline type literal, a
conditional type and an intersection split over lines), with the same declarations. Five call hierarchy Fourslash
baselines move their lib line numbers. The locale handback importer (`tools/cmd/import-localization`) and the
handback check in `diagnostics_test.go` now use LF JSON with a final newline instead of CRLF without one, and the 13
handbacks are converted. Five compiler test cases change from UTF-16 to UTF-8 with no baseline change. Everything
else changes only line endings: the diagnostic message catalog, the SDK sources, generator scripts
(`generate-unicode-data.mts`; `generate-ts-ast.ts` now emits LF for the SDK's generated AST code, which tsrs copies),
and files tsrs does not port (CI, dprint, editor and git settings, Herebyfile, the VS Code extension, skills,
LICENSE/NOTICE, READMEs).

tsrs follows Go. `tools/gen-libs/gen.mjs` checks the libs as `readLibs` now does (the notice with its trailing
newlines trimmed, plus one blank line, must start each file) and the regenerated `crates/tsrs_vfs/libs` (110 of 116
files change) are byte-identical to Go's. `tools/gen-diagnostics/import_localization.mjs`, `check_localizations.mjs`
and `test_import_localization.mjs` follow `importLocalization`, `validateLocaleFile` and the importer test, and the
13 `crates/tsrs_diagnostics/loc/*.generated.json` handbacks are copied byte for byte again (the gzip archives do not
change); the `--locale` row of `docs/COMPATIBILITY.md` says so, while `tools/gen-diagnostics/README.md` still says
the importer writes CRLF (README edits wait for a maintainer). The diagnostic, stringutil and other generators
produce no other diff. The SDK copy is synced to this commit and `npm/tsrs/UPSTREAM.json` records it; the hunks of
`npm/sdk/patches/async-client-connection-loss.patch` were CRLF and are now LF (header names this commit), and two
test files lose a stray CR that the copy's test edits had left. Goldens recorded from Go, each recorded at this
commit and at its parent from Go sources taken with `git archive`: the Go API session (the `regen.sh` probe) differs
in one of 84 shape responses, `shape:properties.empty`, only in the lib files' content hashes, which is the new
override `go_shapes_ead7bcee_libs.jsonl`, read after the f0accfdf one in `session_tests.rs` (the 71 probe and 17
flags responses do not change); the `refs_smoke2` LSP expectation, recorded with the Go server's `drive.mjs`, moves
its four `lib.es5.d.ts` reference ranges up one line (`refs_smoke` and `refs_smoke_vs` do not change); and the Node
API parity golden `build.soft.json` `first.buildinfo.c.text`, recorded with `run-upstream.mjs --record`, changes 87
of its 92 file versions, all lib files this commit changes (three of them, `lib.es2023.intl.d.ts`,
`lib.es2026.json.d.ts` and `lib.decorators.d.ts`, were already out of date in the October recording, as the parent
recording shows; it is a soft golden, reported but not failed). `crates/tsrs_api/src/checker/README.md` still lists
the older override files. Not ported: tsrs's own CRLF files (crate `LICENSE` copies, `tools/gen-ast/schema.ts`, a
codec fixture) stay as they are, and tsrs's `.gitattributes` is its own. No deviation from Go. The published pin is
unchanged.

Validation: before the golden updates, `session_responses_match_go_with_overrides` and
`references_rename_classes_exports_destructuring` (refs_smoke2) fail on the new lib text; with them, all 139
`tsrs_api`, 82 `tsrs_ls` and 94 `tsrs_vfs` integration tests pass. With the Go Fourslash reference extracted at this
commit, the 40 call hierarchy groups pass (including the five with moved lib lines), as do the 518 definition, type
definition, implementation, references and document highlight groups (515 passed, 3 skipped by upstream). The five
re-encoded compiler fixtures pass every baseline they have in both modes (`instanceofOperator(target=es5)` is
skipped, as before). The Node API parity suite gives 49 passed, 0 failed for both the Go oracle and tsrs (Go has no soft
mismatch; tsrs's three, CPU profiling, which it does not implement, and the error text for an oversized message
header, do not involve libs), all 89 regressions pass, and the localization check, its
tests, warnings-denied Clippy on `tsrs_api` and `tsrs_vfs`, rustfmt and the source lint pass. Expected at the gate:
no pass-list change in either history (conformance baselines mask lib positions) or in the tsc/tsbuild/watch
scenarios (their libs are synthetic), with `--fourslash` the five call hierarchy groups passing against their new
baselines, and with `--node-api` the SDK copy recorded at `ead7bceeb` and the same results as before.
Gate: `g81-ead7bceeb`; results in the batch 3 gate table at the end of this file.

### 82. `03e86dfd75` — Add the CRLF to LF conversion to `.git-blame-ignore-revs`

Upstream `03e86dfd7593fdf1756af3cf987530b14f2df180` (#65320) adds entry 81's line-ending commit (`ead7bceeb`) to its
`.git-blame-ignore-revs`, so `git blame` on upstream's tree skips that whitespace-only change. tsrs has no
`.git-blame-ignore-revs`, and entry 81 did not mass-convert tsrs's own files, so there is nothing to list. The upstream
`tsc/` tree (`40ebc5100235`) and `packages/typescript/` tree (`ad752bee8e0a`) are identical before and after the
commit, so no compiler, SDK, fixture or generated input changes: this is an evidence-only entry, the result of the gate
on entry 81 applies unchanged, and the commit gets no gate of its own. The published pin is unchanged.

### 83. `565a5ec6b9` — Check ASCII identifier bytes with a lookup table

Upstream `565a5ec6b94ac7890996e6031355555a71fc9a0f` (#64989) makes identifier scanning faster with no change in
output. `scanIdentifier`'s ASCII fast path stops testing each byte against a chain of ranges and reads the new
package-level `isASCIIIdentifierPart`, a 256-entry table built at init that is true for `[A-Za-z0-9_$]`; the call is
still `scanASCIIWhile`, which stops at the first byte from 0x80.

tsrs already scanned these bytes through a table (scanner.rs `ASCII_IDENTIFIER_PART`, from the earlier parse speedup in
notes/perf-parse.md item 5), and both of its ASCII identifier fast paths (`scan_byte_identifier` and
`scan_identifier`) call `scan_ascii_identifier_parts`, a tsrs loop that walks the table in 32-byte batches with no
per-byte ASCII or end test (commit `33c418ed`). The two tables accept the same bytes: tsrs filled entries 0 to 127 with
`is_ascii_alphanumeric() || _ || $` and left 128 to 255 false, Go fills all 256 with its range expression, which is
false from 128 up, and the two compare equal entry by entry. scanner.rs now builds the table Go's way under Go's name
and comment (`IS_ASCII_IDENTIFIER_PART`, all 256 entries, at compile time instead of at init) and documents
`scan_ascii_identifier_parts` as Go's `scanASCIIWhile` call with this table. One deviation stays, and is older than
this commit: the call sites keep the batched loop instead of `scan_ascii_while(|b| IS_ASCII_IDENTIFIER_PART[b])`.
Measured with an optimized scanner over TypeScript's checker.ts fixture, lib.dom.d.ts and TypeScript 6.0.3's
typescript.js and typescript.d.ts (15.3 MB, 1.86M tokens per pass with parser-like rescans, 20 passes, five
alternating runs on an Apple M5 Max), Go's loop shape retires 5.67-5.78 G instructions against 5.29-5.39 G, about 7%
more scanner work; wall time showed no difference beyond noise on that machine (best pass 20.0 ms against 20.7 ms).
`33c418ed` had measured the batched loop at 0.45% fewer instructions for a whole single-threaded check. Both loops give
identical scanner token streams, errors and comment directives (the scanner oracle hashes) for 13,040 compiler and
conformance case files and the four large files. The published pin is unchanged.

Validation: the `tsrs_scanner` integration tests, warnings-denied Clippy on `tsrs_scanner`, rustfmt and the source
lint pass, and the fixtures matching `scanner` (43), `Identifier` (125), `identifier` (2) and `unicode` (145) have no
failure in any baseline kind (skips are fixtures without that baseline). Upstream adds and changes no fixtures or
baselines, so the gate should show no pass-list change in either history, and no change in the tsc/tsbuild/watch
scenarios. Gate: `g83-565a5ec6b`; results in the batch 3 gate table at the end of this file.

### 84. `61e5bd8c46` — Don't mutate ParsedCommandLine errors when computing CommonSourceDirectory

Upstream `61e5bd8c468b1fef04e63079478b52a09cd2e29f` (#64193) stops a tsconfig's parsed command line from gaining
"File '{0}' is not under 'rootDir' '{1}'" errors when something asks for its common source directory (a referencing
project mapping its sources to output `.d.ts` files, or the checker resolving a `rewriteRelativeImportExtensions` import
into a referenced project). Go's `ParsedCommandLine.CommonSourceDirectory` used to pass `checkSourceFilesBelongToPath`,
which appended those errors to `Errors` from inside its `sync.Once`, so the config's reported diagnostics depended on
whether and when another caller had asked; it now passes nil and the method is deleted. The program's own rootDir check
(`Program.checkSourceFilesBelongToPath`, a file-include processing diagnostic) is unchanged, so a program still reports
files outside its rootDir.

tsrs had carried the old behavior over instead of avoiding it: Rust ownership kept `errors` itself untouched, but
`ParsedCommandLine` held the errors in a `common_source_directory_errors` mutex beside it and
`get_config_file_parsing_diagnostics` appended them after `errors`, which is what Go's mutation made observable.
parsedcommandline.rs now follows Go: `common_source_directory` passes `None` as the check, and the
`check_source_files_belong_to_path` method, the side field (with its arena-owner scope) and the extra appends in
`get_config_file_parsing_diagnostics` are gone. The tsrs_tsoptions integration test that checked which arena that error
was allocated in is replaced by `parsedcommandline_test.rs`, a port of Go's new "CommonSourceDirectory does not mutate
errors" subtest; besides Go's `Errors` length check it also checks `get_config_file_parsing_diagnostics`, which is
where the old tsrs behavior showed (that check fails on the previous commit, 1 diagnostic against 0). No deviation from
Go. The published pin is unchanged.

Validation: the tsrs_tsoptions integration tests (68 pass), warnings-denied Clippy on `tsrs_tsoptions`, rustfmt and the
source lint pass, and the 35 fixture variants matching rootDir, commonSourceDir, outDir, project references and
`rewriteRelativeImport` pass errors, types, symbols and JS in the Go history. Upstream adds and changes no fixtures or
baselines, so the gate should show no pass-list change in either history and no change in the tsc/tsbuild/watch
scenarios. Gate: `g84-61e5bd8c4`; results in the batch 3 gate table at the end of this file.

### 85. `e1a9b0b849` — Avoid unnecessary localization branch rebases

Upstream `e1a9b0b84997afa3757edd9d079bb499669ed20d` (#64910) changes its Azure Pipelines localization job
(`tools/pipelines/localization-update.yml`) and adds `tools/scripts/preserve-localization-base.mjs`, so the job reuses
the previous localization branch's base when only the generated translation delta changed instead of rebasing the
branch every run. This is upstream's own CI for producing the `loc/*.generated.json` catalogs; tsrs copies those
catalogs from `ts-ref` when an upstream commit changes them (entries 74 and 81 in this batch) and has no copy of the
pipeline or script. The upstream `tsc/` tree (`75cb817a4ba9`) and `packages/typescript/` tree (`ad752bee8e0a`) are
identical before and after the commit, so no compiler, SDK, fixture or generated input changes: this is an
evidence-only entry, the result of the gate on entry 84 applies unchanged, and the commit gets no gate of its own. The
published pin is unchanged.

### 86. `7ad39ee444` — Report TS2516 for non-consecutive abstract method declarations

Upstream `7ad39ee444450b7324f059330d750a02ea4c32f2` (#65099) fixes the error for an abstract method whose declarations
are split by another member: when the next member was a method with a body, the checker reported TS2389 "Function
implementation name must be 'func1'" on that unrelated method instead of TS2516 "All declarations of an abstract method
must be consecutive" on the abstract one. Since an abstract method can't have an implementation in the same class,
`reportImplementationExpectedError` in `checkFunctionOrConstructorSymbolWorker` now skips the misnamed-implementation
error when the declaration is abstract and falls through to TS2516. tsrs makes the same one-condition change in the
matching closure in `crates/tsrs_checker/src/checker_02.rs`, with upstream's comment. No deviation from Go. The
published pin is unchanged.

Validation: upstream's new `abstractMethodNonConsecutiveDeclarations` fixture passes errors, types, symbols and JS, and
the 407 fixture variants matching abstract, overload and function-implementation names show no failures (the rest are
skips) in both the Go history and fast mode; warnings-denied Clippy on `tsrs_checker`, rustfmt and the source lint pass.
The gate should gain that one new compiler fixture in each history's errors, types, symbols and JS pass lists and lose
nothing.
Gate: `g86-7ad39ee44`; results in the batch 3 gate table at the end of this file.

### 87. `fdcfaff94d` — Add missing checker methods to the Node API

Upstream `fdcfaff94d2127f06c24445dd1cadb98b3741695` (#65037) adds 11 checker methods to the Node API, with their
sync and async SDK methods and tests: `getNullableType`, `getStringLiteralType`, `getNumberLiteralType`,
`getBigIntLiteralType`, `getFalseType`, `getTrueType`, `getJsxIntrinsicTagNamesAt`,
`getPrivateIdentifierPropertyOfType`, `isImplementationOfOverload`, `getPropertySymbolOfDestructuringAssignment` and
`getAmbientModules`. Go adds their `proto.go` constants, params structs and unmarshalers, `session.go` handlers and
seven `Checker` exports (`exports.go`). A number literal value travels like a response literal: NaN and the infinities
as the strings `"NaN"`, `"+Infinity"` and `"-Infinity"`, any other non-number is an invalid request
(`invalid number literal value` with Go's `%q` or `%v`); a bigint as a sign and an unsigned base-10 string. The ambient
modules come back sorted with `CompareSymbols`, and `isImplementationOfOverload` answers false for a node that is not
function-like and otherwise asks a fresh emit resolver.

tsrs follows it. `exports.rs` gains the seven exports (`get_string_literal_type_exported`,
`get_number_literal_type_exported`, `get_big_int_literal_type_exported`, `get_nullable_type_exported`,
`get_false_type` and `get_true_type` for the regular boolean literals, `get_private_identifier_property_of_type_exported`).
The checker lane gets the handlers, in Go's order of checks: the type and lookup ones in `handlers_types.rs` (with
`False`/`True` intrinsics), `isImplementationOfOverload`, the destructuring property symbol and the ambient modules in
`handlers_symbols.rs`, and Go's `numberLiteralValueFromJSON` in `json.rs`. Dispatch, `methods.rs` (188 methods; the 11
are checker-owned and `Partial`, like the other checker methods), `PARAMS_TYPES`, `paramfields.rs` (Go's fields and
kinds, `value` as `any`) and the coverage table (the 11 rows `Tested`) follow `proto.go` at this commit. As for entry
77, `tools/port/generated.mjs` refuses to run while ts-ref is ahead of the pin: its API inventory step was done by hand
(the rows match `proto.go`, which `coverage_inventory_matches_pinned_proto_and_dispatch` checks; the generated header
names the Cargo pin, so it stays) and its other steps have no changed input. The SDK copy is synced to this commit and
`npm/tsrs/UPSTREAM.json` records it; no patch is affected. `docs/NODE_API.md`'s matrix has the 11 new rows (188).
`npm/sdk/METHODS.md` and the 177 in `docs/NODE_API_VALIDATION.md` describe the recorded run at the pin and are
redone at the pin move. The published pin is unchanged.

Two differences from Go. Go's `GetPropertySymbolOfDestructuringAssignment` panics on a location without a grandparent
(nil dereference) and, once a destructuring pattern has a type, on a location whose kind `Node.Text` has no case for;
Go's server answers with the recovered panic. tsrs's handler takes Go's steps in Go's order (the grandparent, the
pattern check, the pattern's type through the checker's `get_type_of_assignment_pattern`, now `pub` for this) and
answers at those two points with Go's first panic line as an error, without the stack and without unwinding; where
the pattern has no type it answers null, as Go does (a parsed pattern always has one: each branch ends in
`checkDestructuringAssignment` on the literal, which returns its source type). `docs/NODE_API.md` lists these with
the other known differences. Go's handler sorts the checker's cached ambient-module slice in place, so later readers
(string completions) see the sorted order; tsrs's `get_ambient_modules` returns a copy, so the handler writes the sorted
order back through a new `Checker::reorder_ambient_modules` (added after the batch review pointed this out).

Validation: two new `tsrs_api` integration tests (`literal_nullable_and_boolean_type_getters`,
`jsx_private_names_overloads_destructuring_and_ambient_modules`) check literal values and caching, NaN and the
infinities both ways, `-0` sharing the `0` type, the invalid-value error texts, the nullable unions, the regular boolean
literals, JSX tag names, private names in and out of scope, overload implementations, destructuring property symbols
with Go's panic answers (the text panic after the pattern's type is computed), ambient-module order and the empty list. All 141 `tsrs_api` integration tests,
warnings-denied Clippy on `tsrs_api` and `tsrs_checker`, rustfmt, the source lint and `sync-upstream.mjs --check`
(205 files) pass. Upstream's `sync/api.test.ts`, `async/api.test.ts` and `sync/api-generators.test.ts` at this commit
pass 827 of 827 against a dev build of tsrs (`run-upstream.mjs --source-commit`, macOS, no trace), the 30 new tests and
11 new generator parity cases included. No compiler, checker-path or language service code changes, so the gate should
show no conformance pass-list change in either history and no tsc/tsbuild/watch scenario change; with `--node-api`, the
SDK copy at `fdcfaff94` and the new upstream tests passing on both the source-built Go oracle and tsrs.
Gate: `g87-fdcfaff94`; results in the batch 3 gate table at the end of this file.

### 88. `c46bcd6089` — Reject unary exponentiation operands hidden by assertions

Upstream `c46bcd6089ea2e5e84e7fcc60845ac884a5b0ac1` (#65323) closes a hole in the `**` left-operand check: `-x as any
** 2` (and the same with `satisfies`, `+`, `~`, `!`, `typeof`, `void`, `delete`, `await` or a `<T>x` assertion) was
accepted, though erasing the assertion leaves the invalid `-x ** 2`. In `parseBinaryExpressionRest`'s `as`/`satisfies`
branch the parser now records the unary operator of the operand before the assertion (update expressions `++x`/`--x`
excluded, since they are allowed there) and, when the next operator is `**`, reports TS17006 (or TS17007 for a type
assertion) on that operand, through a new `reportInvalidExponentiationLeftOperand` helper that
`parseUnaryExpressionOrHigher` now shares. tsrs makes the same change in `crates/tsrs_parser/src/parser_3.rs`: the
`last_operand` kind match and the `**` check in `parse_binary_expression_rest`, and its existing `#[cold]` helper
renamed to Go's `report_invalid_exponentiation_left_operand` with Go's parameter name. No deviation from Go; the AST is
unchanged, only parse diagnostics are added. The published pin is unchanged.

Validation: upstream's new `exponentiationWithErasedUnaryExpression` fixture (both `erasableSyntaxOnly` variants;
`noEmit` and `noTypesAndSymbols`) passes errors and JS, and the 78 fixture variants matching exponentiation, `as`,
`satisfies` and `erasableSyntaxOnly` names show no failures (the rest are skips) in both the Go history and fast mode;
the 12 `tsrs_parser` integration tests, warnings-denied Clippy on `tsrs_parser`, rustfmt and the source lint pass. The
gate should gain the two new variants in each history's errors and JS pass lists and lose nothing; no counter,
language service or Node API code changes.
Gate: `g88-c46bcd608`; results in the batch 3 gate table at the end of this file.

### 89. `7d0980895a` — Update localization files

Upstream `7d0980895af0e5588d50223634fc07e52a5e53fe` (#65085) is an automated translation handback for the 13 locales.
Each of the 13 `<locale>.generated.json` handbacks drops the translation of TS1021 "An index signature must have a type
annotation.", which entry 74 (`e3d387756`, #65283) removed from the catalog (the archives already lacked it), and adds
a translation of TS18066's reworded message "Content mapper file extension '{0}' cannot be registered because it ends
in a built-in extension." (reworded in entry 30); five locales also get a first translation of an older message
(TS6215 in Italian, Japanese and Polish, TS6290 in Korean, TS6061 in Brazilian Portuguese). The 13 runtime
`<locale>.json.gz` archives are regenerated with those additions, so Go's `--locale` now prints those messages
translated instead of in English.

tsrs keeps these files only as validated data (the compiler ignores `--locale`, and no Rust code reads them). As in
entries 41 and 74 it copies all 26 files from upstream byte for byte, and every file in `crates/tsrs_diagnostics/loc/`
again matches upstream's `tsc/internal/diagnostics/loc/` blob at this commit (`git hash-object`). The `--locale` row of
`docs/COMPATIBILITY.md` now names this commit as the source of both the catalogs and the archives;
`tools/gen-diagnostics/README.md` still names `b2cfccf25` and `2567eb917` (README edits wait for a maintainer). No Rust
code changes; no deviation from Go. The published pin is unchanged.

Validation: `tools/gen-check.sh --write` changes nothing beyond the copied files, and its locale check validates the 13
pairs against the 2,231 Rust diagnostics (each archive equals its handback's translations of current diagnostics); the
two importer unit tests and the 7 `tsrs_diagnostics` integration tests pass. Upstream changes no compiler input,
fixture or baseline, so the gate should show identical pass lists in both histories, the same tsc/tsbuild/watch
scenario passes and a clean generated-code stage.
Gate: `g89-7d0980895`; results in the batch 3 gate table at the end of this file.

### 90. `8d35aa9d60` — Preserve the launcher's environment when using `process.execve`

Upstream `8d35aa9d60e1d8d533acffe0e055f0613731f970` (#65336) passes `process.env` explicitly as the third argument of
`process.execve` in the npm package's `lib/tsc.js` launcher, working around nodejs/node#60029 (on affected Node
versions, `execve` without an environment argument hands the binary the environment the process started with, so
changes a wrapper script made to `process.env` before loading the launcher were lost). No Go source, fixture or
baseline changes.

`lib/tsc.js` is not part of the SDK copy; tsrs's own launcher, `npm/tsrs/lib/tsrs.js`, mirrors it, so it gets the same
one-line change with upstream's comment. The SDK copy is otherwise unchanged; `sync-upstream.mjs` records this commit in
`npm/tsrs/UPSTREAM.json`, as for the other commits in this catch-up that touch `packages/typescript/`. No Rust code
changes; no deviation from upstream. The published pin is unchanged.

Locally `sync-upstream.mjs --check --source-commit` matches all 205 files, `node --check` and the source lint and script
checks pass, and the launcher, run with `TSRS_BINARY=/usr/bin/env` from a wrapper that sets a variable on
`process.env` before importing it, hands that variable to the binary. The gate should show identical pass lists in both
histories. Gate: `g90-8d35aa9d6`; results in the batch 3 gate table at the end of this file.

### 91. `e68e564039` — Add `parseConfigFileTextToJson` to the Node API

Upstream `e68e564039e9ed0a418018139573cac831cc99f9` (#65328) adds the API method `parseConfigFileTextToJson(fileName,
jsonText)`: it parses tsconfig text the client passes in (comments and trailing commas allowed) and answers like
`readConfigFile`, with the `config` and the first error as `error`. Go adds the `proto.go` constant, params struct
(`fileName` and `jsonText`, both strings) and unmarshaler, and a `session.go` handler that roots `fileName` at the
session directory with `tspath.ToRootedFilePath` and calls `tsoptions.ParseConfigFileTextToJson`; the SDK gets the sync
and async methods, two tests in each API suite and a generator parity case.

tsrs follows it. `config.rs` gets `handle_parse_config_file_text_to_json`, dispatched in `session.rs` inside a scratch
region like the other config requests; it calls the already ported `parse_config_file_text_to_json` and builds the
response as `handle_read_config_file` does. `methods.rs` (189 methods; the new one core-owned and `Supported`),
`PARAMS_TYPES`, `paramfields.rs` and the coverage table follow `proto.go` at this commit. As for entries 77 and 87,
`tools/port/generated.mjs` refuses to run while ts-ref is ahead of the pin: its API inventory step was done by hand
(the generated header names the Cargo pin, so it stays) and its other steps have no changed input. The SDK copy is
synced to this commit and `npm/tsrs/UPSTREAM.json` records it; no patch is affected. `docs/NODE_API.md`'s matrix has
the new row (189 methods, core 59). `npm/sdk/METHODS.md` and the 177 in `docs/NODE_API_VALIDATION.md` describe the
recorded run at the pin and are redone at the pin move. The published pin is unchanged.

One difference from Go: tsrs's `tspath::to_rooted_path` leaves out `ToRootedPath`'s assertions, and Go's handler
panics in them for an empty `fileName` (also an absent one) or a URL with a query or fragment; Go's server answers with
the recovered panic and its stack. The handler checks Go's four assertions in Go's order and answers with Go's panic
line as an error (`panic: path must not be empty`), without the stack and without unwinding, as entry 87 does for its
methods; `docs/NODE_API.md` lists it with the other known differences.

Validation: the new `tsrs_api` integration test `parse_config_file_text_to_json_and_errors` checks upstream's two
cases (the exact response without `error`; the recovered config with an error), the error's file name rooted at the
session directory for a relative `sub/../tsconfig.json`, a non-object root (`{}` with TS5092), empty text (`{}`, no
error), the panic answers and the unmarshal error for a non-string `fileName`. All 142 `tsrs_api` integration tests,
warnings-denied Clippy on `tsrs_api`, rustfmt, the source lint and `sync-upstream.mjs --check` (205 files) pass.
Upstream's `sync/api.test.ts`, `async/api.test.ts` and `sync/api-generators.test.ts` at this commit pass 831 of 831
against a dev build of tsrs (`run-upstream.mjs --source-commit`, macOS, no trace), the 4 new tests and the new
generator parity case included. No compiler, checker or language service code changes, so the gate should show no
conformance pass-list change in either history and no tsc/tsbuild/watch scenario change; with `--node-api`, the SDK
copy at `e68e56403` and the new upstream tests passing on both the source-built Go oracle and tsrs.
Gate: `g91-e68e56403`; results in the batch 3 gate table at the end of this file.

### 92. `85b8108569` — Report TS1450 for invalid dynamic imports as an error

Upstream `85b8108569cb4cf37fc4a206f750defa12bc11c4` (#65317) changes the category of TS1450 ("Dynamic imports can only
accept a module specifier and an optional set of attributes as arguments") from Message to Error in
`diagnosticMessages.json` and the generated Go table. The grammar check and the program's JS import check already
reported it for `import()` calls with too many or spread arguments, but as a message, so `tsc` printed `message TS1450`
and did not count it as an error. Eight conformance error baselines (`importAssertion1`, `importAttributes1` with both
`module` values, `importCallExpressionGrammarError`, `importSource5`, `importSource11`, `plainJSGrammarErrors`) now
show `error TS1450`.

tsrs follows through `tools/gen-check.sh --write`, which regenerates only the category of that message in
`crates/tsrs_diagnostics/src/generated.rs`; its two callers (`grammarchecks.rs` and `program.rs`) need no change.
TS1450 was the only top-level Message-category diagnostic in any upstream baseline, and tsrs's lint protocol test
`message_category_diagnostic_includes_category` used it to show a `"message"` category in a type-check frame; it is now
`dynamic_import_argument_diagnostic_is_an_error` and expects `"error"` and TS1450 (the first gate run of this commit
failed on it). No deviation from Go; the message count stays 2,231. The published pin is unchanged.

Locally the six fixtures matching those names (16 variants) pass their error baselines in the Go history and in fast
mode with canonical history (8 of the 16 fail without the change), and the `tsrs_diagnostics` integration tests pass.
The gate should show the 8 variants staying in the error pass list (they passed before against the old baselines at the
pin's ts-ref commit) and no other change. Gate: `g92-85b810856`; results in the batch 3 gate table at the end of this file.

### 93. `f1dfdaa8ea` — Fix workspace TypeScript version discovery in the VS Code extension

Upstream `f1dfdaa8eaeaf40688e654f27ee3c888c40d17fc` (#65344) changes only its VS Code extension
(`packages/vscode-typescript`): the "Select TypeScript Version" picker and the "use the workspace version?" prompt
now find a workspace TypeScript 7 in `node_modules/typescript` and `node_modules/@typescript/native` as well as
`node_modules/@typescript/native-preview`, plus any `js/ts.tsdk.path` set in workspace settings, skipping directories
that hold the JavaScript `tsserver.js`; and an absolute `js/ts.tsdk.path` from user settings becomes the default
server. A new `tsdkPackage.test.ts` covers the search.

tsrs has no VS Code extension; `docs/LSP.md` explains how to point upstream's extension at the `tsrs` binary through
`js/ts.tsdk.path` in workspace or user settings, which keeps working unchanged. The doc's sentence about the
extension's automatic discovery now names the three package directories it searches (none of them is a tsrs package
layout). The upstream `tsc/` tree (`73eb894c134a`) and `packages/typescript/` tree (`3135207060f0`) are identical
before and after the commit, so no compiler, SDK, fixture or generated input changes: this is an evidence-only entry
apart from that doc sentence, the result of the gate on entry 92 applies unchanged, and the commit gets no gate of its
own. The published pin is unchanged.

### 94. `b37cbdc688` — Bump the VS Code extension to 1.0.2

Upstream `b37cbdc6886df3c2a34cbde8d20fbb4637a35503` (#65347) raises the version of its VS Code extension
(`packages/vscode-typescript/package.json` and its `package-lock.json` entry) from 1.0.1 to 1.0.2, the release that
ships entry 93's discovery fix. tsrs has no VS Code extension and does not track the extension's version. The upstream
`tsc/` tree (`73eb894c134a`) and `packages/typescript/` tree (`3135207060f0`) are identical before and after the
commit, so no compiler, SDK, fixture or generated input changes: this is an evidence-only entry, the result of the gate
on entry 92 applies unchanged, and the commit gets no gate of its own. The published pin is unchanged.

### 95. `7502ae1a2d` — LSP perf optimizations

Upstream `7502ae1a2d6a8252b3a2fe43332d2342239703d0` (#64877) makes the language server and program loading faster
without changing their results, with one visible exception: under `--singleThreaded`, tsconfig parsing now reads the
`include` glob's directories only on the calling thread. The pieces: (1) vfsmatch reads the directories the include walk
will enter ahead of it on a worker group (new `prefetch.go`), and `ReadDirectorySingleThreaded`, used by
`getFileNamesFromConfigSpecs` under `SingleThreaded`, skips that; (2) the wildcard extension-priority checks derive a
file's same-stem sibling keys from its own key (`extensionSiblings`, `PathKey.ReplaceCanonicalExtension`) instead of
canonicalizing every candidate name; (3) the package.json info cache reads an immutable base map without locking and
records new entries in a concurrent overlay, which `Clone` flattens; (4) `dirty.SyncMap.LoadClean` lets the snapshot
file system answer clean cached files without allocating an entry, the overlay file system returns the host's listing
unchanged when no overlay sits in a directory, and the source file system records a seen file once, with the path key it
already has; (5) program loading allocates less: an include reason and its referenced-file data in one allocation, the
parse-result fields only for loaded tasks, a pointer into the resolution instead of a copy of its package ID, and
one-byte enums; (6) small shortcuts: auto-import `ModuleID` as one string with `IsFile`, a resolution candidate resolved
once when its file and directory encodings are equal, and a `ResolveFile`/`ResolveDirectory` fast path for leading `./`
and `../` segments. Upstream adds Go tests for the prefetch, the info cache, `LoadClean`, the sibling keys, the
leading-dot fast path and the single-threaded read; no fixture or baseline changes.

tsrs follows: (1) tsrs already read include-glob listings ahead in parallel (`GlobVisitor::prefetch_listings`,
notes/speed-frontend.md item 3) with the same file lists as Go's walk, but it read different directories in three cases:
a directory below two base paths could be read twice, a listing without symlink information ended the read-ahead (Go
resolves each child with `Realpath` and follows the ones that are not aliases), and `--singleThreaded` did not turn it
off. It now schedules like Go's `prefetchDirectories` (all base paths queued first, each directory at most once, Go's
`Realpath` fallback, no further reads after a host panic, which reaches the caller) and keeps each directory's real path
for the walk as Go does; `match_files_with_prefetch` and `read_directory_single_threaded` port Go's switch, and
tsconfigparsing.rs uses the latter under `singleThreaded`. Kept from tsrs's own read-ahead, which is older than Go's and
does more per read: it also matches each listing against the walk's matchers, reads the first 64 listings on the calling
thread (#814), runs on rayon instead of GOMAXPROCS workers, and does not follow names with a root or `\`. (2)
`ExtensionSiblings` and its two callers in tsconfigparsing.rs follow Go (tsrs's shadowed-file and mapped-declaration
additions stay); `tspath::replace_canonical_extension` (path.rs) is `ReplaceCanonicalExtension`, since tsrs has no
`PathKey` type. (3) `InfoCache` (tsrs_module packagejson/cache.rs) has Go's base map and overlay. (4)
`dirty::SyncMap::load_clean` (tsrs_projectutil) and its three uses in snapshotfs.rs, the early return in overlayfs.rs,
and `SourceFS::track_path` follow Go. (5) `ParseTask`, `ResolvedRef` and the prefetch's `PreparedSubTask` hold
`package_id_ref`'s `Option<&'static PackageId>`; the rest was already in place (`FileIncludeReason::new_referenced`
makes one allocation, `ParseTaskLoaded` is boxed on first use, Rust enums are one byte, and `ScriptElementKind` is now
`repr(u8)` like Go's). (6) `ModuleID::is_file` replaces the view's comparison (tsrs's `ModuleID` already held one
string); tsrs's resolver already resolves an equal-encoding candidate once (comment added). Not ported: the leading-dot
fast path. tsrs's `tspath::resolve_file` already leaves out Go's `ResolveFile` shortcuts because its directory is any
string, not a rooted normalized path, and from a relative directory the walk would ascend past its start (`a/b` with
`../../x` gives `/x`, not `x`); its result equals the full normalization it already does, and Go's hot caller, module
resolution of relative names, goes through tsrs's resolver, which does not call `resolve_file`. Its speed against Go's
shortcut was not measured. Go's leading-dot test only compares the fast path with full normalization, so it has no tsrs
counterpart, and the prefetch's worker-bound test has none either (rayon's pool size is not a parameter). The published
pin is unchanged.

Validation: Go's tests are ported as `prefetch_test.rs` (tsrs_vfs; exact per-directory read counts with and without
symlink information, and the host panic; the counts fail on the previous commit, which never read the alias target's
subtree without symlink information), `packagejson/cache_test.rs` (tsrs_module), `sync_map_load_clean`
(tsrs_projectutil), `extensionsiblings_test.rs` (tsrs_tsoptions; the differential runs 3,000 random directories without
Go's `.vue` content-mapper extension, whose `.d.vue.ts` outputs tsrs drops on purpose) and
`test_parse_json_config_file_content_single_threaded_reads_directories_serially` (80 directories instead of Go's 16,
past the 64 inline reads; up to 17 reads overlapped without the switch). The tsrs_vfs, tsrs_module, tsrs_projectutil,
tsrs_tsoptions, tsrs_compiler, tsrs_core, tsrs_project, tsrs_ls and tsrs_lsp integration tests pass, as do
warnings-denied Clippy on the eight touched crates, rustfmt and the source lint. The 201 fixture variants matching
package IDs, type and triple-slash references, symlinks, `include`, `maxNodeModuleJsDepth`, `typesVersions` and JS file
compilation have no failure in any baseline kind. Through `tools/go-fourslash/run.mjs` (Go tests extracted at the pin,
`042e0fb95`), the 601 groups matching auto-import, import fixes, import and path completions, file renames, project
references, symlinks, module specifiers and triple-slash references give 519 passed, none failed and 82 skipped
(upstream's own skips). With no fixture or SDK change, the gate should show no pass-list change in either history and no
change in the tsc/tsbuild/watch scenarios; it needs `--fourslash`. Gate: `g95-7502ae1a2`; results in the batch 3 gate
table at the end of this file.

### 96. `a59fafb8e7` — Skip heap profile sampling unless profiling

Upstream `a59fafb8e7b5b2efef0568149fea03caad02356a` (#65338) sets Go's `runtime.MemProfileRate` to 0 at the start of a
command-line `tsc` run (new `pprof.DisableMemProfiling`, called from `tsc/cmd/tsc/main.go` before
`execute.CommandLine`), because the Go runtime otherwise walks the stack every few hundred kilobytes allocated to
sample the heap; `BeginProfiling` restores the default rate, and the language server and API keep sampling so they can
take heap profiles on demand. No output, fixture or baseline changes.

Nothing in tsrs corresponds: Rust has no runtime heap sampler, and Go's `pprof` package is not ported (`docs/PORTING.md`
lists pprof among what is not ported; `tsrs --lsp --pprofDir` only prints Go's message and writes no profile). The
change touches only `tsc/cmd/tsc/main.go` and `tsc/internal/pprof/pprof.go`; the `packages/typescript/` tree
(`3135207060f0`) is unchanged. This is an evidence-only entry, the commit gets no gate of its own, and the pin move
that follows is gated at this upstream commit. The published pin is unchanged.

### Pin move — `typescript@7.1.0-dev.20261106.1`

The batch ends on the published nightly `typescript@7.1.0-dev.20261106.1`, whose `gitHead` is
`a59fafb8e7b5b2efef0568149fea03caad02356a` (entry 96), and moves the published pin to it, as batch 2's pin move did.
Cargo's `[workspace.metadata.typescript]` (version, commit and nightly), the root and `npm/` TypeScript dev
dependencies, `bench/projects.json`'s `tsgo` and `reference` (no recipe changed) and the release stamp generated from
Cargo (`crates/tsrs_execute/src/release_generated.rs`, the only change `tools/gen-check.sh --write` makes) now name it,
as does the build identity `.tsbuildinfo` records since https://github.com/oxc-project/tsrs/pull/1248
(`crates/tsrs_incremental/src/release_generated.rs`, written by `tools/gen-release-version.mjs`; added when the batch
was rebased onto that change).
The lockfile resolves the nightly with its seven native packages; their integrities match the npm registry's, and a
frozen install succeeds. No workspace manifest changes. The SDK copy was last synced at `e68e56403` by entry 91, and no
`packages/typescript/` file changes in `e68e56403..a59fafb8e` (entries 92 to 96), so `sync-upstream.mjs --source-commit`
at the pin rewrites only the commit in `npm/tsrs/UPSTREAM.json`; `sync-upstream.mjs --check` matches its 205 files.
`tools/port/generated.mjs --write` changes only the API inventory header. Entries 77, 87 and 91 did its steps by hand
while ts-ref was ahead of the pin; at the pin the tool writes the same option declarations and tsconfig fixtures they
committed, and its inventory check passes: `proto.go` has 189 methods, and the 12 this batch added are already
classified (entry 87's 11 checker methods `Tested` in the checker lane, entry 91's `parseConfigFileTextToJson` owned by
another lane). The root package version stays `7.1.0-beta.tsrs9`. Documents that name the current pin follow it
(COMPATIBILITY, DEFAULTS, EMIT, LSP, NODE_API, NODE_API_VALIDATION, the npm README, the codec and checker-lane READMEs
and the codec and transport Node test oracles); the recorded-run counts in COMPATIBILITY, NODE_API and
NODE_API_VALIDATION are those of the run below, and `docs/NODE_API.md`'s coverage matrix now calls its 189 methods the
pinned protocol. Other README text this batch made stale (the checker lane's method counts and override files, the
codec's reference-encodings commit and panic note, the locale archives commit in `tools/gen-diagnostics/README.md`) is
left for a README pass.

Version string: Go's source default is still `7.1.0-dev` at the pin (`tsc/internal/core/version.go` does not change in
this batch), so `crates/tsrs_core/src/version.rs` keeps it. Go's resolver and package.json cache do change in this batch
(entries 78 and 95, which ported them with their own tests), so the handcrafted module resolver oracle
(`tools/oracle/module/main.go`) was built at the pin and rerun on its 18 scenarios: its output equals the committed
`crates/tsrs_module/testdata/oracle/expected.jsonl` byte for byte, and the 49 `tsrs_module` tests pass. The nightly's
standard libraries differ from the previous nightly's (entry 81, `ead7bceeb`, dropped the blank line after the copyright
notice and reformatted `lib.esnext.iterator.d.ts`); tsrs's libraries hash the same as the new nightly's.
`build-published.mjs` builds a `noembed` CLI that reports `Version 7.1.0-dev.20261106.1 (tsrs 7.1.0-beta.tsrs9,
microsoft/TypeScript@a59fafb8e7b5)`, and `version-check.mjs` passes against the published compiler (tsbuildinfo
`version`, `typesVersions` selection, version and source stamps, library hash).

Benchmark oracle snapshots: `tsrs_determinism snapshot` rewrote all 22 from the published nightly's Go compiler
(`@typescript/typescript-linux-arm64@7.1.0-dev.20261106.1`, on a Linux arm64 machine with all 22 catalog projects
already prepared), in CI's work directory (`/home/runner/work/_temp/determinism-work`) for the reasons batch 1's pin
move gives; all 22 cases passed. Twenty snapshots change only `typescript_commit` and the reference provenance (version,
native version, binary hash). Two also change continuation lines of elaborations; every top-level diagnostic, their
order and the exit statuses stay the same. In Compiler-Unions two "missing the following properties" lists name other
properties first (`_literalExpressionBrand, _primaryExpressionBrand, ...` and `_primaryExpressionBrand,
_memberExpressionBrand, ...` instead of `_expressionBrand, _unaryExpressionBrand, ...`), and in webpack the TS2322
elaborations at `lib/module/NormalModuleFactory.js` lines 658 and 662 reach the mismatch through another member (`The
types returned by 'call(...)'` and `'call(...).sourceBlock'` instead of `Types of property 'interceptors'`), 10 lines
fewer. Both look like entry 68's member order (`f0accfdfe`): a member layout now lists the type's own members in
declaration order and then each base type's, so a structural comparison meets another member first. tsrs already prints
the new text: on the same machine a `ci`-profile build of this commit passes `tsrs_determinism check` against the new
snapshots in all 528 cases (all 22 projects, every assignment, checker count and repetition).

Node API: the published oracle was installed with `tools/lib/typescript-reference.mjs --install-oracle`, the step
`setup.sh --published-reference` runs once ts-ref is ready (as at batch 2's pin, setup.sh itself does not handle this
linked-worktree checkout). The upstream and parity suites, 1,028 tests (986 at batch 2's pin; this batch's entries add
42, 30 of them with entry 87), give 1,022 passes, 4 skips (Linux-only parity tests) and 2 todos on both the published Go
compiler and the nightly-stamped tsrs, with no failures and the same soft mismatches as at batch 2's pin. No golden
changed or was re-recorded. `method-coverage.mjs --require-pass` against the published Go compiler and the
nightly-stamped tsrs (given by its resolved path, as before) passes 1,057 of 1,057 SDK tests on both (1,015 at batch 2's
pin), with responses for 182 of 189 methods on both: all 12 new methods get successful responses, and every method's
response counts are the same on both servers. `npm/sdk/METHODS.md` is regenerated (its header, the counts, the 12 new
rows and the order of the plumbing requests change).

Known Node API differences, unchanged: a fresh recording of the checker lane's Go probe at the pin (`regen.sh`, kept out
of the tree) was put in place of the committed goldens, with the override files emptied, and the `tsrs_api` checker
tests run against it. The probe and flags tests pass (the probe test keeps its documented exceptions for Go's json/v2
wording and the `MembersResolved` cache bit), and the shape test differs in exactly the same 15 responses as before (14
wrong-kind requests answered with `panic: Invalid type cast`, and `getSymbolAtPosition` without `file` with `panic: path
must not be empty`), which keep tsrs's earlier answers as `docs/NODE_API.md` lists. So the committed goldens, including
entry 68's member-layout and entry 81's library-hash overrides, still match Go at the pin everywhere else. The Go-panic
cases of the methods entries 87 and 91 added are not in the probe; their own tests and `docs/NODE_API.md` cover them.

Checked on a Linux arm64 machine (this commit, ts-ref at `a59fafb8e`): the dev CLI, test runner and determinism task
build; `cargo check -p tsrs_wasm -p tsrs_lint --lib --target wasm32-wasip1` with the nightly version stamp passes; the
`tsrs_core` (160), `tsrs_execute` (17), `tsrs_api_transport` (38, including the pinned Node client round trip),
`tsrs_module` (49) and `tsrs_api` (148, including the method inventory and the pinned Go differential) tests pass; and
the nightly's JavaScript client decodes tsrs's codec encodings like the Go server's (19 encodings, 2,687 lines, no
mismatch). Checked locally on macOS: the `noembed` nightly-stamped CLI builds; `tools/gen-check.sh` and `generated.mjs
--check` report no stale output; `sync-upstream.mjs --check`, the published oracle check, the source lint, the script
check and `git diff --check` pass; the Node API and SDK runs above. Not run: the packed-package consumer smoke test, for
the reason batch 1's pin move gives (the main package's optional dependency names the already published
`@tsrs/darwin-arm64@7.1.0-beta.tsrs9`). Gate: `g97-pin-a59fafb8e`; results below.

`g97-pin-a59fafb8e` passed every stage: 13,781 passes in both histories with all twelve pass lists unchanged against
entry 95's gate, regressions, source lint, generated code, Clippy, workspace 1,618, scenarios 735 of 765 with none
lost, Fourslash 4,172 with none lost, the SDK copy at `a59fafb8e`, and the Node API suites 1,025 of 1,028 on Go (built
from ts-ref) and on tsrs. The batch's final head, after the rebases and review fixes described below, passed the same
gate as `g100-on-1236`.

### Batch 3 gate table

Entries were ported while the previous entry's gate ran, so their notes point here. The gates ran on a new Linux arm64
build machine seeded with batch 2's last pass lists; its first run, `b3-base-6a3463ec` (batch 2's pin commit, compared
with `g64-pin-042e0fb95`), reproduced batch 2's results exactly: 13,755 passes in both histories, workspace 1,586,
scenarios 735 of 765, Fourslash 4,170, Node API 983 of 986 on Go and tsrs. Each later gate builds the commit with the
`ci` profile, runs the full conformance suite in Go history and fast mode with ts-ref at the entry's upstream commit,
and compares all twelve pass lists with the previous passing gate; then regressions, source lint, generated code,
Clippy, workspace tests and Go's tsc/tsbuild/watch scenarios, plus Fourslash and the Node API suites where the entry
touches them. "Gained" counts entries across the twelve lists. Entries without a gate change no Rust, test or generated
code; the next gate's suite covers their upstream fixtures. Scenarios stayed at 735 of 765 with the same pass list at
every gate. Gate labels name the commits as they were gated. The three fixes below, and two review fixes, were later
squashed into the entries they belong to, and the branch was rebased twice onto batch 2's later heads: first after
batch 2's review fixes (`g98-rebased-tip`, then `g99-review-fixes` with the review fixes), then onto batch 2's rebase
over `main` with https://github.com/oxc-project/tsrs/pull/1229 and https://github.com/oxc-project/tsrs/pull/1236
(`g100-on-1236`). That last rebase changed one block of entry 68: #1229 had already ported upstream `1ce7a284a`, which
copies a class's static exports only when some base static member is inherited, and the merged code is Go's at that
commit (the copy inside that test, entry 68's single `setStructuredTypeMembers` after it). Batch 2 was then rebased
onto https://github.com/oxc-project/tsrs/pull/1248, which records the TypeScript pin in each `.tsbuildinfo`; this batch
followed with no change to its own commits beyond the pin commit regenerating that record and entry 64's test module
joining #1248's in `tests/integration/main.rs`, checked locally (generated code, `tsrs_incremental` and `tsrs_cli`
build-identity tests).

| Entry | Upstream | Gate | Passes (both histories) | Pass lists | Other stages |
| --- | --- | --- | ---: | --- | --- |
| 64 | `cf567eb67` | `g64-cf567eb67` | 13,755 | unchanged | workspace 1,588 |
| 65 | `1b86397ef` | `g65-1b86397ef` | 13,755 | unchanged | workspace 1,590; Fourslash 4,170; Node API 990/993 (+7) |
| 66 | `2d7625744` | `g66-2d7625744` | 13,755 | unchanged | workspace 1,592; Fourslash 4,170 |
| 67 | `6df5e729f` | `g67-6df5e729f` | 13,755 | unchanged | workspace 1,593; Fourslash 4,171 (+1 test, 5 subtests) |
| 68 | `f0accfdfe` | `g68-f0accfdfe`, then `g70-fixup68-9286e1733` | 13,756 | +8 (`inheritedMemberOrder`) | see below |
| 69 | `adbf95d2b` | `g69-adbf95d2b`, then `g70-fixup68-9286e1733` | 13,756 | unchanged | Node API 990/993 |
| 70 | `9286e1733` | `g70-9286e1733`, then `g70-fixup68-9286e1733` | 13,756 | unchanged | workspace 1,598; Fourslash 4,172 (+1); Node API 990/993 |
| 71 | `ce22b000c` | `g71-ce22b000c` | 13,759 | +12 | |
| 72 | `fcf9a048a` | `g72-fcf9a048a` | 13,761 | +16 | |
| 73 | `bc4b3037a` | `g73-bc4b3037a` | 13,763 | +8 | |
| 74 | `e3d387756` | `g74-e3d387756` | 13,765 | +16 | Node API 991/994 (+1) |
| 75 | `86b1f67e6` | `g75-86b1f67e6` | 13,765 | unchanged | workspace 1,599; Node API 991/994 |
| 76 | `9aaf14873` | `g76-9aaf14873` | 13,765 | unchanged | Fourslash 4,172 |
| 77 | `b5f1effdc` | `g77-b5f1effdc`, then `g81-fixup77-ead7bceeb` | 13,774 | +40, -4 (renamed fixture, below) | Node API 991/994 |
| 78 | `ce8b744a0` | `g78-ce8b744a0`, then `g81-fixup77-ead7bceeb` | 13,774 | unchanged | Fourslash 4,172 |
| 79 | `e2bc2bcb8` | `g79-e2bc2bcb8`, then `g81-fixup77-ead7bceeb` | 13,777 | +12 | |
| 80 | `b8cc69cf1` | `g80-b8cc69cf1`, then `g81-fixup77-ead7bceeb` | 13,778 | +8 | Fourslash 4,172 |
| 81 | `ead7bceeb` | `g81-ead7bceeb`, then `g81-fixup77-ead7bceeb` | 13,778 | unchanged | workspace 1,604; Fourslash 4,172; Node API 991/994 |
| 82 | `03e86dfd7` | none (no code) | | | |
| 83 | `565a5ec6b` | `g83-565a5ec6b` | 13,778 | unchanged | |
| 84 | `61e5bd8c4` | `g84-61e5bd8c4` | 13,778 | unchanged | workspace 1,604 |
| 85 | `e1a9b0b84` | none (no code) | | | |
| 86 | `7ad39ee44` | `g86-7ad39ee44` | 13,779 | +8 | |
| 87 | `fdcfaff94` | `g87-fdcfaff94` | 13,779 | unchanged | workspace 1,606; Node API 1,021/1,024 (+30) |
| 88 | `c46bcd608` | `g88-c46bcd608` | 13,781 | +8 | |
| 89 | `7d0980895` | `g89-7d0980895` | 13,781 | unchanged | |
| 90 | `8d35aa9d6` | `g90-8d35aa9d6` | 13,781 | unchanged | Node API 1,021/1,024 |
| 91 | `e68e56403` | `g91-e68e56403` | 13,781 | unchanged | workspace 1,607; Node API 1,025/1,028 (+4) |
| 92 | `85b810856` | `g92-85b810856`, then `g95-fixup92` | 13,781 | unchanged | see below |
| 93-94 | `f1dfdaa8e`, `b37cbdc68` | none (no code) | | | |
| 95 | `7502ae1a2` | `g95-7502ae1a2`, then `g95-fixup92` | 13,781 | unchanged | workspace 1,618; Fourslash 4,172; Node API 1,025/1,028 |
| 96 | `a59fafb8e` | none (no code) | | | |
| pin | `a59fafb8e` | `g97-pin-a59fafb8e` | 13,781 | unchanged | workspace 1,618; scenarios 735 of 765; Fourslash 4,172; Node API 1,025/1,028 on Go and tsrs |
| rebased tip | `a59fafb8e` | `g98-rebased-tip` | 13,781 | unchanged | as the pin gate |
| review fixes | `a59fafb8e` | `g99-review-fixes` | 13,781 | unchanged | as the pin gate |
| on #1229/#1236 | `a59fafb8e` | `g100-on-1236` | 13,781 | unchanged | workspace 1,621 (+3 from #1229 and #1236); otherwise as the pin gate |

Node API counts are the same on Go (built from ts-ref) and tsrs at every gate that ran them (3 upstream `todo` tests).
Three gates failed in workspace tests only, each fixed by a commit later squashed into the entry:

- `g68` to `g70`: `tsrs_api`'s `session_responses_match_go_with_overrides` compared tsrs with a Go recording from the
  old pin, where `String`'s properties listed `[Symbol.iterator]` mid-list; Go at `f0accfdfe` lists it last, like tsrs
  after entry 68. The one response was re-recorded from Go at that commit (`go_shapes_f0accfdf_layouts.jsonl`).
- `g77` to `g81`: `tsrs_diagnostics`'s `message_count_matches_go` hard-codes Go's message count, which entry 77's TS6810
  raises from 2,230 to 2,231 (checked against `diagnostics_generated.go` at `b5f1effdc`). Because `cargo test` stops at
  the first failing test binary, these gates skipped the crates after `tsrs_diagnostics`; `g81-fixup77-ead7bceeb`
  ran them all. The same gates, and `g83` (still compared with `g76`), report the loss of
  `compiler/rewriteRelativeImportExtensionsDynamicImportCjs` in four lists: upstream `b5f1effdc` split that fixture
  into `(disabledynamicimportextensionrewriting=false|true)` variants, both of which pass. With that the only
  difference, `g81-fixup77-ead7bceeb` was taken as the next base.
- `g92` and `g95`: `tsrs_lint`'s `message_category_diagnostic_includes_category` used TS1450 as its example of a
  Message-category diagnostic; entry 92 makes it an error (entry 92 explains the rename).

### Batch 3 catalog check

Release builds of batch 2's head (`23ac70c6`, on `main` with https://github.com/oxc-project/tsrs/pull/1229 and
https://github.com/oxc-project/tsrs/pull/1236) and of this batch's head, on one AWS m8g.4xlarge, all 22 benchmark
catalog projects (`-p <project> --noEmit --incremental false --pretty false`). Against the published Go compiler
`typescript@7.1.0-dev.20261106.1`, this batch prints byte-identical diagnostics and exit codes on all 22 projects, both
in default mode and with `--fast`. Compared with batch 2's head against its own nightly, no project's Types or
Instantiations gap to Go moved by more than 0.05 percentage points, single-threaded or with four checkers (the largest
is opencode-core with four checkers, Types -1.39% to -1.44%). Instantiations stay within 0.08% of Go on every project,
and Types stay 0.06% to 10.8% below Go, the part of the old gap that #1236 left. Symbols equal Go's on 21 projects;
lobehub has 2 fewer single-threaded, as at batch 2, and 5 fewer with four checkers (6 at batch 2).

Batch 2's head against this batch's head, single-threaded user-space instructions and peak RSS, two alternating runs
each: default mode -0.38% instructions (geometric mean; -1.51% on Compiler-Unions to +0.80% on cal-diy) and -0.39% peak
RSS (-2.3% to +0.9%); `--fast` -0.46% instructions (-1.62% to +0.74% on mui-docs) and -0.36% peak RSS (-1.1% to +1.0%).
No project got more than 0.8% slower. The two builds print identical output on 20 projects; on webpack and
Compiler-Unions the elaboration text of a few errors differs, as it does between the two Go nightlies (the pin move
re-recorded those benchmark snapshots from Go).

A first run before the rebase over #1236 (batch 2's earlier head `99a88937` against this batch on top of it) gave the
same diagnostics result and speed. Its one gap past 0.1 points, opencode-core with four checkers (Types -4.45% to
-4.64%), was Go's own four-checker Types total falling 3.5% between the two nightlies while the difference stayed at
about 106,000 types.

### Batch 3 review

An independent review compared each of the batch's commits with its Go commit and found nothing high or medium. Two low
findings were fixed in the entries they belong to: Go's `getAmbientModules` handler sorts the checker's cached slice in
place, so entry 87's handler now writes the sorted order back (`Checker::reorder_ambient_modules`) and later string
completions see the same order as Go's; and two `tsrs_lint` comments that still called TS1450 a message were updated
with entry 92. The third, stale commit and line-ending text in `tools/gen-diagnostics/README.md`, is left for a README
pass, with the method counts and override-file list in `crates/tsrs_api/src/checker/README.md` and the
reference-encodings commit and "Go would panic" line in `crates/tsrs_api_codec/README.md`.

### Batch 3 review fixes

A second review, after the pull request opened, found two differences from Go in the batch's new Node API methods;
both are fixed in commits after the pin commit. `getBigIntLiteralType` copied the digits into the checker's arena
before looking the value up, so each repeated request kept another copy; the bigint cache is now searched with the
borrowed digits and copies them only for a new value. A scan of the other ten new checker methods found one more
request that left memory behind: `isImplementationOfOverload` built an emit context and resolver per request (Go does
too, and collects them), and now calls `emitresolver::is_implementation_of_overload`, which reads only the checker.
`repeated_requests_leave_the_api_checker_arena_as_it_was` repeats a request of each of the 11 methods except
`getPropertySymbolOfDestructuringAssignment`: the checker's destructuring check builds a synthetic element access
(`get_synthetic_element_access`, as Go's does) on every call, so each request keeps 88 bytes; that is the checker's
flow code, which the language service reaches too, and is not changed here. Second,
`getNumberLiteralType`'s "invalid number literal value" error, which Go returns from its handler after the params
decoded, came back wrapped as an unmarshal error; dispatch now leaves it as written, and floats in it use
`gocompat::format_float_g` (Go's shortest digits, an exact tie taking the even digit, where Rust's `{:e}` rounds up).
The JSON writer had the same tie problem and now uses the ECMAScript formatter. The README pass the earlier review
left is done: localization data and scripts, the checker lane's method counts and override files, and the codec's
golden commit and decoder-error note.

## Batch 4: `7.1.0-dev.20261106.1` → `7.1.0-dev.20261113.1`

### 97. `ee71fb304a` — Add missing Program and Project methods to the Node API

Upstream `ee71fb304a5b2c956bb1e1af8d94d9b24613abf4` (#64988) adds the API method `getProgramStatistics` and, in the SDK,
`Program.getRootFileNames`, `Program.getProjectReferences` and `Program.getStatistics` (sync, async and generator
forms). `getProgramStatistics` answers the node, identifier and symbol counts summed over the program's files (the
symbols plus the API checker's own), the API checker's type and instantiation counts and the sizes of its four relation
caches; it reads the persistent API checker, so the counts grow with earlier checker requests and no diagnostics are
computed. Go adds the `proto.go` constant, unmarshaler (`GetProjectDiagnosticsParams`) and `ProgramStatisticsResponse`,
the `session.go` handler, `Checker.GetRelationCacheSizes` (`exports.go`) with its `RelationCacheSizes` struct
(`types.go`), and `Program.GetOptionsDiagnostics` (`program.go`: the program diagnostics without a file or in a root or
referenced config file, plus those config files' include diagnostics), which nothing calls yet. It also switches
`ConfigFileResponse.projectReferences` from `omitempty` to `omitzero`: an empty, non-nil reference list (a program
created with `projectReferences: []`) now answers `[]`, and nil stays omitted.

tsrs follows it. `tsrs_checker` gets `RelationCacheSizes` (`types.rs`) and `get_relation_cache_sizes` (`exports.rs`),
and `tsrs_compiler`'s `program.rs` gets `get_options_diagnostics`, also without a caller. Like Go's other `setupChecker`
handlers, the new handler is in the checker lane (`handlers_types.rs`, dispatched in `dispatch.rs`; `Setup::program`
gives it the program), with Go's fields in Go's order. `methods.rs` (190 methods; the new one checker-owned and
`Partial`), `PARAMS_TYPES`, `paramfields.rs` and the coverage table (the row `Tested`) follow `proto.go` at this commit.
As for entries 77, 87 and 91, `tools/port/generated.mjs` refuses to run while ts-ref is ahead of the pin: its API
inventory step was done by hand (the generated header names the Cargo pin, so it stays) and its other steps have no
changed input. For `omitzero`, `config_file_response` now writes `projectReferences` unless the command line's
references are nil (`project_references_is_nil`, already exact for parsed tsconfigs). Programs created through the API
did not keep that apart: `APICreateProgramRequest.project_references` becomes an `Option` (Go's nil-able slice), set
when the request has a `projectReferences` array, and `tsrs_project` carries it through
`update_or_create_synthetic_project`, `new_synthetic_project`, the inferred-project helpers and
`new_inferred_project_command_line`, which records it in `project_references_is_nil`; deciding whether a program changed
still compares only the references' contents, as Go's `projectReferencesEqual` does. The SDK copy is synced to this
commit and `npm/tsrs/UPSTREAM.json` records it; no patch is affected (upstream's `scripts/generateSync.ts` change is not
part of the copy). `docs/NODE_API.md`'s matrix has the new row (190 methods, checker 131). `npm/sdk/METHODS.md` and the
recorded-run counts in `docs/NODE_API.md` and `docs/COMPATIBILITY.md` describe the recorded run at the pin and are
redone at the pin move. The published pin is unchanged.

Validation: Go's `session_program_test.go` is ported as `crates/tsrs_api/tests/integration/session_program_test.rs`
(`tsrs_contentmappertest` becomes a `tsrs_api` dev-dependency). `program_source_file_includes_supplemental_file` gets a
content mapper's supplemental file through `getSourceFile` from a language-server-attached session although the snapshot
has no such file (upstream adds the test, not the behavior; tsrs's `getSourceFile` is unchanged), and
`program_statistics_use_api_checker` checks that the response equals the counts read from the program's API checker
after a `getTypeAtLocation` on it, and that an unknown project is a "not found" error. All 150 `tsrs_api` and 164
`tsrs_project` integration tests, warnings-denied Clippy on `tsrs_api`, `tsrs_project`, `tsrs_checker` and
`tsrs_compiler`, rustfmt, the source lint and `sync-upstream.mjs --check` (205 files) pass. Upstream's suites at this
commit (`run-upstream.mjs --suite all --source-commit`, Linux dev box, no trace) pass 1,040 of 1,043 tests with 3 todo
on both the source-built Go oracle and a dev build of tsrs; `sync/api.test.ts`, `async/api.test.ts` and
`sync/api-generators.test.ts` pass 846 of 846 on both, the 15 new tests and the new generator parity case included
(among them the empty `projectReferences: []` answer). No compiler, checker-path or language service behavior changes,
so the gate should show no conformance pass-list change in either history and no tsc/tsbuild/watch scenario change; with
`--node-api`, the SDK copy at `ee71fb304` and the new upstream tests passing on both binaries.
Gate: `g97-ee71fb304`; results in the batch 4 gate table at the end of this file.

### 98. `6aa91ad401` — Enable Node proxy support for GitHub App token steps

Upstream `6aa91ad4015c3e6d0a8dc00ada77bbe842c1dc18` (#65349) sets `NODE_USE_ENV_PROXY=1` on the two script steps of its
Azure Pipelines template `tools/pipelines/steps/create-github-app-token.yml`, so the Node script that mints and revokes
a GitHub App token honors the build agents' proxy settings. tsrs has no copy of upstream's pipelines. The upstream
`tsc/` tree (`223f7e99793a`) and `packages/typescript/` tree (`05cc70b1d283`) are identical before and after the
commit, so no compiler, SDK, fixture or generated input changes: this is an evidence-only entry, the result of the gate
on entry 97 applies unchanged, and the commit gets no gate of its own. The published pin is unchanged.

### 99. `c2f266ba59` — Add a regression test for an inference recursion hang

Upstream `c2f266ba5929b692b7f42eb9050cbde8a47f7988` (#65362) adds the compiler fixture
`inferFromTypeArgumentsNoInfiniteRecursion.ts` with its error, `.types` and `.symbols` baselines. Checking
`ReturnType<typeof createHandler>` instantiates a generic signature in the context of another, and inferring between
the type arguments of nested instantiations of the same type aliases used to recurse through `inferFromTypes` and
`inferFromTypeArguments` without end (#64701); the fixture now expects the check to stop with TS2589. No Go source
changes: upstream says the hang was fixed by #64553 ("Cache inferences made from type arguments"), which added no test,
and the `packages/typescript/` tree is identical before and after the commit.

This is an evidence-only entry: tsrs has had #64553 since the previous catch-up (`notes/typescript-623-ports.md`
entry 11: alias and reference type-argument inference go through `invoke_once` in `inference.rs`), and no tsrs file
names the fixture. On the Linux dev box, Go built at `c8e9b7d25^` (just before #64553) was still checking the file
after 13 minutes, while Go at this commit checks it in 0.6 s. With `ts-ref` at this commit, the fixture passes its
errors, `.types`, `.symbols` and `.js` baselines in the Go history and in fast mode with canonical history (source
maps skipped, as it emits none). A `ci`-profile `tsrs` checks it single-threaded in 0.44 s with Go's TS2589 and Go's
counts (1,893,104 instantiations, and the same 5,856 types above an empty file's). The next gated commit should show
`compiler/inferFromTypeArgumentsNoInfiniteRecursion` as a gained pass in both histories (suite, `.types`, `.symbols`
and `.js` lists) and no losses. No Rust, test or generated code changes, so this commit gets no gate of its own. The
published pin is unchanged.

### 100. `64aa467e8e` — Make concurrency regression tests independent of wall time

Upstream `64aa467e8e913e1d212eca4580a3c5587cb758f7` (#65353) moves ten Go concurrency tests into `testing/synctest`
bubbles, so a deadlock is reported when every goroutine of the test is blocked instead of when a wall-clock deadline
(100 ms to 30 s) passes, and a slow race build can no longer fail them; "still blocked" checks use `synctest.Wait()`
instead of a short sleep. It also adds that rule to its coding-assistant instructions. Only `_test.go` files change; the
compiler, the `packages/typescript/` tree and every baseline are unchanged.

tsrs has no synctest, so where a port of a changed test exists it follows the change by dropping the short deadlines
that turn slowness into a failure. `test_host_closes_process_when_read_loop_fails` (tsrs_contentmapper) waited 1 s for
the mapper process to close and now waits up to 10 s, as a guard against hanging only;
`test_async_conn_run_waits_for_request_after_peer_closes` (tsrs_ipc) now waits for the handler to start with the file's
10 s `PATIENCE` instead of 1 s. Its 100 ms "Run has not returned" window stays, as does the one in tsrs_project's
`queue_close_waits_for_active_tasks`: they stand in for `synctest.Wait()`, and a slow machine can only make them pass.
`test_host_reports_initialization_timeout_before_closing_process` still takes the real five-second initialize timeout
(Go's now runs on the fake clock, which tsrs has no counterpart for), and
`test_async_conn_call_after_read_loop_failure_returns_immediately` keeps its 1 s call deadline, as Go does inside its
bubble (the call must fail at once). Nothing else applies: tsrs's `TestBuildScheduling` counterpart
(`orchestrator_scheduling_test.rs`) checks the computed order without threads or timers,
`TestAsyncConnRunCancelsHandlersOnEOF` is not ported (tsrs handlers get no context), and
`TestBuildWatchStopsWhenContextIsCancelled` has no tsrs port. The published pin is unchanged.

Review fixes: `TestCompletionWithSymbolsAndExistingImportDoesNotDeadlock` is ported to `session_completion_test.rs`
(tsrs_api): a language-server-attached session completes `someV` with symbols in a file that already imports
`otherValue` from the module that exports `someValue`, the request running on its own thread with a 60 s bound in place
of Go's deadlock detection. `TestContentMapperWatchLifecycle` is ported to the tsctests `watch_test.rs` (tsrs_execute),
whose `TestSys` now counts the mapper processes it spawns and closes as Go's recording spawner does: in `--watch` and
`-b --watch`, replacing the mapper package closes one process and spawns one, removing the mapper closes it, and adding
it back spawns one; Go's final cancellation has no tsrs counterpart. The ipc test now first waits until `notify` reports
the closed connection, which the read loop records just before Run waits for its handlers, so its 100 ms window can no
longer pass only because the read loop had not yet seen the close; the queue test keeps its window, because `close()`
gives no outside sign that it has started waiting (its one visible effect, `enqueue` dropping tasks, shows only as a
task that does not run). The touched crates' integration tests (tsrs_api 155, tsrs_execute 19, tsrs_ipc 33, the ipc test
20 times more), the 11 content-mapper tsc/tsbuild scenarios and warnings-denied Clippy pass on the dev box.

Validation: on the dev box the `tsrs_contentmapper` (35) and `tsrs_ipc` (33) integration tests pass, and Clippy with
warnings denied is clean on both crates. No compiler behavior changes, so the gate should show no conformance,
scenario or other pass-list change. Gate: `g100-64aa467e8`; results in the batch 4 gate table at the end of this file.

### 101. `c1181741ae` — Require `declare` before `abstract` in class declarations

Upstream `c1181741ae6ecbfe0f7588aa2e4f013dc23ccaaa` (#65360) reports TS1029 ("'declare' modifier must precede 'abstract'
modifier.") on the `declare` of `abstract declare class B {}`, in `.ts` and `.d.ts` files and after `export` (#65356:
modifier-order validation accepted both orders); `declare abstract class` stays valid. `checkGrammarModifiers`'s
`declare` case gains the check right after "already seen", skipped for reparsed (JSDoc-derived) modifiers like the other
ordering checks. It adds the compiler fixture `declareAbstractModifierOrder.ts` with its error, `.types` and `.symbols`
baselines; no other baseline and no `packages/typescript/` file changes.

tsrs adds the same branch in the same place in `check_grammar_modifiers` (`grammarchecks.rs`), using the function's
existing `modifier_not_reparsed`. No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the new fixture passes every baseline it has in the Go history
and in fast mode with canonical history (its error baseline fails without the change), and the 213 fixtures matching
`abstract`, `modifier` or `declare` (case-insensitive) have no failure in either history. The `tsrs_checker`
integration tests and warnings-denied Clippy on `tsrs_checker` pass. The gate should show
`compiler/declareAbstractModifierOrder` as a gained pass in both histories (suite, `.types` and `.symbols` lists, and
`.js`, which it does not emit) and no losses. Gate: `g101-c1181741a`; results in the batch 4 gate table at the end of
this file.

### 102. `fa62f87fbe` — Preserve the getter's type annotation in accessor decorator metadata

Upstream `fa62f87fbebdb0981b1652658866a7fa88bffc3f` (#65343) fixes `emitDecoratorMetadata` for a decorated accessor
pair whose setter parameter has no type annotation: `design:type` came from the setter alone, so `get x(): string`
with `set x(value)` emitted `Object`, and now falls back to the getter's annotation and emits `String`.
`getAccessorTypeNode` (`tstransforms/typeserializer.go`) returns the setter's parameter annotation only when there is
one, then the getter's. The fixture `decoratorOnClassAccessor8.ts` gains seven classes (decorator on either accessor,
either order, getter only, an `any` setter, static) and its `.js`, `.types` and `.symbols` baselines grow; no
`packages/typescript/` file changes.

tsrs makes the same change in `get_accessor_type_node` (`tstransforms/typeserializer.rs`); the existing
`get_set_accessor_type_annotation_node` already takes an optional setter. No deviation from Go. The published pin is
unchanged.

Validation, on the dev box with `ts-ref` at this commit: `decoratorOnClassAccessor8(target=es2015)` passes its `.js`,
`.types` and `.symbols` baselines in the Go history and in fast mode with canonical history (its `.js` baseline fails
without the change), and the 995 fixture variants matching `decorat`, `metadata` or `accessor` (case-insensitive) have
no failure in either history. The `tsrs_transformers` integration tests and warnings-denied Clippy on
`tsrs_transformers` pass. The gate should show `decoratorOnClassAccessor8(target=es2015)` staying in both histories'
pass lists (it passed against the old baselines at the previous commit) and no other change. Gate:
`g102-fa62f87fb`; results in the batch 4 gate table at the end of this file.

### 103. `f2dc8795ef` — Insert a semicolon before an escaped keyword on the next line

Upstream `f2dc8795efe4244f2edd9296de46f989df4a20ae` (#64885) fixes #64883: in a class, a field initializer followed by a
line holding `\u{69}n` or `instanceof` parsed the escaped name as the binary operator `in`/`instanceof` continuing the
initializer, instead of as the next member (escaped keywords are identifiers there, and ASI applies).
`parseBinaryExpressionRest` now stops before an operator token that follows a line break and contains a Unicode escape,
when the left operand is present. Outside classes such a line now ends the statement too (`x` then `in` reports TS1109
instead of parsing `x in`), and `"a" in {}` on one line still reports TS1260. The fixture
`scannerUnicodeEscapeInKeyword2.ts` gains ten files (TypeScript and `checkJs` JavaScript classes, statements and
private-name cases) and its error, `.js`, `.types` and `.symbols` baselines grow; no `packages/typescript/` file
changes.

tsrs adds the same check in the same place in `parse_binary_expression_rest` (`crates/tsrs_parser/src/parser_3.rs`),
with the scanner's existing `has_unicode_escape` and `has_extended_unicode_escape` and `ast::node_is_present`. No
deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: `conformance/scannerUnicodeEscapeInKeyword2` passes its
errors, `.js`, `.types` and `.symbols` baselines in the Go history and in fast mode with canonical history (all four
fail without the change), and the 504 fixture variants matching `unicode`, `escape`, `scanner`, `asi`, `instanceof`,
`parserin`, `binaryop` or `keyword` (case-insensitive) have no failure in either history. The 12 `tsrs_parser`
integration tests and warnings-denied Clippy on `tsrs_parser` pass. The gate should show
`conformance/scannerUnicodeEscapeInKeyword2` staying in both histories' suite, `.types`, `.symbols` and `.js` pass lists
(it passed against the old baselines) and no other change. Gate: `g103-f2dc8795e`; results in the batch 4 gate table at
the end of this file.

### 104. `a3a2070464` — Update dependencies

Upstream `a3a20704642a0021a74bc56d266ef05be0604813` (#65131) bumps upstream's npm and Go dependencies. Three parts
reach tsrs. (1) The SDK's vendored vscode-jsonrpc goes from 9.0.2 to 10.0.0: a dispatched request that rejects now
frees its parallelism slot, the response trace names a failed request's error, the pipe and socket transports gain
`close()`, the runtime layer gains `crypto.randomUUID` (which `src/api/async/jsonrpc.ts` now installs), and a failed
request write no longer rethrows after rejecting the request; `src/vscode/protocol.generated.ts` gains
`InlayHintParams.partialResultToken`. (2) vscode-languageclient 10.1.1 → 11.0.0 brings a meta model in which
`InlineValueParams`, `InlayHintParams` and `InlineCompletionParams` also extend `PartialResultParams`, so Go's
`lsp_generated.go` gives each an optional `partialResultToken` (Go's server never reads it). (3)
`@unicode/unicode-15.1.0` 1.6.17 → 2.1.0 renames the modules `generate-unicode-data.mts` imports to `.mjs`; upstream's
generated tables do not change. The rest (dprint and its config, chokidar, the VS Code extension's client and vsce,
Node and npm versions, a pipeline step, `tsc/go.mod` and `tools/go.mod`) has no tsrs counterpart. Of the Go modules
tsc imports, x/text 0.42 → 0.43 changes only `unicode/bidi` and `secure/bidirule`, which tsc does not use (its
`language` and `unicode/norm` packages are byte-identical); klauspost/compress serves only the diagnostic generator's
gzip; x/sys, x/term, x/sync and go-winio are OS plumbing; the Go version line, and so `encoding/json`, is unchanged.
Nothing tsrs copies from Go's output changes.

tsrs syncs the SDK with `node npm/sdk/sync-upstream.mjs --source-commit` (ten files change). vscode-jsonrpc 10.0.0
removes the same `throw error;` that `npm/sdk/patches/vscode-jsonrpc-send-request-write-error.patch` removed, so that
patch is retired: deleted, dropped from `PATCHES`, and gone from `UPSTREAM.json` `patchedFiles`.
`vscode-jsonrpc-msgpack-version.patch` keeps its one change, moved from line 34 to 36 (upstream added `homepage` and an
`@types/node` dev dependency above it); the async connection-loss patch applies unchanged. `npm/README.md` still lists
the retired patch (READMEs are not edited in this catch-up). `tools/gen-lsproto/fetchModel.mts` refetches
`metaModel.json` for client 11.0.0 (only the three `PartialResultParams` mixins change; the schema file is unchanged)
and `generate.mts` regenerates `lsp_generated.rs` with the three fields, listed as private like every other params
type's unused `partial_result_token`; `docs/LSP.md` names client 11.0.0. The stringutil generator stays on
`@unicode/unicode-15.1.0@1.6.17`: 2.1.0 carries the same Unicode 15.1.0 data (decoded, the five case mappings, both
property range lists and both property code-point sets are identical) in a new encoding (Brotli and a delta format
instead of gzip-compressed JSON), which the Rust task would need a new decoder for with no change in output. No
deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the `tsrs_lsproto` integration tests and warnings-denied Clippy
on `tsrs_lsproto` pass; the Go codec oracle recorded afresh at this commit (6824 cases, 12 of them sending
`partialResultToken` to the three changed types; not committed, since re-recording reshuffles every random case)
matches tsrs line for line, as does the committed one. `cargo run -p tsrs_generate_stringutil -- --check` reports the
table up to date, `sync-upstream.mjs --check` matches, the `tsrs_api_transport` round trip through the pinned Node
clients (now on vscode-jsonrpc 10.0.0) passes, and the connection-loss repro against the synced SDK and a tsrs build
settles all five cases with no unhandled rejection, without the retired patch. The gate should run `--fourslash` and
`--node-api` and show no pass-list change. Gate: `g104-a3a207046`; results in the batch 4 gate table at the end of this
file.

### 105. `f7973164a5` — Fall back to inotify when fanotify rejects a mount with EXDEV

Upstream `f7973164a5f079a2d8b88d0fdb39347222549124` (#65325) makes Go's Linux file watcher use inotify for a directory
whose mount fanotify rejects with `EXDEV`, instead of failing the watch:
`maybeWrapUnsupportedFilesystem` (`fswatch/fanotify_linux.go`) now tags `EXDEV`, like `EOPNOTSUPP`, `ENOTSUP` and
`ENODEV`, with `ErrFilesystemUnsupported`, which the fallback watcher answers by switching that directory to inotify.
Its test adds `EXDEV` and checks bare as well as wrapped errnos. Only those two files change; the `packages/typescript/`
tree is identical.

tsrs has no fanotify backend (`crates/tsrs_fswatch` documents `fanotify_linux.go` as not ported: its fanotify watcher
reports itself unavailable, so Linux always uses inotify, the watcher Go now falls back to here), so there is nothing
to port and no Go test with a tsrs home: this is an evidence-only entry. The published pin is unchanged.

Validation, on the dev box (Linux): the 42 `tsrs_fswatch` integration tests pass. The commit gets no gate of its own;
the gate on entry 104 covers it.

### 106. `1623a1991a` — Drop old references and code relating to the tsgo name

Upstream `1623a1991a9d669557235274316294ec1df25709` (#65373) renames the leftover "tsgo" names: the scenario baselines'
command line now reads `tsc <args>` (`execute/tsctests/runner.go`, which rewrites every tsc, tsbuild, tscWatch and
tsbuildWatch baseline), the LSP's project-loading progress tokens become `typescript-loading-N` (`lsp/progress.go`),
the API pipe names `typescript-api-…` (`lsp/server.go`, and the private socket directory in `ipc/transport_unix.go`),
the trace's process name `tsc` (`tracing/tracing.go`), the SDK's Windows sync pipe `typescript-sync-…` and its spawn
error "Failed to start tsc process", and test-only names (`TS_CONTENT_MAPPER_HELPER`, `TS_PRIVATE_PIPE_HELPER`,
`TS_BASELINE_TRACKING_DIR`, the `ts932` paths of the URI converter tests, a monorepo scenario's package name). Two
compiler fixtures only reword a comment. The rest is build, release, CI, README and VS Code extension work.

tsrs follows every name it prints or creates: `crates/tsrs_lsp/src/progress.rs` and `server.rs`
(`generate_api_pipe_name`), `crates/tsrs_api_transport/src/transport_unix.rs` (`bind_private`), the tsctests harness's
`execute_command` (`crates/tsrs_execute/tests/integration/tsctests/mod.rs`, which writes the baseline header), and the
tests that check those names or mirror the Go tests (`server_apisession_test.rs`, `transport_unix_test.rs`,
`lsconv/converters_test.rs`, `tsrs_contentmappertest`'s `mapper_test.rs`). The SDK copy is synced with
`node npm/sdk/sync-upstream.mjs --source-commit` (`client.ts`, `syncChannel.ts`); the async connection-loss patch on
`client.ts` still applies unchanged. Nothing else applies: tsrs has no trace writer (`--generateTrace` warns), no
baseline tracking, and its own `npm/tsrs/lib/getExePath.js` (which resolves the `tsrs` binary, not a `tsc`/`tsgo` bin
name) and `package.json`; its `tsdk/tsgo` shim stays, since the VS Code extension still looks for a `tsgo` bin in
packages not named `typescript`. tsrs's own test helper names (`TSRS_PRIVATE_PIPE_PERMISSION_HELPER`, the Windows test
pipe) stay tsrs names. No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the `tsrs_api_transport` unix transport tests, the
`tsrs_lsp` API-session and progress tests, the `tsrs_ls` URI converter tests, `tsrs_contentmappertest` and the
`showConfig` baselines pass, as does warnings-denied Clippy on the five touched crates; `sync-upstream.mjs --check`
matches. The scenario tables dumped at this commit (765, as before; the deleted
`tsc/commandLine/adds-color-when-FORCE_COLOR-is-set.js` baseline had no Go test) replayed one group per process give
735 passes and the same 30 failures as before (`--init`, `--help`, `--locale`, `--generateTrace`, and seven others),
none of them on the header line. The gate should run `--fourslash` and `--node-api` and show no pass-list change in
conformance or the scenario replay (the two compiler fixtures only reword a comment). Gate: `g106-1623a1991`; results in
the batch 4 gate table at the end of this file.

### 107. `f9473126ae` — Encode LSP messages directly instead of via MarshalJSON

Upstream `f9473126ae8354a25052da50a79e3abfbb3ec520` (#65407) makes the language server's `lsproto.Message` implement
json/v2's `MarshalJSONTo` (encode the wrapped request, notification or response straight into the caller's encoder)
instead of `MarshalJSON` (encode it into a separate byte slice that json/v2 then validates and copies into the output),
so each message the server writes is encoded once. The output does not change: run on the dev box, the new Go test
`TestMarshalMessage` (each wrapped message encodes exactly like the bare message, with invalid UTF-8, HTML characters
and quotes in the text) also passes at the parent commit, and the error texts for a value nested past the 10000-level
limit and for a NaN are the same before and after. Upstream also adds a benchmark of a 2000-item completion response.

tsrs's encoder already works the new way: `Message::to_json` (`crates/tsrs_lsproto/src/lsproto_jsonrpc.rs`) returns
the wrapped message's own value and the LSP writer marshals it once, so no code changes. The Go test is ported as
`test_marshal_message` in the new `crates/tsrs_lsproto/tests/integration/lsproto_jsonrpc_test.rs` (named after the
source file, which is `lsproto_jsonrpc.rs` because the crate also holds Go's `jsonrpc` package). Two differences from
Go: a Rust string cannot hold Go's invalid byte `\xff`, so the text carries the U+FFFD that Go writes for it, and the
test also checks each message against Go's exact encoding, recorded from Go at this commit, since tsrs's encoder is
its own code rather than json/v2. The benchmark is not ported (tsrs has no home for Go's package benchmarks, as in
entry 33). The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the 38 `tsrs_lsproto` integration tests pass, including the
new one, as do warnings-denied Clippy on `tsrs_lsproto`, rustfmt and the source lint. With only a test added, the gate
should show no pass-list change in either history or the scenario replay; it needs no `--fourslash` or `--node-api`.
Gate: `g107-f9473126a`; results in the batch 4 gate table at the end of this file.

### 108. `923d95a95c` — Collect garbage before writing allocation profiles

Upstream `923d95a95c9e232f2349328f1e71491ca3622156` (#65408) runs a Go garbage collection (`runtime.GC()`) just before
writing an allocation profile, both at the end of a `--pprofDir` profiling session (`ProfileSession.Stop`) and for the
language server's custom save-allocation-profile request (`SaveAllocProfile`), because Go's profile only reflects the
heap as of the last completed collection, which can be long before the end of the run. Only
`tsc/internal/pprof/pprof.go` changes; no output, fixture, baseline or SDK file changes.

Nothing in tsrs corresponds: Rust has no garbage collector or runtime heap profile, and Go's `pprof` package is not
ported (`docs/PORTING.md`; `--pprofDir` only prints Go's message and writes no profile, and the server's
save-heap-profile and save-allocation-profile requests answer as not ported, `crates/tsrs_lsp/src/server.rs`), as in
entry 96. This is an evidence-only entry and the commit gets no gate of its own; the gate on entry 107 covers it. The
published pin is unchanged.

### 109. `24e587ab1a` — Avoid recursive LSP watches on macOS home-directory roots

Upstream `24e587ab1a1d5cf50e4fbfe5f5e289857b2f0548` (#65393) stops the language server from asking the editor to watch
all of `/Users` (or one user's whole home directory) recursively when module resolution looked up files such as
`/Users/package.json` and `/Users/name/package.json` outside the workspace. `perceivedOsRootLengthForWatching`
(`project/watch.go`) now treats `/Users/<name>` as one root component, as it already did `/home/<name>` and
`C:/Users/<name>`, so those lookups fall below the minimum watch depth and are ignored rather than merged into a
`/Users` watcher. The check is on the path, not the platform: `pathComponents[1] == "home" ||
strings.EqualFold(pathComponents[1], "Users")`, on every OS and in any letter case. Upstream adds three `/Users`
cases to `TestGetPathComponentsForWatching` and a new `TestResolutionLookupWatcherOmitsMacOSHomeDirectories`.

tsrs follows in `perceived_os_root_length_for_watching` (`crates/tsrs_project/src/watch.rs`), with the same condition
(`stringutil::equal_fold`, tsrs's port of Go's `strings.EqualFold`). Both Go tests are ported to
`crates/tsrs_project/tests/integration/watch_test.rs`: `get_path_components_for_watching`, all of Go's cases (the
test had no tsrs counterpart before), and `resolution_lookup_watcher_omits_macos_home_directories`, for both case
sensitivities. To reach them from the integration tests, `get_path_components_for_watching`,
`new_recursive_directory_watcher` and `PatternsAndIgnored::ignored` become `pub`. No other deviation from Go. The
published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the 166 `tsrs_project` integration tests pass, including the
two new ones, which both fail with the condition reverted; the `tsrs_lsp` watch tests, warnings-denied Clippy on
`tsrs_project`, rustfmt and the source lint pass too. No compiler fixture or baseline changes upstream, so the gate
should show no pass-list change in either history or the scenario replay; it runs `--fourslash` because the language
server's project watching changes. Gate: `g109-24e587ab1`; results in the batch 4 gate table at the end of this file.

### 110. `46ce96f5ed` — Bump the github-actions group with 3 updates

Upstream `46ce96f5ed8614407643e03d5272307d59d4bdb0` (#65397) moves the pinned `github/codeql-action` steps (`init`,
`analyze` and `upload-sarif`) in its `.github/workflows/codeql.yml` and `scorecard.yml` from v4.39.1 to v4.39.3. tsrs's
own workflows are separate and are not synced from upstream's. The upstream `tsc/` tree (`a77b524e352b`) and
`packages/typescript/` tree (`e755a1f20969`) are identical before and after the commit, so no compiler, SDK, fixture or
generated input changes: this is an evidence-only entry, the result of the gate on entry 109 applies unchanged, and the
commit gets no gate of its own. The published pin is unchanged.

### 111. `87e2b2b5f8` — Go to a content-mapped file from its module specifier

Upstream `87e2b2b5f8d8c2b168904ad65edbddd5b3f3b58f` (#65009) makes go-to-definition on the module specifier of an
import or re-export of a content-mapped file (a `.vue` file through a mapper, say, reached by a relative path or a
`paths` alias) open the original file at its start. The module's declaration is the mapped source file itself;
`createDefinitionLocations` (`ls/definition.go`) used to map that whole transformed file back through its span map like
any other declaration, and now, for a source-file declaration whose file has a content mapper, adds one link to the
file's original name with zero target ranges (deduplicated on the file and the range 0-0) and skips the usual name and
context ranges. Upstream adds the Go fourslash test `TestContentMapperModuleSpecifierDefinition` and its baseline.

tsrs follows in `create_definition_locations` (`crates/tsrs_ls/src/definition.rs`) with the same check
(`decl.kind() == Kind::SourceFile` and a non-empty `content_mapper()`), the same deduplication key and a link to
`original_file_name()` with default ranges, before the `@this` name adjustment tsrs already has. No deviation from Go.
The Go fourslash test runs from `ts-ref` against tsrs's Rust port of the test mappers, so nothing is copied. The
published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: through `tools/go-fourslash/run.mjs` (Go tests extracted at
this commit), the 340 groups matching `ContentMapper|Definition` (the 59 content-mapper groups, including the new one,
and the go-to-definition, type-definition and source-definition groups) give 339 passed, none failed and one skipped
(upstream's own skip of `TestAmbientShorthandGotoDefinition`); against the server built at the parent commit the same
run fails only the new test, on its baseline. The `tsrs_ls` definition integration test, warnings-denied Clippy on
`tsrs_ls`, rustfmt and the source lint pass. No compiler fixture changes upstream, so the gate should show no
pass-list change in either history or the scenario replay, and with `--fourslash` gain
`TestContentMapperModuleSpecifierDefinition` and lose nothing. Gate: `g111-87e2b2b5f`; results in the batch 4 gate
table at the end of this file.

### 112. `2fcf9bb833` — Publish PR builds to npm for installation and the Playground

Upstream `2fcf9bb8330e6a85544b6e6f74cf61b14430c794` (#65406) adds a `pr-build.yml` workflow and Herebyfile and
`tools/scripts/validate-pr-build.mjs` support for publishing pull-request builds under a separate npm scope, and makes
its packages find their platform binaries in that scope: `packages/typescript/lib/getExePath.js` now takes the scope
from the package's own name instead of hard-coding `@typescript/`, and the VS Code extension's tsdk lookup follows.
tsrs ships its own `npm/tsrs/lib/getExePath.js`, which finds the `tsrs` binary in tsrs's `@tsrs/` platform packages
(the SDK sync copies only upstream's `lib/getExePath.d.ts`, whose signature is unchanged), and has no VS Code extension
or release pipeline of upstream's, so nothing applies. The upstream `tsc/` tree (`6e73be867c03`) is identical before
and after the commit, and `packages/typescript/` changes only in `lib/getExePath.js` (`e755a1f20969` to
`a6dfd1585ed9`), which the copy does not include, so `npm/tsrs/UPSTREAM.json` and the copy stay valid. This is an
evidence-only entry, the result of the gate on entry 111 applies unchanged, and the commit gets no gate of its own. The
published pin is unchanged.

### 113. `490862d748` — Don't run go-test-wasm in merge queue CI

Upstream `490862d74820d177a7883cd5f52210c79cd67305` (#65321) skips the `go-test-wasm` job of its
`.github/workflows/ci.yml` for `merge_group` events. tsrs's own CI is separate. The upstream `tsc/` tree
(`6e73be867c03`) and `packages/typescript/` tree (`a6dfd1585ed9`) are identical before and after the commit, so no
compiler, SDK, fixture or generated input changes: this is an evidence-only entry, the result of the gate on entry 111
applies unchanged, and the commit gets no gate of its own. The published pin is unchanged.

### 114. `c19df2851a` — Skip code generation in CI

Upstream `c19df2851a8f991caf6f6a94b12c12ba7d1abd3a` (#65004) adds a `--generate` option to its Herebyfile (on by
default outside CI) so `tsc:build`, `build:watch`, `build:api` and `build:api:test` no longer regenerate sources in CI,
where the generated files are already checked in and verified. tsrs does not use upstream's Herebyfile; its own
generators run through `tools/gen-check.sh`, which CI uses to verify the checked-in output. The upstream `tsc/` tree
(`6e73be867c03`) and `packages/typescript/` tree (`a6dfd1585ed9`) are identical before and after the commit, so no
compiler, SDK, fixture or generated input changes: this is an evidence-only entry, the result of the gate on entry 111
applies unchanged, and the commit gets no gate of its own. The published pin is unchanged.

### 115. `bbcbce924a` — Fix PR package publishing

Upstream `bbcbce924a13164ca05f0276f34433925954971c` (#65416) follows up entry 112: the pull-request build workflow's
GitHub App token gets `pull-requests: write`, and `packages/typescript-wasip1-wasm/package.json` gains the `repository`
field npm's provenance check requires. tsrs has neither the workflow nor that package (its WebAssembly build is
`crates/tsrs_wasm` and `npm/tsrs-wasm`). The upstream `tsc/` tree (`6e73be867c03`) and `packages/typescript/` tree
(`a6dfd1585ed9`) are identical before and after the commit, so no compiler, SDK, fixture or generated input changes:
this is an evidence-only entry, the result of the gate on entry 111 applies unchanged, and the commit gets no gate of
its own. The published pin is unchanged.

### 116. `b7917e5e4c` — Adjust a folding range's end line only when its closing bracket is followed by code

Upstream `b7917e5e4c278f132ed19f777d968b6b1180fc24` (#65319) changes folding for clients that fold whole lines only
(`lineFoldingOnly`, as VS Code does): a range ending in a closing bracket now keeps its closing line inside the fold
unless something other than whitespace follows the bracket on that line (an `else`, a statement, a comment, or JSX
text), so a closed `if` block or function hides its `}` line instead of leaving it visible. `adjustFoldingEnd`
(`ls/folding.go`) decides this from the original text of a content-mapped file (mapping the range end back with
`FromLSPRangeToOriginal`, so host markup after a mapped `}` keeps the line visible), and otherwise from the TypeScript
text, treating JSX text starting on the same line as code. Upstream updates the expectations of the two existing
`foldingRangeLineFoldingOnly_test.go` tests and adds `TestFoldingRangeTerminatingLine`,
`TestFoldingRangeLineFoldingOnlyWithTrailingJSXText` and `TestFoldingRangeLineFoldingOnlyWithUnmappedTrailingMarkup`.

tsrs follows in `adjust_folding_end` (`crates/tsrs_ls/src/folding.rs`) with the same two branches, using
`is_content_mapped`, `original_text` and `Converters::from_lsp_range_to_original` for the content-mapped case and
`astnav::get_token_at_position`, `ast::is_jsx_text` and `astnav::get_start_of_node` for the TypeScript case, and
`stringutil::decode_rune` with `is_white_space_like` for Go's `utf8.DecodeRuneInString` scan. No deviation from Go. The
Go fourslash tests run from `ts-ref` against tsrs's Rust port of the test mappers, so nothing is copied. The published
pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: through `tools/go-fourslash/run.mjs` (Go tests extracted at
this commit), the 52 groups in the test files that verify folding or outlining ranges (including the 14 content-mapper
groups among them and the three new tests) give 51 passed, none failed and one skipped (upstream's own skip in
`getJSXOutliningSpans_test.go`). Warnings-denied Clippy on `tsrs_ls`, rustfmt and the source lint pass. No compiler
fixture changes upstream, so the gate should show no pass-list change in either history or the scenario replay, and
with `--fourslash` gain the three new folding tests and lose nothing (the two existing tests keep passing under their
new expectations). Gate: `g116-b7917e5e4`; results in the batch 4 gate table at the end of this file.

### 117. `df43aada64` — Strip content mapper extensions in moduleSuffixes lookups

Upstream `df43aada644be309fe8ceee3f1254b6eea25a549` (#65417) makes `moduleSuffixes` work for files handled by a content
mapper: with `"moduleSuffixes": [".web", ""]`, an import of `./card.box` (where `.box` is a mapper extension) now tries
`/card.web.box` before `/card.box`, instead of `/card.box.web`, because `tryFile` (`module/resolver.go`) strips the
longest matching content-mapper extension (the resolver's extra extensions, compared case-sensitively) when the name
has no TypeScript or JavaScript extension. Upstream adds the compiler fixture `contentMapperModuleSuffixes` with
`.errors.txt`, `.trace.json` and `.contentmapper` baselines (`.box` and `.long.box` imports resolve to their `.web`
variants, a missing variant falls back, and an extensionless import still fails).

tsrs follows in `ResolutionState::try_file` (`crates/tsrs_module/src/resolver.rs`): when
`try_get_extension_from_path` finds no extension and `extra_extensions` is not empty, it takes
`get_longest_extension_from_path` over the extra extensions (case-sensitive), as Go does. No deviation from Go. Entry
123 later reworks `tryFile` again (it passes the candidate's extension in); this change is not a bug that entry fixes,
so it is ported here. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the conformance runner skips `runExternalCode` fixtures, so
`contentMapperModuleSuffixes` is skipped in both the default history and `TSRS_FAST=1
TS_TEST_PROGRAM_SINGLE_THREADED=false TSRS_HISTORY=canonical`, as are the other 28 `contentMapper` variants and the 16
`moduleResolutionWithSuffixes` fixtures (Node10 resolution). Instead the fixture's files were run through the `tsrs` CLI
with `--runExternalCode`, using the end-to-end header mapper as its `mapper` package: the only diagnostic is upstream's
TS2307 at `main.ts(11,51)` and the resolution trace of the five imports is identical to upstream's `.trace.json`, while
the parent commit's build reports two extra TS2322 errors and resolves `./card.box` and `./card.long.box` to the
unsuffixed files. The `tsrs_module` tests (49 passed, 1 ignored), warnings-denied Clippy on `tsrs_module`, rustfmt and
the source lint pass. The gate should show no pass-list change in either history (the new fixture is a skipped
`runExternalCode` fixture) and no tsc/tsbuild/watch scenario change. Gate: `g117-df43aada6`; results in the batch 4 gate
table at the end of this file.

### 118. `08bb5df1d0` — Use org-local package feed in Pipelines

Upstream `08bb5df1d05ab67c6f852b3a174dfd74f1920b2a` (#65418) points its Azure Pipelines npm setup steps
(`tools/pipelines/steps/setup-node-npm-ci.yml`, `setup-vsce.yml`) at an organization-local package feed, and its
Herebyfile now fetches the locked platform packages for release with `npm pack` (checking the lockfile's integrity)
instead of downloading the tarball URL itself. tsrs has no copy of upstream's pipelines or Herebyfile. The upstream
`tsc/` tree (`ff31708b0b42`) and `packages/typescript/` tree (`a6dfd1585ed9`) are identical before and after the
commit, so no compiler, SDK, fixture or generated input changes: this is an evidence-only entry, the result of the gate
on entry 117 applies unchanged, and the commit gets no gate of its own. The published pin is unchanged.

### 119. `3195055a32` — Keep nested JSDoc properties after a property with a missing name

Upstream `3195055a3213d894cf7bee40748c8f0cab55c9ae` (#65022) stops a malformed nested JSDoc `@property` from ending its
parent's property list: in `@property {object} Args` followed by `@property {function(string)=} Args.onSave` and
`@property {((v: string) => void)=} Args.onCancel`, the unparsable `function(string)` type leaves the `onSave` tag with
a missing name, which `parseChildParameterOrPropertyTag` (`parser/jsdoc.go`) took for a non-nested tag, so the nested
list stopped there and `Args.onCancel` was lost. Go now skips that check for a child whose name is missing, so
`keyof Sig["Args"]` includes `onCancel` again. Upstream adds the compiler fixture `jsdocNestedPropertyTagInvalidType`
(`.errors.txt` with only the two TS1005 parse errors, `.types`, `.symbols`).

tsrs follows in `parse_child_parameter_or_property_tag` (`crates/tsrs_parser/src/jsdoc.rs`) with the same
`!ast::node_is_missing(child.name())` condition, in Go's position. No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: `jsdocNestedPropertyTagInvalidType` passes errors, types,
symbols and JavaScript in the default history and with `TSRS_FAST=1 TS_TEST_PROGRAM_SINGLE_THREADED=false
TSRS_HISTORY=canonical` (source maps skipped, `@noEmit`), while the parent commit's parser fails its errors and types
baselines. All 155 `jsdoc` fixture variants still pass (one upstream-skipped), as do the `tsrs_parser` tests,
warnings-denied Clippy on `tsrs_parser`, rustfmt and the source lint. The gate should gain the new fixture in both
histories (errors, types, symbols, JavaScript) and lose nothing, with no tsc/tsbuild/watch scenario change. Gate:
`g119-3195055a3`; results in the batch 4 gate table at the end of this file.

### 120. `753fc92a62` — Fix content mapper's virtual file module format

Upstream `753fc92a62a2ec34a18a88f0d3c337c957207d70` (#65432) makes every module-format question about a content-mapped
file (`GetEmitModuleFormatOfFile`, `GetEmitSyntaxForUsageLocation`, `GetImpliedNodeFormatForEmit`,
`GetModeForUsageLocation`, `GetDefaultResolutionModeForFile`, and the import and type-reference modes the file loader
computes) answer from the file's virtual name, so a `.vue` file mapped to `.cts` is CommonJS everywhere, not only in
its metadata (`getModuleFormatFileName`, `compiler/fileloader.go`). It also adds error TS18125 ("The content mapper
'{0}' returned virtual extension '{1}', whose module format does not match declaration output '{2}'."), reported by
`GetSyntacticDiagnostics` at the start of a mapped file whose virtual extension implies another module format than its
declaration output (named by the mapper's output extension and placed in the output directory's package.json scope);
failure stubs, supplemental files and JSON outputs are exempt (`getContentMapperModuleFormatDiagnostic`,
`compiler/program.go`). Upstream adds the compiler fixture `contentMapperModuleFormat` (three TS18125 errors), gives
`Widget.y.z` in `contentMapperOutputExtensions` and `contentMapperOutputExtensionsOverlap` a `.mts` virtual extension
so they stay error-free, documents the rule on `Definition.OutputExtensions` and `Result.VirtualExtension`, and adds
Go tests in `compiler`, `project` and `fourslash`. Its compiler test runner now baselines content-mapped text in copies
of the test files instead of overwriting them.

tsrs follows with `get_module_format_file_name` (`crates/tsrs_compiler/src/fileloader.rs`, taking a `P<SourceFile>`
because every caller has one, as in tsrs_checker's `Program` trait) at both of the loader's import-mode sites (tsrs's
prefetch and the main loop) and in `get_mode_for_type_reference_directive_in_file`, and in the five `Program`
methods; `Program::get_content_mapper` (Go's `GetContentMapper`, not ported before),
`get_content_mapper_module_format_diagnostic` and `get_content_mapped_file_module_format`
(`crates/tsrs_compiler/src/program.rs`), called from `get_syntactic_diagnostics` in Go's position;
`get_emit_syntax_for_usage_location` becomes public as in Go. The message is generated with
`tools/gen-diagnostics/gen.mjs`, and `message_count_matches_go` moves to Go's 2232 at this commit. The two comments are
copied to `tsrs_tsoptions` `Definition` and `tsrs_contentmapper` `TransformResultFiles`. The runner change needs no
tsrs counterpart: tsrs-test skips `runExternalCode` fixtures before it would baseline mapped text, so it never had
that loop. Ported tests: the updated `TestContentMapperVirtualExtensionSetsImpliedNodeFormat`, the new
`TestContentMapperVirtualExtensionDeterminesModuleFormat`, `TestContentMapperDeclarationModuleFormat` (160 cases, on
one thread per output extension as Go runs them in parallel), `...SkipsJSON`, `...WithoutNodeResolution`,
`...UsesEmitRoot` and `TestContentMapperMissingSourceFile` in `crates/tsrs_compiler/tests/integration/contentmapper_test.rs`;
the two updated project tests and the new `TestContentMapperModuleFormatDiagnosticsSurviveEdits` in
`crates/tsrs_project/tests/integration/contentmapper_test.rs`. The fourslash test runs from `ts-ref`. No deviation
from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the 18 `tsrs_compiler` content-mapper tests (48 in its
integration binary), the 167 `tsrs_project` integration tests, `tsrs_diagnostics`, `tsrs_contentmapper`, and the
content-mapper tests of `tsrs_incremental`, `tsrs_lsp`, `tsrs_api` and `tsrs_cli` pass, as does
`tools/contentmapper-e2e.sh`; with `get_module_format_file_name` reverted, the new module-format test fails. Through
`tools/go-fourslash/run.mjs` (Go tests extracted at this commit) all 60 `ContentMapper` groups pass, including the new
`TestContentMapperOutputExtensionsModuleFormatRedirects` (which also passes at the parent commit). tsrs-test skips all
30 content-mapper fixture variants in both histories, so the 27 `contentMapper*` fixtures were run through the `tsrs`
CLI with `--runExternalCode` and a stand-in for the harness's transforming mapper (its preamble and
`// @box-extension:` rule): `contentMapperModuleFormat` gives upstream's three TS18125 errors with the same declaration
names and emits upstream's three declaration files, the two changed fixtures stay error-free, and the other 24 give the
same output as the parent build. Warnings-denied Clippy on the five touched crates, rustfmt, the source lint and the
diagnostics generator's checks pass. The gate should show no pass-list change in either history (the new fixture is a
skipped `runExternalCode` fixture) and no scenario change, and with `--fourslash` gain the new fourslash test and lose
nothing. Gate: `g120-753fc92a6`; results in the batch 4 gate table at the end of this file.

### 121. `1b54f27457` — Fix language service crashes found in checker order fuzz

Upstream `1b54f27457a7f8765ff8f5d0d3e2a14ccaae3951` (#65390) fixes two language service crashes. Hover over a local
class declared inside a generic method or function expression inside a generic function no longer crashes: when
`appendReferenceToType` (`checker/nodebuilderimpl.go`) joins two references and either one is an expression with
type arguments (which the node builder makes only under `UseInstantiationExpressions`, set by hover), it now builds
the whole reference as an expression with the new `referenceToExpression` and `appendReferenceToExpression`, so hover
shows `X.m<number, boolean>.(Anonymous function)<Date>.Y<string>` instead of reading the expression as a type
reference. Inlay hints for a variable whose type literal holds a get or set accessor (an object literal whose getter
and setter types differ) no longer crash: `getInlayHintLabelParts` (`ls/inlay_hints.go`) prints accessor signatures
as `get a(): number` and `set a(value: string)`. Upstream adds the Go fourslash tests
`TestInlayHintsAccessorTypeCrash` and `TestQuickInfoLocalTypeInGenericFunctionCrash` with their baselines.

tsrs follows in `append_reference_to_type`, with `reference_to_expression` and `append_reference_to_expression` after
it (`crates/tsrs_checker/src/nodebuilderimpl_1.rs`; `reference_to_expression` takes the checker because tsrs's
`create_expression_with_type_arguments` does), and in a `GetAccessor | SetAccessor` arm of `visit_for_display_parts`
(`crates/tsrs_ls/src/inlay_hints.rs`). No deviation from Go. tsrs had both crashes: built from the parent commit, the
two new Go tests fail with panics ("Unexpected node: GetAccessor" in inlay hints, "as_type_reference_node called on
ExpressionWithTypeArguments" in hover). Declaration emit and `.types` printing never set `UseInstantiationExpressions`
(only hover does, in Go and tsrs), so they cannot reach the new branch. The fourslash tests run from `ts-ref`. The
published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: through `tools/go-fourslash/run.mjs` (Go tests extracted at
this commit) both new tests pass; the 451 groups named `TestInlayHint*`, `TestQuickInfo*` or `TestHover*` give 389
passed, none failed and 62 upstream skips, and the 667 groups whose files verify hover, quickInfo or inlay hints give
541 passed, none failed and 126 skipped. In both histories, no baseline of the 338 `declarationEmit` fixtures fails,
crashes or times out (316 pass, 22 are skipped), and the `localTypes*` (including `localTypes5`, the new quickInfo
test's program), `declarationEmitLocalClass*`, `declarationEmitClassMixinLocalClass*` and `localClassesInLoop*`
fixtures give 10 passes and one skip. The
`tsrs_ls` and `tsrs_checker` integration tests, warnings-denied Clippy on both crates, rustfmt and the source lint
pass. The gate should show no pass-list change in either history or the scenario replay, and with `--fourslash` gain
the two new tests and lose nothing. Gate: `g121-1b54f2745`; results in the batch 4 gate table at the end of this file.

### 122. `330fad80c1` — Refresh content mapper configuration when open watched files are saved

Upstream `330fad80c186cf2b8326c2cc3642fdef71553d53` (#65446) makes a dynamic content mapper restart when a file it
reads its configuration from is saved while open in the editor, and stops unsaved edits to such a file from restarting
it (the mapper reads from disk). The file change summary gains `DiskChanged`, which `processChanges`
(`overlayfs.go`) fills with every file whose disk content may have changed: a save, a watch change, or any watch event
on a file that is or becomes open. `DidChangeFiles` (`projectcollectionbuilder.go`) now builds the mapper refresh list
from `DiskChanged` plus the changed files that have no overlay, then deleted and created files, and refreshes every
mapper project when that list without the created files passes the excessive-change threshold. `IsEmpty`, `Clone`,
`mergeFileChangeSummary`, the realpath alias expansion (`snapshotfs.go`) and the API request file system's
`ExpandFileChanges` cover the new set, and an open file's disk-match check also runs when a save is followed by an
edit, close or reopen in the same batch.

tsrs follows in `FileChangeSummary::disk_changed`, `is_empty` and `merge_file_change_summary` (`filechange.rs`; Rust's
`clone` already copies every set, and `EXCESSIVE_CHANGE_THRESHOLD` becomes `pub(crate)` for the builder),
`process_changes` with its new `save_observed` event (`overlayfs.rs`), `did_change_files`
(`projectcollectionbuilder.rs`), `expand_realpath_aliases` (`snapshotfs.rs`) and `RequestFileSystem`'s
`expand_file_changes` (`crates/tsrs_api/src/requestfs.rs`). No deviation from Go. Ported tests: in
`crates/tsrs_project/tests/integration/overlayfs_test.rs` the three updated `TestProcessChanges` subtests (with their new
`DiskChanged` assertions), "save followed by edit records disk change" and the three-case "watch then open / save then
reopen / save then close" table as one test; in `contentmapper_test.rs` `TestDynamicContentMapperRefreshesForSavedOverlay`
(its six cases run in sequence in one test) and `TestDynamicContentMapperRefreshesForWatchedOverlayAlias`; and
`TestRequestFileSystemExpandDiskChangedAliases` in `crates/tsrs_api/tests/integration/requestfs_rebase_test.rs`, beside
the other ported `requestfilesystem` tests. With the four behavior files reverted, all eight new or updated tests fail.
A review found that tsrs's realpath alias sets kept only each symlink's case-folded lookup key and expanded a realpath
event to that key, so on a case-insensitive host a file read as `node_modules/MyLib/…` came back as an extra lower-case
URI that Go never adds, which this commit's disk-change count would carry toward the refresh-every-mapper threshold;
`RealpathAliasSet` now maps each key to the file name it was read through and `expand_realpath_aliases` expands to
that name, as Go's `aliasPaths` does (`snapshotfs.go`). Go's `TestRealpathAliasLifecycle` subtest "expandRealpathAliases
expands change events" (the one this commit extends) is ported in a new `snapshotfs_test.rs`, the first of that Go
file's tests tsrs ports, by making the snapshot file-system builder's constructor, `finalize` and
`expand_realpath_aliases` public; a tsrs-only mixed-case case beside it checks that a realpath event and the
`MyLib` spelling expand to exactly those two URIs, which a scratch Go test at this commit also gives, and it fails
with the expansion reading the lookup keys again. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the `tsrs_project` integration tests (171, four new), the
`tsrs_api` integration tests (153, one new), the `tsrs_lsp` integration tests and the CLI's API content mapper test
pass, as do warnings-denied Clippy on `tsrs_project` and `tsrs_api`, rustfmt and the source lint. Through
`tools/go-fourslash/run.mjs` (Go tests extracted at this commit) the 58 `TestContentMapper*` groups pass, and the 37
file-rename groups (which send watch events) pass 36 and skip 1. Nothing in the checker or compiler changes, so the
gate should show no pass-list change in either history or the scenario replay, five more workspace tests, and with
`--fourslash` and `--node-api` the same pass lists as the previous gate. Gate: `g122-330fad80c`; results in the batch 4
gate table at the end of this file.

### 123. `ad24728023` — Filter content mapper registrations with an `include` glob; inherit `extensions` from the manifest

Upstream `ad24728023c52ef6a92a278046cdb69621048365` (#65047) lets a `contentMappers` entry narrow the files it handles
with an `include` list (relative to the declaring config, rebased when inherited through `extends`, `${configDir}`
substituted) and lets it omit `extensions`, which then come from `typescript.contentMapper.extensions` in the mapper's
package.json (TS18141 when neither has them). A registration with an `include` wins over extension-only ones for the
files it matches; a file whose extension is registered but that no `include` claims is left out of the program
(TS18140) and keeps its import extension. Rewrites of relative imports, declaration and external output names now use
the extension of the mapper that claims the file, and the checker reports imports whose rewrite would depend on
`rootDirs` or `moduleSuffixes` resolution (TS18132, TS18134-TS18139), non-literal `import()`/`require()` when a
filtered mapper maps an extension (TS18133; the runtime helper only gets unfiltered mappings), and overlapping
registrations that would produce different output names (TS18127/TS18128 with TS18130/TS18131 related information).
Manifests are now resolved while the mapper list is parsed, and `include` is part of the mapper's equality and
transform identity. Module resolution passes the candidate's extension to `tryFile` (so `moduleSuffixes` keep a
compound mapper extension whole) and also tries declaration names of shorter registered extensions. The language server
registers per-include document selectors (relative patterns when the client supports them; rename filters stay
per-extension), takes contribution extensions from the inline manifest, drops unclaimed files from path completions
unless an ambient `*.ext` module covers them, and treats a watch event for a mapper extension as relevant; the API
module resolver uses the extensions of the config named by `configFilePath`. 14 messages, the LSP contribution types
and the SDK's schemas and `extensionApi.ts` change; new compiler fixtures, tsc scenarios and a fourslash test.

tsrs follows in `tsrs_core::tspath` (`ExtensionRewrite::runtime`, `has_runtime_extension_rewrites`), `tsrs_vfs`
(`Usage::ContentMapperInclude`, `match_all_names`, `SpecMatcher::match_file_name`), a new
`crates/tsrs_tsoptions/src/filematcher.rs` (Go's `contentmapper/filematcher.go`; it lives in tsoptions with the other
content-mapper definitions, and `rewrites_for_import`/`filter_extension_rewrites` return sub-slices), `contentmappers.rs`
(`Definition::include` and `Manifest::default_extensions` are `Option<Vec<String>>` for Go's nil-versus-empty, manifest
`extensions`), `parsinghelpers.rs`, `parsedcommandline.rs` (file matcher, deduplicated extensions, runtime flags),
`outputpaths.rs` (`OutputPathsHost::content_mapper_extension_for_file_name` replaces `content_mapper_extensions`) and
`tsconfigparsing.rs` (`content_mapper_source_file` through `extends`, include rebasing, the reordered validation, the
overlap check, unclaimed files in `get_file_names_from_config_specs`); `tsrs_module` (`try_file` extension argument,
declaration fallback loop, package.json `extensions`); `tsrs_checker` (`resolve_external_module`,
`check_dynamic_import_extension_rewriting`, the helper arity check, `rewrite_content_mapped_module_specifier`);
`tsrs_compiler` (program/emit host lookups, `parse_source_file` by file matcher, TS18140 in `load`), `tsrs_transformers`
(`TransformOptions::content_mapper_extension_for_file_name`, module transforms), `tsrs_declarations`, `tsrs_printer`
(runtime-only helper mappings), `tsrs_ls` (alias resolver, string completions), `tsrs_project` (`ContentMapperSelector`,
`Client::register_content_mapper_selectors`, selector collection, session), `tsrs_lsp` (`content_mapper_document_pattern`,
registration, contributions), `tsrs_api` and the test runner's `get_output_path`. Go's `mapper.Extensions == nil` test is
whether the raw entry has `"extensions"` (a present but invalid value already dropped the mapper), and the overlap
check's struct sits beside the worker. tsrs-only: the file loader's parse-ahead (`task_needs_parse`, the speculative
walk's `claim`) skips unclaimed files and every file with a mapper extension under the host's case sensitivity, so
`load` reports TS18140 and mapped files are still transformed only by their own round. Also tsrs-only, with identical
output: `rewrites_for_import` and `filter_extension_rewrites` return the empty list at once when there are no rewrites
(Go resolves the import path and looks up its mapper extension first), the checker skips the lookup of the target's
mapper extension and the specifier rewrites when there are no rewrites or the target is not content-mapped, `try_file`
picks the extension only when `moduleSuffixes` are set, and the declaration fallback tries shorter extensions only when
extensions are registered, so a project without content mappers does no per-import or per-lookup work for them.
Generated: diagnostics (`message_count_matches_go` moves to Go's 2246), `lsp_generated.rs` from
`tools/gen-lsproto/generate.mts` (the two custom structures, and the resolved `filters.relative_pattern_support`
capability made public), and the SDK copy with `node npm/sdk/sync-upstream.mjs` (both patches still apply). Ported
tests: three resolver tests in `tsrs_module`; eleven in `tsrs_tsoptions` `contentmappers_test.rs` (with the incremental
`TestContentMapperIncludeAffectsIdentity`) and the four new `TestContentMappersValidation` cases; the `mapper include`
and `manifest extension` cases of `TestParsedOptionsEquality` in `parsedoptions_test.rs` (a config whose only change is
either is unequal); the seven new compiler tests; `configfileregistry_test.rs` (two),
`TestContentMapperRegistryOnlyWatchRefresh` and the selector assertions in `tsrs_project`; the LSP document-pattern and
manifest-extension tests; the registration checks of `TestSetContentMapperContributionsBeforeDidOpen` (with `include:
["*.vue"]` the did-open and semantic-token selectors are the relative pattern `*.vue` based at the project, and the
rename filter stays one `**/*.vue`) in a new `server_contentmapper_test.rs`, without the test's open and hover checks,
which need the in-process test mapper; the API resolver test; and `TestContentMapperIncludeIncrementalEmit` as a
scenario test in `tsrs_execute` beside its output-extension counterpart (with `target: esnext` for the harness lib). Not
ported: `packages/vscode-typescript`, the schema generator under `tools/scripts/tsc` (tsrs copies the schemas),
`MATCHING_ALGORITHM.md` and the stringer, and Go test-host signature updates whose files tsrs has no port of. The
published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: Go's tsc scenarios dumped with `-run ContentMapper` replay
11 of 11, including both new `contentMapperInclusion` scenarios. The `runExternalCode` fixtures, skipped by tsrs-test,
were run through the `tsrs` CLI with `--runExternalCode` and the repo's transforming test mapper (the `mapper_test`
binary serving over stdio): all seven variants of the three new fixtures give upstream's errors and emitted files, which
the parent build does not, and the other 27 content-mapper fixtures give the same output as the parent build
(`contentMapperSymlink` not run, it needs `@link`). With the early returns described above, every fixture run gives the
same output as before them. Through `tools/go-fourslash/run.mjs` the 61 `ContentMapper` groups pass, including the new
`TestContentMapperInclusionCompletions`, and the 126 path and string-literal completion groups give 122 passed and 4
upstream skips. The integration tests of `tsrs_core`, `tsrs_vfs`, `tsrs_module`, `tsrs_tsoptions`, `tsrs_diagnostics`,
`tsrs_modulespecifiers`, `tsrs_incremental`, `tsrs_compiler`, `tsrs_project`, `tsrs_lsp`, `tsrs_ls`, `tsrs_checker`,
`tsrs_contentmapper`, `tsrs_printer` and `tsrs_lsproto`, the `tsrs_api` module-resolution and `tsrs_execute`
content-mapper tests, the `rewriteRelativeImportExtension`, `ImportExtension`, `emitHelpers` and `importHelpers`
fixtures, warnings-denied Clippy on the touched crates, rustfmt, the source lint and `tools/gen-check.sh` pass. The
checker change creates no types. The gate should show no pass-list change in either history (the new fixtures are
skipped `runExternalCode` fixtures), gain the two `contentMapperInclusion` scenarios, and with `--fourslash` gain
`TestContentMapperInclusionCompletions`; `--node-api` covers the API and SDK changes. Gate: `g123-ad2472802`; results in
the batch 4 gate table at the end of this file.

### 124. `056d69edb8` — Key deferred indexed access types by their persistent access flags

Upstream `056d69edb807d4cd4351059f084a7f191c6aea0f` (#65450) keys the cache of deferred indexed access types
(`getIndexedAccessTypeOrUndefined`) by the access flags the type keeps (`accessFlags & AccessFlagsPersistent`) instead
of every flag of the access that created it. Before, the same `T[K1 | K2]` written in a type annotation and read in an
expression (which adds `ExpressionPosition`, or `IncludeUndefined` under `noUncheckedIndexedAccess`) became two
distinct types with the same persistent flags, and since the index is a union, relating them fell through to the
union rules and failed: `const value: T[K1 | K2] = obj[key]` reported TS2322. The new fixture
`compiler/indexedAccessUnionKeyIdentity` checks three such cases and expects no error.

tsrs makes the same one-argument change in `get_indexed_access_type_or_undefined` (`checker_13.rs`): the key passed to
`get_indexed_access_key` is now `persistent_access_flags`, the value the new type already stores. The key function and
the cache are unchanged, and this is the only place tsrs creates a deferred indexed access type, in both default and
fast mode. Fewer duplicate indexed access types can be created, as in Go, so the Types count can drop on code that
writes the same generic indexed access in a type and an expression; it matches Go's own change.

Validation (dev box, ts-ref at this commit): the new fixture passes errors, types and symbols in Go history and in fast
mode (`TSRS_FAST=1`, canonical history, 4 checkers); a build without the change fails it with Go's old TS2322
elaboration. The other `indexedAccess` and `keyof` fixtures (14 and 13) pass in both histories. The published pin is
unchanged. Gate: `g124-056d69edb`; results in the batch 4 gate table at the end of this file.

### Pin move — `typescript@7.1.0-dev.20261113.1`

The batch ends on the published nightly `typescript@7.1.0-dev.20261113.1`, whose `gitHead` is
`056d69edb807d4cd4351059f084a7f191c6aea0f` (entry 124), and moves the published pin to it, as batch 3's pin move did.
Cargo's `[workspace.metadata.typescript]` (version, commit and nightly), the root and `npm/` TypeScript dev
dependencies, `bench/projects.json`'s `tsgo` and `reference` (no recipe changed) and the two files
`tools/gen-release-version.mjs` writes from Cargo (the release stamp in `crates/tsrs_execute/src/release_generated.rs`
and the `.tsbuildinfo` build identity in `crates/tsrs_incremental/src/release_generated.rs`) now name it.
`tools/gen-check.sh --write` makes one other change: its `cargo fmt` rewraps the line entry 124 changed in
`checker_13.rs`, which was longer than rustfmt allows. The lockfile resolves the nightly with its seven native
packages; their integrities match the npm registry's, and a frozen install succeeds. No workspace manifest changes. The
SDK copy was last synced at `ad2472802` by entry 123, and no `packages/typescript/` file changes in
`ad2472802..056d69edb` (entry 124), so `sync-upstream.mjs --source-commit` at the pin rewrites only the commit in
`npm/tsrs/UPSTREAM.json`; `sync-upstream.mjs --check` matches its 205 files. `tools/port/generated.mjs --write`
changes only the API inventory header. Entries 97 and 123 did its steps by hand while ts-ref was ahead of the pin; at
the pin the tool writes the same option declarations and tsconfig fixtures they committed, and its inventory check
passes: `proto.go` has 190 methods, and the one this batch added, entry 97's `getProgramStatistics`, is already
classified (`Tested` in the checker lane). The root package version stays `7.1.0-beta.tsrs9`. Documents that name the
current pin follow it (COMPATIBILITY, DEFAULTS, EMIT, LSP, NODE_API, NODE_API_VALIDATION, the npm README, the codec and
checker-lane READMEs and the codec and transport Node test oracles); the recorded-run counts in COMPATIBILITY,
NODE_API and NODE_API_VALIDATION are those of the run below, `docs/NODE_API.md`'s coverage matrix now calls its 190
methods the pinned protocol, and COMPATIBILITY's content-mapper row gives the counts at the pin: all 61 content-mapper
Fourslash groups pass (58 before this batch), and the compiler harness skips 30 content-mapper fixture files with 37
variants (25 files before; entries 117, 120 and 123 add five). Other README text this batch made stale (`npm/README.md`
still describes the vscode-jsonrpc patch entry 104 retired, and the checker lane's method counts) is left for a README
pass.

Version string: Go's source default is still `7.1.0-dev` at the pin (`tsc/internal/core/version.go` does not change in
this batch), so `crates/tsrs_core/src/version.rs` keeps it. Go's resolver does change in this batch (entries 117 and
123, which ported it with their own tests), so the handcrafted module resolver oracle (`tools/oracle/module/main.go`)
was built at the pin and rerun on its 18 scenarios: its output equals the committed
`crates/tsrs_module/testdata/oracle/expected.jsonl` byte for byte, and the 52 `tsrs_module` tests pass. The LSP
protocol changes too (entries 104 and 123), so the protocol codec oracle (`tools/oracle/lsproto`) was rebuilt at the
pin. It no longer compiled: `DocumentUri.FileName` returns a `tspath.RootedFilePath`, which its `filename` mode now
converts to a string. Its type registry regenerates unchanged (569 types). At the pin Go gives the committed answers
for all 6,869 `oracle.txt` inputs, apart from json/v2's per-process choice between "cannot unmarshal" and "unable to
unmarshal" (3,131 lines), which the test already ignores; `filename.txt` is unchanged; and a fresh recording at the pin
(6,826 lines, not committed, since a new recording reshuffles its random cases) passes the three `tsrs_lsproto` oracle
tests. No standard library changes in this batch, and tsrs's libraries hash the same as the nightly's.
`build-published.mjs` builds a `noembed` CLI that reports `Version 7.1.0-dev.20261113.1 (tsrs 7.1.0-beta.tsrs9,
microsoft/TypeScript@056d69edb807)`, and `version-check.mjs` passes against the published compiler (tsbuildinfo
`version`, `typesVersions` selection, version and source stamps, library hash).

Benchmark oracle snapshots: `tsrs_determinism snapshot` rewrote all 22 from the published nightly's Go compiler
(`@typescript/typescript-linux-arm64@7.1.0-dev.20261113.1`, on a Linux arm64 machine with all 22 catalog projects
already prepared), in CI's work directory (`/home/runner/work/_temp/determinism-work`) for the reasons batch 1's pin
move gives. The prepared catalog was copied there, and the 32 absolute symlinks xstate's install makes were pointed at
the copy. All 22 cases passed, and every snapshot changes only `typescript_commit` and the reference provenance
(version, native version, binary hash): no diagnostic, order or exit status changes, so entry 124's change to which
indexed access types are shared shows in no catalog project's output. On the same machine a `ci`-profile build of this
commit passes `tsrs_determinism check` against the new snapshots in all 528 cases (all 22 projects, every assignment,
checker count and repetition).

Node API: the published oracle was installed with `tools/lib/typescript-reference.mjs --install-oracle`, the step
`setup.sh --published-reference` runs once ts-ref is ready (as at the earlier pins, setup.sh itself does not handle this
linked-worktree checkout), after reinstalling the upstream client's dependencies from the pinned lockfile. On Linux the
upstream and parity suites, 1,044 tests (1,029 after batch 3's review fixes; entry 97 adds 15), give 1,041 passes and
3 todos on both the published Go compiler and the nightly-stamped tsrs, with no failures and no skips. The soft
mismatches are those of batch 3's last gate (on tsrs, the unported profiling requests and the two oversized-payload
transport cases) plus, on both servers, the buildinfo `version` batch 1's pin move explains (the golden keeps the
source-built server's `7.1.0-dev`). No golden changed or was re-recorded. `method-coverage.mjs --require-pass` against
the published Go compiler and the nightly-stamped tsrs (given by its resolved path, as before) passes 1,072 of 1,072
SDK tests on both (1,057 at batch 3's pin), with responses for 183 of 190 methods on both: `getProgramStatistics` gets
successful responses, and every method's response counts are the same on both servers. `npm/sdk/METHODS.md` is
regenerated (its header, the counts and the new row change).

Known Node API differences, unchanged: a fresh recording of the checker lane's Go probe at the pin (`regen.sh` with a
clean TypeScript checkout at `056d69edb`, kept out of the tree) was put in place of the committed goldens, with the
override files emptied, and the `tsrs_api` checker tests run against it. The probe and flags tests pass, and the shape
test differs in exactly the same 15 of 84 responses as before (14 wrong-kind requests answered with `panic: Invalid type
cast`, and `getSymbolAtPosition` without `file` with `panic: path must not be empty`), which keep tsrs's earlier
answers as `docs/NODE_API.md` lists. So the committed goldens, including their override files, still match Go at the
pin everywhere else.

Checked on a Linux arm64 machine (this commit, ts-ref at `056d69edb`): `tools/gen-check.sh` (8 generators),
`generated.mjs --check` and `sync-upstream.mjs --check` report no stale output; the dev CLI, test runner, determinism
task, Fourslash server and `noembed` nightly-stamped CLI build; `cargo check -p tsrs_wasm -p tsrs_lint --lib --target
wasm32-wasip1` with the nightly version stamp passes; the `tsrs_core` (161), `tsrs_execute` (18, without a Go scenario
dump: the scenarios are the gate's), `tsrs_api_transport` (38, including the pinned Node client round trip),
`tsrs_module` (52), `tsrs_api` (154, including the method inventory and the pinned Go differential),
`tsrs_incremental` (32) and `tsrs_lsproto` (38) tests pass, as do `tsrs_cli`'s two build-identity tests; the nightly's
JavaScript client decodes tsrs's codec encodings like the Go server's (19 encodings, 2,687 lines, no mismatch); and
`tools/go-fourslash/run.mjs` passes the 61 `ContentMapper` groups. Checked locally on macOS: the source lint, the
script check, the protocol-name check, the published reference check and `git diff --check`. Not run: the
packed-package consumer smoke test, for the reason batch 1's pin move gives. Gate: `g125-pin-056d69edb`; results below.

`g125-pin-056d69edb` passed every stage: 13,785 passes in both histories with all twelve pass lists unchanged against
entry 124's gate, regressions, source lint, generated code, Clippy, workspace 1,676, scenarios 737 of 767 with none
lost, Fourslash 4,180 with none lost, the SDK copy at `056d69edb`, and the Node API suites 1,041 of 1,044 on Go (built
from ts-ref) and on tsrs.

### Batch 4 gate table

Entries were ported while the previous entry's gate ran, so their notes point here. Porters built and tested on a Linux
arm64 machine instead of locally. The gates ran on a new Linux arm64 build machine seeded with batch 3's last pass
lists; its first run, `b4-base-775c5a48` (batch 3's pin commit, compared with `g100-on-1236`), reproduced batch 3's
results: 13,781 passes in both histories, scenarios 735 of 765, Fourslash 4,172, Node API 1,025 of 1,028 on Go and tsrs,
and workspace 1,628 (+7, the tests of https://github.com/oxc-project/tsrs/pull/1248 under it). Each later gate builds
the commit with the `ci` profile, runs the full conformance suite in Go history and fast mode with ts-ref at the
entry's upstream commit, and compares all twelve pass lists with the previous passing gate; then regressions, source
lint, generated code, Clippy, workspace tests and Go's tsc/tsbuild/watch scenarios, plus Fourslash and the Node API
suites where the entry touches them. "Gained" counts entries across the twelve lists. Entries without a gate change no
Rust, test or generated code; the next gate's suite covers their upstream fixtures. Batch 3's branch moved twice while
this batch was ported (its review fixes, then a JSON negative-zero fix); this batch was rebased onto each with no change
to its own commits except a notes-file merge at the end of this file, so gate labels name the commits as they were
gated.

| Entry | Upstream | Gate | Passes (both histories) | Pass lists | Other stages |
| --- | --- | --- | ---: | --- | --- |
| 97 | `ee71fb304` | `g97-ee71fb304` | 13,781 | unchanged | workspace 1,630; Node API 1,040/1,043 (+15) |
| 98 | `6aa91ad40` | none (no code) | | | |
| 99 | `c2f266ba5` | none (no code); fixture counted at `g100` | | | |
| 100 | `64aa467e8` | `g100-64aa467e8` | 13,782 | +8 (`inferFromTypeArgumentsNoInfiniteRecursion`, entry 99) | workspace 1,630 |
| 101 | `c1181741a` | `g101-c1181741a` | 13,783 | +8 (`declareAbstractModifierOrder`) | |
| 102 | `fa62f87fb` | `g102-fa62f87fb` | 13,783 | unchanged (the extended fixture passed before too) | |
| 103 | `f2dc8795e` | `g103-f2dc8795e` | 13,783 | unchanged (likewise) | |
| 104 | `a3a207046` | `g104-a3a207046` | 13,783 | unchanged | workspace 1,633; Fourslash 4,172; Node API 1,041/1,044 (+1) |
| 105 | `f7973164a` | none (no code) | | | |
| 106 | `1623a1991` | `g106-1623a1991` | 13,783 | unchanged | scenarios 735 of 765 with the new `tsc ` header; Fourslash 4,172; Node API 1,041/1,044 |
| 107 | `f9473126a` | `g107-f9473126a` | 13,783 | unchanged | workspace 1,634 |
| 108 | `923d95a95` | none (no code) | | | |
| 109 | `24e587ab1` | `g109-24e587ab1` | 13,783 | unchanged | workspace 1,636; Fourslash 4,172 |
| 110 | `46ce96f5e` | none (no code) | | | |
| 111 | `87e2b2b5f` | `g111-87e2b2b5f` | 13,783 | unchanged | Fourslash 4,173 (+1) |
| 112-115 | `2fcf9bb83` to `bbcbce924` | none (no code) | | | |
| 116 | `b7917e5e4` | `g116-b7917e5e4` | 13,783 | unchanged | Fourslash 4,176 (+3) |
| 117 | `df43aada6` | `g117-df43aada6` | 13,783 | unchanged | |
| 118 | `08bb5df1d` | none (no code) | | | |
| 119 | `3195055a3` | `g119-3195055a3` | 13,784 | +8 (`jsdocNestedPropertyTagInvalidType`) | |
| 120 | `753fc92a6` | `g120-753fc92a6` | 13,784 | unchanged | workspace 1,643; Fourslash 4,177 (+1 test, 4 subtests) |
| 121 | `1b54f2745` | `g121-1b54f2745` | 13,784 | unchanged | Fourslash 4,179 (+2) |
| 122 | `330fad80c` | `g122-330fad80c` | 13,784 | unchanged | see below; workspace 1,648; Fourslash 4,179; Node API 1,041/1,044 |
| 123 | `ad2472802` | `g123-ad2472802` | 13,784 | unchanged | workspace 1,676; scenarios 737 of 767 (+2 new, both pass); Fourslash 4,180 (+1 test, 4 subtests); Node API 1,041/1,044 |
| 124 | `056d69edb` | `g124-056d69edb`, then `g124-056d69edb-r2` | 13,785 | +8 (`indexedAccessUnionKeyIdentity`) | see below |
| pin | `056d69edb` | `g125-pin-056d69edb` | 13,785 | unchanged | workspace 1,676; scenarios 737 of 767; Fourslash 4,180; Node API 1,041/1,044 on Go and tsrs |
| review fixes, on `main` | `056d69edb` | `g126-on-main` | 13,785 | unchanged | workspace 1,685; otherwise as the pin gate |

Node API counts are the same on Go (built from ts-ref) and tsrs at every gate that ran them (3 upstream `todo` tests).
After the review fixes below were squashed into their entries, the branch was rebased onto `main` once batch 3 and
the checker speed-ups under it had merged (https://github.com/oxc-project/tsrs/pull/1251 and the checker changes merged before it); the
batch's combined change is byte-identical before and after that rebase, and `g126-on-main` gated the result. Two gates
failed one stage each; neither is a compiler difference:

- `g122`: the SDK-copy stage. When the copy was recorded at an earlier commit (here `1623a1991`, entry 106), the gate
  only checks that `packages/typescript/` did not change since; entry 112 changed `lib/getExePath.js`, which the copy
  does not include (tsrs ships its own). `sync-upstream.mjs --check --source-commit 330fad80c` on entry 122's commit
  differs only in `UPSTREAM.json`'s commit field, every copied file matching; every other stage passed.
- `g124`: generated code. `cargo fmt` (the last step of `tools/gen-check.sh`) rewraps entry 124's longer line; the
  rewrap is in entry 124, and `g124-056d69edb-r2` passed every stage.

### Batch 4 catalog check

Release builds on one AWS m8g.8xlarge, all 22 benchmark catalog projects (`-p <project> --noEmit --incremental false
--pretty false`). The final head, on `main`, prints byte-identical diagnostics and exit codes to the published Go
compiler `typescript@7.1.0-dev.20261113.1` on all 22 projects, both in default mode and with `--fast`. `main` measured
against its own nightly (`7.1.0-dev.20261106.1`) gives exactly batch 3's Types, Instantiations and Symbols gaps, and this
batch moves no project's Types or Instantiations gap by more than 0.005 percentage points, single-threaded or with four
checkers. Symbols equal Go's on 21 projects; lobehub has 2 fewer single-threaded and 5 fewer with four checkers, as at
batch 3. Types stay 0.06% to 10.8% below Go and Instantiations within 0.08% of Go.

A first run, before the review fixes (batch 3's head against this batch's pin commit), found the same diagnostics but
1.0% more single-threaded instructions on average, up to +4.8% on typeorm, +3.7% on vscode and +2.6% on date-fns, none
of which configures a content mapper. Building every few commits put all of it on entry 123: the checker resolved
every relative import's path to look up a content mapper's extension rewrites even when there were none, and the
resolver did new per-lookup work for mapper extensions. Go does the same work and its own nightly got slower on those
projects (+0.9% on typeorm, +1.3% on vscode, +2.4% on date-fns between the two nightlies, counting every commit of the
batch). Entry 123 now returns early when no content mapper is configured, with identical output (its notes say how).
Against `main`, the final head runs -0.03% instructions (geometric mean; -0.22% on mikro-orm to +0.02%) and -0.08% peak
RSS in default mode, and -0.02% instructions and -0.07% peak RSS with `--fast`; both builds print identical output on
all 22 projects.

### Batch 4 review

An independent review compared each commit with its Go commit and found nothing high, two medium and eight low
findings. Both medium findings are fixed in their entries. Entry 122's disk-change expansion now keeps each symlink's
original spelling, as Go does (before, a case-insensitive host could count one symlink twice toward the 1,000-change
limit), with Go's `snapshotfs_test.go` case ported and a mixed-case test. Entry 100 ports Go's completion case with an
existing import from the same module, the one that used to take the persistent checker twice. Five lows are fixed:
entry 100's watch test now counts the content mapper processes started and closed across a mapper replacement, removal
and re-add, as Go's does, and its IPC test waits for the connection to close before checking that `run` still waits;
entry 123 ports Go's checks of the editor registrations sent for an `include` and of parsed-option equality when only a
mapper's `include` or default extension changes; and the npm and checker-lane READMEs are brought up to the pin. Two
lows stay: Go rejects a relative specifier with a query or fragment against a URL root with a panic, which tsrs leaves
out as it does Go's other path panics, and tsrs program file names never have a URL root; and the background queue's
"still blocked" check keeps its 100 ms wait, because `close()` gives no outside sign that it has started waiting, so
tightening it would need a hook in the queue itself. The last low, this table, is above.

## Batch 5: `7.1.0-dev.20261113.1` → `7.1.0-dev.20261117.1`

### 125. `318d1c6e14` — Preserve formatter alignment across tabs and enum decorators

Upstream `318d1c6e14ba2337a5caf83752a9060f3af84d1a` (#65463) fixes two formatter bugs. A tab in leading whitespace now
advances the column to the next tab stop (`findFirstNonWhitespaceCharacterAndColumn` in `format/indent.go` added
`column % TabSize` instead of subtracting it), so formatting a document no longer misaligns the continuation lines of a
multi-line comment indented with a space and a tab. And `getFirstNonDecoratorTokenOfNode` (`format/span.go`) returns
the `enum` keyword for an enum declaration instead of the declaration's own kind, which never matched a token, so
formatting a decorated enum no longer indents its `enum` line under the decorator. Upstream adds the Go fourslash tests
`TestFormattingDecoratedEnum` and `TestFormattingMultilineCommentWithMixedIndentation`.

tsrs follows in `find_first_non_whitespace_character_and_column` (`crates/tsrs_ls/src/format/indent.rs`) and
`get_first_non_decorator_token_of_node` (`crates/tsrs_ls/src/format/span.rs`), the same one-line changes. No deviation
from Go. The Go fourslash tests run from `ts-ref`, so nothing is copied. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: through `tools/go-fourslash/run.mjs` (Go tests extracted at
this commit), the two new tests pass and both fail at the parent commit; the 254 groups matching `Format|Indent` give
247 passed, none failed and 7 skipped (upstream's own "Known failing" skips). The `tsrs_ls` format integration tests
(21 passed), warnings-denied Clippy on `tsrs_ls` and rustfmt pass. The formatter has no compiler fixtures, so the gate
should show no pass-list change in either history or the scenario replay, and with `--fourslash` gain the two new tests
and lose nothing. Gate: `g125-318d1c6e1`; results in the batch 5 gate table at the end of this file.

### 126. `c99f21251b` — Fix numeric falsiness and circular config parsing

Upstream `c99f21251ba475a65e992e4aede360241283ae5c` (#65474) fixes three comparisons that never matched or crashed. A
`package.json` number is now falsy when it is zero (`JSONValue.IsFalsy` compared the decoded `float64` with an `int`
zero, so `"exports": 0` counted as present), and a tsconfig list now drops zero numbers unless the option preserves
falsy values (`convertJsonOptionOfListType`, same comparison; no declared list option has number elements, so this one
is not reachable from a real tsconfig). In `extends` arrays, `getExtendsConfigPathOrArray` now checks each element with
`isStringValue` (a `null` element used to panic in `reflect.TypeOf(nil).Kind()`) and reports a non-string element by
passing that element, not the whole array, to `convertJsonOption`. And `parseConfig`, on finding a circular reference,
keeps the JSON it was given as the raw config, and otherwise converts the source file: before, a non-empty JSON object
dereferenced the missing source file and a source file got a nil raw config. Upstream adds `TestJSONValueIsFalsy`,
`TestConvertJsonOptionNumericList`, `TestParseConfigCircularityPreservesRaw` and
`TestParseConfigExtendsInvalidArrayElements`, and an `extends` case in `TestParseJsonConfigFileContentHandlesNullArrayElements`.

tsrs follows in `JSONData::is_falsy` (`crates/tsrs_module/src/packagejson/jsonvalue.rs`) and in
`convert_json_option_of_list_type`, `get_extends_config_path_or_array` and `parse_config`
(`crates/tsrs_tsoptions/src/tsconfigparsing.rs`; the list filter now compares with `CompilerOptionsValue::Float(0.0)`
instead of `Int(0)`). No deviation from Go. tsrs never had the `null` element panic (it matches on the value), and the
whole-array argument gave the same "requires a value of type string" error at the same element, so the `extends`
change has no visible effect in tsrs. The tests are mirrored: `test_json_value_is_falsy` in the `tsrs_module`
`packagejson` tests (replacing tsrs's own assertion that a zero is never falsy),
`test_parse_config_circularity_preserves_raw` in `parsinghelpers_test.rs` (for which `parse_config` and
`ParsedTsconfig::raw` become public, as AGENTS.md asks for tests that need internals), and
`test_parse_config_extends_invalid_array_elements` and the `extends` null case in `tsconfigparsing_test.rs`.
`TestConvertJsonOptionNumericList` is not ported: it registers a numeric element declaration in Go's mutable
`commandLineOptionElements` map, while tsrs's element table is an immutable static with no numeric element, so the
case could only be reached through a test-only hook. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the `tsrs_tsoptions` (86 passed, 1 ignored) and `tsrs_module`
(53 passed, 1 ignored) integration tests and warnings-denied Clippy on both crates pass, and rustfmt is clean. With the
parent commit's source (and the two items made public), `test_json_value_is_falsy` and
`test_parse_config_circularity_preserves_raw` fail, while the two `extends` tests already pass, as explained above. No
upstream fixture or scenario baseline changes, so the gate should show no pass-list change in either history or the
tsc/tsbuild/watch scenario replay. Gate: `g126-c99f21251`; results in the batch 5 gate table at the end of this file.

### 127. `d55dd50a49` — Preserve glob range negation and path boundaries

Upstream `d55dd50a4924f50d61bff4183e6b9a696e1a0c9d` (#65477) fixes three bugs in the LSP glob matcher (`glob/glob.go`),
which matches the wildcard-directory globs of a parsed tsconfig and, in Go's project tests, file watcher registrations.
A negated range `[!0-9]` now matches the characters outside the range (the parser recorded the `!`, but matching
ignored it, and printing the glob dropped it); a `*` followed by a `/` no longer consumes that slash with its segment,
so `a/*/c` matches `a/b/c` (before, the next slash element found `c` and failed); and a trailing `/` no longer reads
past the end of the input after skipping the last slashes (Go panicked on `a/` against `a/`). Upstream adds
`glob_test.go` with `TestString` and `TestMatch`.

tsrs follows in `crates/tsrs_core/src/glob/glob.rs`: `Element::string` prints the `!`, and `match_` stops its slash
loop at the end of the input, takes the star's segment up to the first `/` with `memchr` (Go's `strings.Cut`) and leaves
the slash in the input, and compares the range test with `negate`. No deviation from Go. The tsconfig wildcard globs
(`<dir>/*.{ts,...}` and `<dir>/**/*.{ts,...}`) never put a `/` after a `*`, end in a slash or use a negated range, so
their matching is unchanged. Go's two tests are mirrored as `test_string` and `test_match` in the `tsrs_core` `glob`
tests; tsrs's own spec-example test, which had the name `test_match`, is now `test_match_spec_examples`. The published
pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the `tsrs_core` integration tests (163 passed, 1 ignored),
including the two mirrored tests, which fail at the parent commit (`test_string` on the missing `!`, `test_match` on
the first wrong answer), the `tsrs_project` session and content-mapper tests that match watcher registrations
through the glob (81 passed), warnings-denied Clippy on `tsrs_core` and rustfmt pass. No upstream fixture or scenario
baseline changes, so the gate should show no pass-list change in either history or the tsc/tsbuild/watch scenario
replay. Gate: `g127-d55dd50a4`; results in the batch 5 gate table at the end of this file.

### 128. `9a658196e4` — Remove a stray accessor call from object literal grammar checking

Upstream `9a658196e45b45065ba423204f46c527eb94aade` (#65469) deletes a leftover `prop.ClassLikeData()` call from the
shorthand property branch of `checkGrammarObjectLiteralExpression` (`checker/grammarchecks.go`). The call's result was
discarded and the accessor returns nil for anything but a class, so nothing a user sees changes. Upstream adds the
compiler fixture `objectShorthandGrammar.ts`, which covers the grammar errors of shorthand properties: `?` and `!`
after the name, `=` outside a destructuring pattern, and a repeated name.

tsrs deletes the same discarded `prop.class_like_data()` call in `check_grammar_object_literal_expression`
(`crates/tsrs_checker/src/grammarchecks.rs`; it returned `None` there too). No deviation from Go. The published pin is
unchanged.

Validation, on the dev box with `ts-ref` at this commit: `objectShorthandGrammar` passes its errors, `.types`,
`.symbols` and `.js` baselines in Go history and in fast mode (it has no source maps); it would pass at the parent too,
since the removed call had no effect. The `tsrs_checker` integration tests (25 passed), warnings-denied Clippy on
`tsrs_checker` and rustfmt pass. The gate should gain `objectShorthandGrammar` in every pass list of both histories and
lose nothing. Gate: `g128-9a658196e`; results in the batch 5 gate table at the end of this file.

### 129. `745e055078` — Suggest the ES2015 library for missing Symbol references

Upstream `745e055078a01c99186a3340e96682ac3f658dba` (#65473) fixes a typo in `getCannotFindNameDiagnosticForName`
(`checker/checker.go`): the list of ES2015-and-later globals had `"ast.Symbol"` where it meant `"Symbol"`, so an
unresolved `Symbol` got the plain "Cannot find name" error (TS2304, or TS18004 in a shorthand property) instead of
TS2583, which suggests changing the `lib` option to `es2015` or later. Upstream adds the compiler fixture
`missingSymbolLibraryDiagnostic.ts` (`@noLib` with `Symbol` used as a call, a shorthand property and a type).

tsrs had the same typo and fixes it the same way in `get_cannot_find_name_diagnostic_for_name`
(`crates/tsrs_checker/src/checker_07.rs`). No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: `missingSymbolLibraryDiagnostic` passes its errors, `.types`,
`.symbols` and `.js` baselines in Go history and in fast mode (it has no source maps); with the typo put back its errors
baseline fails with TS2304 and TS18004 in place of the three TS2583 errors. The `tsrs_checker` integration tests (25
passed), warnings-denied Clippy on `tsrs_checker` and rustfmt pass. Upstream changes no other baseline, so the gate
should gain `missingSymbolLibraryDiagnostic` in every pass list of both histories and lose nothing. Gate:
`g129-745e05507`; results in the batch 5 gate table at the end of this file.

### 130. `9dcc382220` — Fix the TODO in the pseudochecker's `typeNodeCouldReferToUndefined`

Upstream `9dcc3822204e382ee342d97fa77b4acbf10c21b8` (#65470) makes `typeNodeCouldReferToUndefined`
(`pseudochecker/lookup.go`) require every member of an intersection type node to possibly refer to `undefined`, not
just one (`core.Every` for `core.Some`), and drops the TODO that called the old rule a bug carried over from Strada.
The function decides whether a parameter's annotation already covers `undefined`; so in declaration emit, a parameter
with an initializer whose asserted type is an intersection such as `number & (T | undefined)` now gets
`| undefined` added (`(number & (T | undefined)) | undefined`), as the checker would. Upstream extends the compiler
fixture `isolatedDeclarationsAddUndefined.ts` with a `file3.ts` of such intersections (with `any`, `unknown`, `never`
and alias members).

tsrs follows in `type_node_could_refer_to_undefined` (`crates/tsrs_pseudochecker/src/lookup.rs`): the intersection
arm uses `all` instead of `any`, and the TODO goes. No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: `isolatedDeclarationsAddUndefined` (and
`isolatedDeclarationsAddUndefined2`) pass their errors, `.types`, `.symbols` and `.js` baselines in Go history and in
fast mode; with `any` put back, its errors, `.types` and `.js` baselines fail (`file3.d.ts` is not emitted). The 29
fixtures matching `isolatedDeclaration` give the same results in both modes (all pass errors and `.js`; 25 pass
`.types` and `.symbols`, 4 skip them). The `tsrs_checker` integration tests (25 passed; `tsrs_pseudochecker` has no
tests of its own), warnings-denied Clippy on `tsrs_pseudochecker` and rustfmt pass. The fixture already passed in
its old form, so the gate should show no pass-list change in either history. Gate:
`g130-9dcc38222`; results in the batch 5 gate table at the end of this file.

### 131. `2246758f36` — Fix a mistaken slice delete in `extractFromSymbol`

Upstream `2246758f3625817f2a69baf1c15e71da1c72758c` (#65480) fixes the `export *` branch of the auto-import export
extractor (`ls/autoimport/extract.go`, `extractFromSymbol`), which removes the module's own named exports from the
checker's export list so that only the re-exported ones remain. Its condition also deleted when the named export was
an ignored symbol (`shouldIgnoreSymbol`, a prototype property) even if it was not in the list, and `slices.Delete`
with index -1 panics; it now deletes only what it found. Ignored symbols in the list are still removed as before, so
the only change is that the panic is gone. Upstream adds no test.

tsrs had copied the condition and the panic (an `expect` on the missing index) in `extract_from_symbol`
(`crates/tsrs_ls/src/autoimport/extract.rs`); it now removes the export only when `position` finds it, as Go does. No
deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the `tsrs_ls` `autoimport` integration tests (10 passed),
warnings-denied Clippy on `tsrs_ls` and rustfmt pass, and through `tools/go-fourslash/run.mjs` the 442 groups matching
`AutoImport|ImportNameCodeFix|CompletionsImport|ImportFix` give 363 passed, none failed and 79 skipped. No upstream
fixture, fourslash test or baseline changes, so the gate (with `--fourslash`) should show no pass-list change in either
history, the scenario replay or fourslash. Gate: `g131-2246758f3`; results in the batch 5 gate table at the end of
this file.

### 132. `f936cf8e6b` — Fix the `default` modifier lookup in `getAdjustedLocationForDeclaration`

Upstream `f936cf8e6ba729cd9961d7c35e64cf427850d3ea` (#65472) fixes the predicate that finds the `default` modifier of
an unnamed class or function declaration in `getAdjustedLocationForDeclaration` (`ls/utilities.go`): it tested the
declaration's kind instead of the modifier's, so it never matched and the declaration had no adjusted location. Now
find-all-references on the `export`, `default`, `class`, `async` or `function` keyword of `export default class {}` or
`export default async function () {}` finds the `default` modifier and the default import's uses in other files, as
it already did from the import. Upstream adds the Go fourslash tests `TestFindAllRefsForDefaultExport_anonymousClass`
and `TestFindAllRefsForDefaultExport_anonymousFunction` with their baselines.

tsrs had the same predicate (`find(|_| node.kind() == Kind::DefaultKeyword)`) and fixes it the same way in
`get_adjusted_location_for_declaration` (`crates/tsrs_ls/src/utilities.rs`). No deviation from Go. The Go fourslash
tests run from `ts-ref`, so nothing is copied. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit and the Go fourslash tests extracted at this commit (a
separate runner work directory and the pin commit swapped in the box's scratch checkout only): through
`tools/go-fourslash/run.mjs`, the two new tests pass and both fail with the old predicate (their baselines differ),
and the 701 groups matching `FindAllRef|FindReferences|ReferencesFor|GetOccurrences|Rename|DocumentHighlight` give 696
passed, none failed and 5 skipped. The `tsrs_ls` integration tests (82 passed), warnings-denied Clippy on `tsrs_ls` and
rustfmt pass. No compiler fixture or scenario baseline changes, so the gate should show no pass-list change in either
history or the scenario replay, and with `--fourslash` gain the two new tests and lose nothing. Gate:
`g132-f936cf8e6`; results in the batch 5 gate table at the end of this file.

### 133. `43ab5e7116` — Respect Unicode boundaries when scanning symbol references

Upstream `43ab5e71163e9792ec37abe1a2f587ae5662730d` (#65478) fixes the text scan that finds candidate positions for
find-all-references, rename, document highlights and the checker's "is this import used" and "references in file"
queries. The scan tested the single bytes before and after each match as identifier characters, so a name next to a
non-ASCII character such as `obj¬` or `☺obj` was skipped (organize imports then removed a used import, and rename
missed the use); it now decodes the whole characters before and after the match. And the first match inside a
container was used as an absolute position although it was relative to the container's start, so the search started
in the wrong place and skipped the container's own name: the name of a named function expression is now found from
its uses (`(function foo() { foo })`). Go's two identical copies of the scan (`checker/services.go`,
`ls/findallreferences.go`) become one, `GetPossibleSymbolReferenceNodes` and `GetPossibleSymbolReferencePositions` in
`astnav/tokens.go`. Upstream adds the Go fourslash tests `TestReferenceScanningUnicodeBoundaries` and
`TestOrganizeImportsUnicodeReferenceBoundaries`, and five references, rename and highlight baselines change.

tsrs follows: `get_possible_symbol_reference_nodes` and `get_possible_symbol_reference_positions` move to
`crates/tsrs_astnav/src/tokens.rs` (decoding with `stringutil::decode_last_rune` and `decode_rune`, Go's
`utf8.DecodeLastRuneInString` and `utf8.DecodeRuneInString`, and adding the container's start to the first match),
the copies in `crates/tsrs_checker/src/services.rs` and `crates/tsrs_ls/src/findallreferences.rs` go, and their
callers use `astnav::`. The `tsrs_ls` copy's comment that kept the relative-position quirk goes with it, and the two
removed functions leave the `docs/sigs/checker.txt` index. No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit and the Go fourslash tests extracted at this commit (a
separate runner work directory and the pin commit swapped in the box's scratch checkout only): through
`tools/go-fourslash/run.mjs`, the two new tests pass, as do the five tests whose baselines changed
(`TestGetOccurrencesOfAnonymousFunction`, `TestFindAllRefsParameterPropertyDeclaration_inheritance`,
`TestFindAllRefsWithLeadingUnderscoreNames8` and `9`, `TestProcessInvalidSyntax1`); with the parent's sources all seven
fail (four of the six organize-imports cases). The 799 groups matching
`FindAllRef|FindReferences|ReferencesFor|GetOccurrences|Rename|DocumentHighlight|OrganizeImports|ProcessInvalidSyntax`
and the two new tests give 794 passed, none failed and 5 skipped. The `tsrs_ls` (82 passed), `tsrs_checker` (25
passed) and `tsrs_api` checker (48 passed; the Node API's `getReferencesToSymbolInFile` uses the scan) integration
tests, warnings-denied Clippy on `tsrs_astnav`, `tsrs_checker` and `tsrs_ls`, the source lint and rustfmt pass. No
compiler fixture or scenario baseline changes, so the gate should show no pass-list change in either history or the
scenario replay, and with `--fourslash` gain the two new tests and lose nothing. Gate: `g133-43ab5e711`; results in
the batch 5 gate table at the end of this file.

### 134. `4f1391ecd4` — Normalize document URIs during decoding

Upstream `4f1391ecd473340a01f0341840d6bd4ba04ad8f0` (#64396) makes the protocol types `DocumentUri` and `URI`
normalize themselves while decoding (`unmarshalURI` in `lsp/lsproto/lsp.go`), as vscode-uri does for
vscode-languageclient: a value without a scheme gets the `file` scheme, and a file URI's path is rooted and the URI is
rewritten by Go's `url.URL.String` (`file://` becomes `file:///`, `file:test.ts` and `/test.ts` become
`file:///test.ts`, `file:///a b.ts` becomes `file:///a%20b.ts`). A value `url.Parse` rejects (a bad escape), or a file
URI whose path starts with `//` without an authority (`file:////server/share`), is an "invalid URI" decode error, so a
request carrying one gets InvalidParams; map keys decode the same way. Before, an empty file URI (`file://`) in
`didOpen` reached the file system and stopped the server. Upstream adds `TestUnmarshalURI`,
`TestUnmarshalDocumentUriMapKey` and `TestEmptyFileURIDoesNotStopServer`.

tsrs follows in `crates/tsrs_lsproto/src/lsp.rs`: `DocumentUri::from_json`, `URI::from_json` and the `DocumentUri` map
key call `unmarshal_uri`. That needs Go's `url.Parse` and `URL.String` in full, so tsrs's partial parser for
`FileName` becomes a port of Go 1.27's net/url parse and String (`parse_url`, `Url`, `escape`, `valid_encoded`,
`should_escape`, the IP-literal check and the strict colon rule for http and https hosts), holding decoded parts as
bytes as Go's strings do; `parse_file_url` now uses it. Map-key decoding becomes fallible (`JsonKey::from_key` returns
a `Result`, `crates/tsrs_lsproto/src/json.rs`), so a bad key is reported at its JSON pointer as json/v2 does, and a
non-string URI now reports "into Go string", as Go's inner decode does. Two keys that decode to one URI (`/a.ts` and
`file:///a.ts` in a `WorkspaceEdit`'s `changes`) are rejected, as json/v2 checks the decoded key against the map:
`jsontext: duplicate object member name "file:///a.ts" within "/changes"` (`JsonError::duplicate_name`), where tsrs
first kept the last key's edits; three such cases with Go's answers are added to the oracle's edge cases, and
`normalized_uri_map_keys_that_collide_are_duplicate_names` checks two. The strict colon rule follows Go's default:
tsrs reads no `GODEBUG`, so Go's `urlstrictcolons=0` opt-out has no counterpart. One approximation: Go's `netip.ParseAddr` is
done with Rust's address parsers, which accept the same forms; only their error text differs, and `unmarshalURI`
replaces it with "invalid URI". tsrs's own `DocumentUri::check` stays for URIs the server builds from file names;
decoded URIs now always pass it. The Go tests are mirrored as `test_unmarshal_uri` and
`test_unmarshal_document_uri_map_key` (`tsrs_lsproto` `lsp_json_test.rs`) and `test_empty_file_uri_does_not_stop_server`
(`tsrs_lsp` `server_projectinfo_test.rs`). Two tsrs-only server tests relied on URIs that now decode:
`bad_client_input_does_not_end_the_session` sent `""`, `not a uri`, `relative/path.ts` and `file://` as URIs the
server cannot use and now sends three that do not decode (`file:////server/share`, `file:///%zz`, `1abc:x`), and
`a_bad_root_uri_falls_back_to_the_server_directory` becomes `a_schemeless_root_uri_starts_the_session`, since its
`not a uri` root now decodes to `file:///not%20a%20uri`. The lsproto oracle (`tests/testdata/oracle.txt`) is
re-recorded from Go at this commit for its existing inputs: 838 results with URI fields change. Only Go's check step
was rerun (`tools/oracle/lsproto/run.sh` would also reshuffle the generated inputs), keeping the "unable to" wording
Go picked when the file was made; `filename.txt` does not change. `docs/LSP.md` names `parse_file_url` for the lossy
path decoding and notes that `/%FF.ts` and `/%EF%BF%BD.ts` (now also as schemeless URIs) name one file. The published
pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: a Go probe of 97 URIs (the test cases plus odd schemes,
escapes, user info, IP literals, ports, queries and fragments) gives the same decoded value or the same error text from
Go and tsrs. The `tsrs_lsproto` (40 passed; the two mirrored tests and the oracle fail with the parent's source, while
the server test also passes there because `check` already dropped the bad `didOpen`), `tsrs_lsp` (76), `tsrs_project`
(176) and `tsrs_ls` (82) integration tests, warnings-denied Clippy on `tsrs_lsproto` and `tsrs_lsp`, the source lint
and rustfmt pass. Through `tools/go-fourslash/run.mjs`, the 1095 groups matching
`Untitled|CallHierarchy|DocumentLink|FindAllRef|Rename|GoToDef|QuickInfo|Hover|Dynamic|WorkspaceSymbol|FileRename`
give 1012 passed, none failed and 83 skipped. No compiler fixture, scenario baseline or fourslash test changes, so the
gate should show no pass-list change in either history, the scenario replay or fourslash. Gate: `g134-4f1391ecd`;
results in the batch 5 gate table at the end of this file.

### 135. `7d744e3caf` — Return freshly cached post-super flow results

Upstream `7d744e3caf0685b4e9bbd118ecb23108114507e8` (#65471) adds the missing `return postSuper` in
`isPostSuperFlowNodeWorker` after it computes and caches the answer for a shared flow node, so the loop no longer walks
that node's antecedents a second time to reach the same answer. Only `tsc/internal/checker/flow.go` changes; no
fixture, baseline or `packages/typescript/` file does.

This is an evidence-only entry: tsrs already has the change. https://github.com/oxc-project/tsrs/pull/1229 (`847a219f`
on `main`; `notes/typescript-post-beta-speedups.md` section 3) added the same line to `is_post_super_flow_node_worker`
in `crates/tsrs_checker/src/flow.rs`. Comparing that function with Go's at this commit finds no difference: the
shared-node branch reads `flow_node_post_super`, recurses with `noCacheCheck` set, stores the result and returns it.
No Rust, test or generated code changes, so this commit gets no gate of its own; the next gate covers this commit's
upstream tree. The published pin is unchanged.

### 136. `c04e140021` — Reject visitor removal of required children

Upstream `c04e140021f49798f8db9daed5ba347d41f2c355` (#65288) makes `VisitEachChild` panic ("Visitor returned nil for
a required child") when a visitor returns nil for a non-nil child that the AST schema does not mark optional, where
it used to build the node with a nil child. Upstream's AST generator wraps every such child (and every element of a raw
list) in the new `requiredChild(original, visited)`, and `ast.go` does the same by hand for `SourceFile` and
`JSDocParameterOrPropertyTag`. The visitors the check caught are fixed: astnav's `getTokenAtPosition` returns a
reparsed node instead of nil, the declaration transformer's `visitThisPropertyAssignments` returns the node instead
of nil outside its `this` container, and the type eraser now erases `ImportType` and the JSDoc nullable,
non-nullable, optional and variadic types (whose required inner type it used to drop) and visits `ExportAssignment`
itself, dropping its JSDoc type. Upstream adds `TestVisitEachChildRequiredChild` and `TestVisitEachChildElision`
(`deepclone_test.go`) and `TestTypeEraserJSDocExportAssignment` and `TestTypeEraserJSDocWrappedTypes`
(`typeeraser_test.go`). No fixture or baseline changes.

tsrs's types already rule out a nil original for most required children (their Rust fields are not optional), but
not a visitor returning `None`: until now `required_child(visited, original)` kept the original child in that case,
and the raw-list case panicked with its own message. This is an internal invariant, so tsrs ports Go's panic with its
message (`crates/tsrs_ast/src/visitor.rs`): `required_child(child)` panics when visiting a child whose Rust field is
not optional returned `None`, and `required_nilable_child(original, child)` does Go's full check for the four
required children Go leaves nil in some trees (Rust `Option` fields from `tools/gen-ast/nilable-fields.json`:
function-like `Parameters`, `ArrowFunction.EqualsGreaterThanToken`, `ImportAttribute.name`,
`TypeAliasDeclaration.Type`). `tools/gen-ast/gen-ast.ts` now decides from the schema's optionality, as Go's
generator does, instead of from the Rust field type, and uses `required_child` for raw lists; per node, the
regenerated `crates/tsrs_ast/src/generated.rs` wraps the same 217 children as `ast_generated.go`. The hand-written
`SourceFile` and `JSDocParameterOrPropertyTag` visitors (`ast.rs`) use `required_child` for the same children as Go.
The three visitor fixes are ported as in Go (`crates/tsrs_astnav/src/tokens.rs`,
`crates/tsrs_declarations/src/transform_2.rs`, `crates/tsrs_transformers/src/tstransforms/typeeraser.rs`). The
declaration transformer's hand-written `transform_mapped_type_node` and `transform_conditional_type_node`, which used
the old fallback, keep it with `unwrap_or`: Go does not check there (it still stores a nil child), and the Rust
factory needs a child. The Go tests are mirrored as `visit_each_child_required_child` and `visit_each_child_elision`
(`tsrs_ast` `deepclone_test.rs`) and `type_eraser_jsdoc_export_assignment` and `type_eraser_jsdoc_wrapped_types` in a
new `tsrs_transformers` `typeeraser_test.rs`. `docs/AST.md` describes the panic. No deviation from Go. The published
pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the `tsrs_ast` (36 passed) and `tsrs_transformers` (3 passed)
integration tests pass; both type eraser tests fail with the parent's eraser (the new check panics), and
`visit_each_child_required_child` fails with the parent's AST sources (the old fallback does not panic). The `tsrs_ls`
astnav tests (11 passed), warnings-denied Clippy on `tsrs_ast`,
`tsrs_astnav`, `tsrs_declarations` and `tsrs_transformers`, `tools/gen-check.sh`, the source lint and rustfmt pass. In
Go history and with `--fast`, the 1069 compiler and conformance fixtures matching
`jsdoc|checkjs|importtype|exportassign|exportdefault|jsdeclaration|typefromprop|typefromparam|thisprop|expando|nullable|satisfies|typetag|jscontainer|commonjs`
and the 3359 matching
`decorator|classfield|privatename|privateident|async|generator|destructuring|declarationemit|jsx|tsx|enum|namespace|using|importequals|exportstar|moduleexport|isolateddecl`
(case-insensitive) have no failure, crash or timeout in any baseline. Through `tools/go-fourslash/run.mjs` (the pinned
Go tests; this commit changes none), the 286 groups matching
`jsdoc|satisfies|javascript|injs|jsfile|checkjs|typetag|salsa` give 254 passed, none failed and 32 skipped, and the
413 matching `quickinfo|signaturehelp|hover|gotodef|findallref|rename` give 334 passed, none failed and 79 skipped.
No compiler fixture, scenario baseline or fourslash test changes, so the gate should show no pass-list change in
either history, the scenario replay or fourslash; a pass-list loss would be a crash from a tsrs visitor that drops a
required child where Go's does not. Gate: `g136-c04e14002`; results in the batch 5 gate table at the end of this file.

### 137. `0064858000` — Handle tsc watch and profiling signals

Upstream `006485800f981fd70cfbf56ab92a1e56782b8f7c` (#64085) makes every `tsc` command (compile, watch, build, build
watch, the language server and the API server) stop cleanly on SIGINT or SIGTERM. `runWithSignals`
(`cmd/tsc/main.go`) runs the command under a context that the first signal cancels, waits for the command to return
and then ends the process with that signal (`osutil.ExitWithSignal`: `signal.Reset`, re-raise, and exit status 128
plus the signal if that does not end it; status 1 off Unix); a second signal ends it at once. Before, a signal only
cancelled a context (`signal.NotifyContext`) that little of the work checked, and the process exited with the
command's own status. The cancellation now reaches the work: `NewProgram` and `UpdateProgram` take a context and
return its error, and file loading, parsing, project reference parsing and type reference resolution stop; a checker
group binds its files before it creates checkers and stops between files; emit stops writing files; the `tsc` emit
and report steps return the new `ExitStatusCancelled` and print no more diagnostics, file lists or statistics; the
build orchestrator stops computing up-to-date status, building, updating timestamps, cleaning and generating its
graph, and wakes tasks that wait on a cancelled upstream project; the watch loops end; the API server's reads and
accept loop end; and the project system builds programs under `context.WithoutCancel`, so every parse-cache entry it
acquired gets an owner. The pprof session stops once, so a cancelled run still writes its profiles. Upstream adds
`TestCommandLineTermination` and `TestTerminationCleanup` (`cmd/tsc/sys_unix_test.go`) and 15 more cancellation
tests. No fixture or baseline changes.

tsrs follows. `crates/tsrs_cli/src/signals.rs` ports `runWithSignals` and `ExitWithSignal`: `notify_interrupts` blocks
SIGINT and SIGTERM in every thread and takes them on one thread with `sigwait` (Go's `signal.Notify`; a signal ignored
at startup is caught too, and SIGINT gets that disposition back before it is re-raised, as `signal.Reset` does), and
`run_with_signals` runs the command on its large-stack thread under a cancellable `Context`, cancels it on the first
signal, ends the process at once on a second, and re-raises the signal (unblocked in the raising thread) after the
command returns. `main.rs` runs the command line, `--lsp` and `--api` under it; the servers' own `notify_context` goes.
Before, tsrs caught the signals only in the two servers (the language server exited with status 1, the API server after
its next message) and a command took the default action at once. The context is threaded as in Go through `new_program`
and `update_program` (which return `ContextError`), `fileloader.rs`, `filesparser.rs` (also the prefetch jobs and
speculative parses), `projectreferenceparser.rs`, `checkerpool.rs` (`for_each_checker_group_do` binds through
`bind_source_files_ctx` before creating checkers, and also stops after a split check's owner and after each callback, so
no cancelled checker is asked for more), the `Program` diagnostics getters, `explain_files`, and emit (`Program::emit`,
`emit_each_file` and the transforms return `None` when cancelled, and the emitter's `write_text` refuses once the
context is cancelled, Go's wrapped `WriteFile`); `tsrs_execute` gets `ExitStatus::Cancelled` (6) and Go's checks in
`tsc/emit.rs`, `execute.rs`, `watcher.rs`, `watchmanager` (`run_loop` returns when the context is cancelled, woken by an
`after_func`), `build/buildtask.rs` and `build/orchestrator.rs` (a cancelled up-to-date status is dropped; waiting tasks
are woken by an `after_func`; a cancelled graph generation clears the task graph and closes its content mappers). The
API transport's `CancellationToken` gets `after_cancel` callbacks: the server wakes its accept loop and closes the
stream on cancellation, and reads go through a reader thread (Go's `cancellableProtocol`) so a blocked read returns
"context canceled". The project system builds programs under `Context::background()` (Go's `context.WithoutCancel`; tsrs
program creation reads nothing else from the context) and gives the module resolver the snapshot's context. Callers in
`tsrs_api`, `tsrs_incremental`, `tsrs_lint`, `tsrs_testrunner`, `tsrs_bench` and `tsrs_wasm` pass a background context
(`transpile` reports a cancelled emit as an error, after freeing its program). `docs/COMPATIBILITY.md` and
`docs/DEFAULTS.md` describe the new behavior. Deviations: tsrs has no pprof, so the profile change is not ported; and
API requests other than build, clean, emit and transpile (diagnostics, checker queries) still run under a background
context, where Go passes the request's. The Go tests are mirrored where tsrs has a home: `TestCommandLineTermination`
and `TestTerminationCleanup` as `command_line_termination` and `termination_cleanup` in a new `tsrs_cli`
`sys_unix_test.rs`, which replaces `server_signals.rs` (whose server cases it covers). As in Go, the active-compilation
and cleanup cases run in a helper process, the test binary run again with only `signals_helper` selected; it starts with
both signals blocked, so every thread of the test harness has them blocked as `notify_interrupts` needs, and its file
system blocks the read of `index.ts` until the context is cancelled. The other cases run the `tsrs` binary. Every child
starts with both signals at their default action (SIGINT ignored where a case asks for it), so the tests do not depend
on a SIGINT the test process inherited as ignored, as from a shell that runs it in the background. The program,
checker-group, diagnostics and emit tests are mirrored in `tsrs_compiler` `program_test.rs`, the build, status, clean
and build-watch tests in a new `tsrs_execute` `tsctests/cancellation_test.rs`, and
`TestWatchCycleStopsWithCancelledContext` in `watch_test.rs`; tsrs adds `update_program_with_cancelled_context`. Not
mirrored: `TestCancellableProtocol` and `TestTupleServerCancellation` (the reader wrapper is private to the transport,
and tsrs has no tuple transport), `TestTimestampUpdatesStopOnCancellation` (it drives a private build task),
`TestEmitStopsOnCancellation` (tsrs's `EmitInput` is crate-private and takes no substitute `ProgramLike`; the
command-line tests check that a cancelled run prints no statistics and writes no output) and `TestProfileSessionStop`.
The published pin is unchanged.

After an independent review of this port, these follow-ups bring it closer to Go. The content mapper host takes the
context it is made with, as Go's `NewHostWithOptions(ctx, ...)` does: its requests run under a child of that context,
and cancelling it closes the host (Go's `context.AfterFunc`), so a mapper that never answers no longer keeps a cancelled
command waiting; the command line, build and watch hosts get the command's context and the project session its
background context (`hostimpl.rs`, `tsc/compile.rs`). The API's build, clean, emit, `emitToString` and transpile
requests run under the request's context, which the end of the connection or the server's shutdown cancels (`adapter.rs`
bridges the transport's token to a `Context`; a connection's token now runs its callbacks when the server's is
cancelled, and `after_cancel` returns a stop handle). A split declaration-file check stops after the owner's piece once
the context is cancelled, finishing the pieces nobody started empty, instead of checking another piece with the checker
that saw the cancellation (`splitcheck.rs` `run_owner`). Child processes (mappers, `npm`, `ps`) start with SIGINT and
SIGTERM unblocked again, as Go's runtime restores the startup signal mask in a child (`tsrs_core::sigmask`). On Windows
a console control handler takes Ctrl+C and Ctrl+Break as SIGINT and closing the console, logging off and shutting down
as SIGTERM, as Go's runtime does, so the command is cancelled and the process exits with status 1 after its cleanup; and
a `--pipe` API server waiting for its first client is woken on shutdown by a connection of its own, as on Unix. The
stdio API transport's writer fails once the server is cancelled, as Go's closed stdout does. Root-file lookups stop
before the next root and the import prefetch before the next module name (a cancelled prefetch gives no result, and the
sequential load, which stops too, takes over). `--listFiles`, `--listEmittedFiles` and `--explainFiles` write a line at
a time and check the context before each line, and diagnostic formatting stops at the next diagnostic. A program
cancelled after loading is freed with its processed files and project reference mapper instead of leaked (the check now
comes before the checker pool is made, which nobody would use). An idle watch also wakes at its context's deadline. New
tests: `test_host_context_cancel_cancels_pending_requests` and `test_spawned_process_gets_the_startup_signal_mask`
(`tsrs_contentmapper`), `cancelled_request_writes_no_emit_output` and `cancelled_request_builds_and_cleans_nothing`
(`tsrs_api`), `a_cancelled_split_check_stops_the_owner` (`tsrs_compiler`, in a child process with `TSRS_FAST=1` and
`TSRS_SPLIT_FILES=force:2`), `explain_files_stops_on_cancellation` (Go's `TestExplainFilesStopsOnCancellation`, through
the command line) and `idle_watch_ends_at_its_context_deadline` (`tsrs_execute`); the language server case of
`command_line_termination` again checks that stderr ends with "context canceled", as `server_signals.rs` did.

Validation, on the dev box with `ts-ref` at this commit: the `tsrs_cli` (127 passed, also with SIGINT ignored by the
parent shell), `tsrs_api_transport` (38), `tsrs_compiler` (60), `tsrs_api` (155), `tsrs_incremental` (32),
`tsrs_execute` (23, scenario replay run separately), `tsrs_project` (176), `tsrs_lsp` (76), `tsrs_ls` (82), `tsrs_lint`
(141) and `tsrs_wasm` (4) tests pass. The scenario replay of all 767 scenarios recorded from Go at this commit (one
group at a time) gives 737 passed, 30 failed and no crash, as at `g136`. The `declarationEmit` (338) and `incremental`
(4) compiler fixtures pass. On a generated 40-file project, `--extendedDiagnostics` reports the same symbol, type and
instantiation counts as the parent commit in the default mode, with `--singleThreaded` and with `--checkers 2`, so
binding before checking changes no count. Through `tools/go-fourslash/run.mjs`, the 1029 groups matching
`FindAllRef|Rename|GoToDef|QuickInfo|ProjectReference|Untitled` give 944 passed, 3 failed and 82 skipped; the three
failures (`TestFindAllRefsParameterPropertyDeclaration_inheritance`, `TestFindAllRefsWithLeadingUnderscoreNames8` and
`9`) are baselines entry 133 changed upstream, which the runner's pinned Go tests still have in their old form.
Warnings-denied Clippy on the 13 touched crates, the source lint (with the four changed unsafe sites recorded) and
rustfmt pass. No compiler fixture, scenario baseline or fourslash test changes, so the gate should show no pass-list
change in either history, the scenario replay, fourslash or the Node API suites; the workspace tests gain the new
cancellation tests. With the review follow-ups, the `tsrs_cli` (127), `tsrs_core` (163), `tsrs_contentmapper` (38, and
the out-of-process mapper test), `tsrs_api_transport` (38, with the Node client round trip), `tsrs_compiler` (61),
`tsrs_api` (157), `tsrs_execute` (25), `tsrs_project` (176), `tsrs_lsp` (76), `tsrs_ls` (82) and `tsrs_lint` (141) tests
pass; the split-check, explain-files, idle-watch and child signal mask tests fail without their fixes. Warnings-denied
Clippy on the touched crates, the source lint and rustfmt pass. For Windows, `cargo check --target
x86_64-pc-windows-msvc` passes for `tsrs_core`, `tsrs_api_transport` and `tsrs_contentmapper`; `tsrs_cli` cannot be
cross-checked on the box (mimalloc's C build needs a Windows C compiler), so `signals.rs` was checked with Clippy for
that target in a scratch crate. Gate: `g137-006485800`; results in the batch 5 gate table at the end of this file.

### 138. `3f953582b8` — Ignore source files and module declarations in `couldContainTypeVariables`

Upstream `3f953582b84e09f5065db0cb0088c81c9cc6e836` (#65481) stops `couldContainTypeVariablesWorker` from treating the
anonymous object type that wraps a module for a synthetic default import (the type of `import("x")` with its added
`default`) as one that could reference type parameters: its symbol is an `ObjectLiteral` whose declarations are the
module's source file or module declaration, and a module is never within the scope of a type parameter. So inference
no longer explores the module's members, and `import("x").then((m) => 1)` no longer reports TS5115 ("Instantiations
of the following types appear infinitely circular") through an exported function whose return type is infinite for an
erased type argument (microsoft/TypeScript#65445). Upstream adds the new `isModuleWrapperSymbol` and the fixture
`syntheticDefaultImportTypeInference.ts`.

tsrs follows: `is_module_wrapper_symbol` (a free function next to `create_default_property_wrapper_for_module` in
`crates/tsrs_checker/src/checker_08.rs`) reads the symbol's first declaration as Go does, and
`could_contain_type_variables_worker` (`checker_11.rs`) adds the check after the non-empty declarations test, in Go's
order. No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: `syntheticDefaultImportTypeInference` passes every baseline in
Go history and with `--fast`; with the new check switched off it reports Go's old TS5115 and fails. The 1034 fixture
variants matching `inference|generic|circular|variance|basetype|syntheticdefault|importcall|esmoduleinterop|dynamicimport`
(case-insensitive) give 947 passed, 87 skipped and no failure, crash or timeout in both modes; with the check off the
only pass-list change is the new fixture. With `--extendedDiagnostics` over the 202 materialized fixture variants
matching `syntheticdefault|importcall|esmoduleinterop|dynamicimport` plus `genericFunctionInference1` and
`inferFromGenericFunctionReturnTypes3`, Go's `tsc` built at this commit and at its parent changes counts in three
cases, and tsrs's default mode changes the same three by the same amounts: `syntheticDefaultImportTypeInference`
Symbols 51540 → 51538, Types −4 (Go 31457 → 31453, tsrs 31194 → 31190) and Instantiations 28904 → 27958;
`esModuleInteropImportCall` Instantiations 1386 → 1378; `dynamicImportDefer(module=nodenext)` Instantiations 27728 →
27720. Symbols and Instantiations equal Go's in all 202, and the Types gap to Go is unchanged in every case. With
`--fast --singleThreaded` the same three cases move (Symbols −2 in the first; Instantiations −946, −8 and −8; Types −3, 0 and 0).
Warnings-denied Clippy and the tests of `tsrs_checker`, the source lint and rustfmt pass. The gate should gain
`compiler/syntheticDefaultImportTypeInference` in the pass, types, symbols and JS lists of both histories, and show no
other change. Gate: `g138-3f953582b`; results in the batch 5 gate table at the end of this file.

### 139. `bd5148a891` — Read declared members while instantiating base types

Upstream `bd5148a891fb61b06ff29f79b68a368cdbb54e8b` (#65479) lets a class or interface's own declared members be read
while its base types are instantiated, not only while its member layout is computed: `resolveObjectTypeMembers` pushes
the type and its mapper on `resolvingObjectTypeStack` before instantiating the base types and stores the instantiated
base types in that entry afterwards. A base type's type argument that refers back to the type being resolved (a
zod-like schema whose `_zod` member's `input` is read through `T[number]["_zod"]["input"]`) then finds the declared
member instead of resolving the type again, so the TS5115 circularity error ("Instantiations of the following types
appear infinitely circular") goes away. Upstream extends the fixture `circularDeclaredPropertyAccess.ts` with that
case (namespace `BaseTypeArguments`).

tsrs follows in `resolve_object_type_members` (`crates/tsrs_checker/src/checker_09.rs`): the `ResolvingObjectType`
entry is pushed with empty base types before the base types are instantiated, and its `base_types` is set afterwards,
as in Go. While the base types are instantiated, `get_declared_property_of_resolving_type` answers only from the
declared members (the entry's base types are still empty, as Go's are nil), and what it answers is remembered in the
entry and put into the layout's slots by `propagate_resolved_declared_members` once the layout exists, as for the
lookups made while the layout is computed (entry 56). Since batch 1 both modes run upstream's member layouts, so the
change runs the same with `--fast`. No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: `circularDeclaredPropertyAccess` passes every baseline in Go
history and with `--fast`; the parent commit's tsrs and Go's `tsc` built at the parent both report TS5115 at (41,31),
and both stop at this commit. The 1034 fixture variants of entry 138's slice give the same 947 passed and 87 skipped,
and the 392 matching
`memberlayout|lazyinherited|recursive|heritage|interfaceextend|classextend|extendsclause|derivedclass|derivedinterface|thistype|indexedaccess|zod`
(case-insensitive) give 374 passed and 18 skipped, with no failure, crash or timeout in either mode. With
`--extendedDiagnostics` over the 1177 materialized variants matching both slices' names, Go's `tsc` built at this
commit and at its parent changes counts only in `circularDeclaredPropertyAccess`, and tsrs's default mode changes it
by the same amounts: Symbols 55865 → 55842, Types −3 (Go 35102 → 35099, tsrs 34837 → 34834) and Instantiations 34540
→ 34166; with `--fast --singleThreaded` Symbols −23, Types −3 and Instantiations −374 as well. Symbols and
Instantiations equal Go's in all 1177 variants (among them the largest, `recursiveConditionalTypes` and
`complexRecursiveCollections`, unchanged), and no variant's Types gap to Go moves. Warnings-denied Clippy and the tests
of `tsrs_checker`, the source lint and rustfmt pass. The gate should show no pass-list change: the fixture keeps its
name and passed before as the shorter upstream version. Gate: `g139-bd5148a89`; results in the batch 5 gate table at
the end of this file.

### 140. `9f6c5a2aad` — Avoid slicing truncated source map charset values

Upstream `9f6c5a2aad9f068fbb5ac11523cd2c2c805eecb2` (#65465) fixes a crash in the language service's source map
reader: `tryParseBase64Url` (`sourcemap/source_mapper.go`) sliced the six bytes after `charset=` in a
`data:application/json;charset=...` source map URL without checking the length, so a generated file whose
`sourceMappingURL` ended in a short charset value (`charset=x`, `charset=utf-8`) panicked when go-to-definition read
its declaration map. Now a charset value shorter than `utf-8;` is a data URL it cannot parse, and the reader falls back
to the `.map` file next to the generated file, as for any other unparsable data URL. Upstream adds
`TestTryParseBase64Url` and `TestSourceMapperSkipsMalformedDataURL` (`source_mapper_test.go`). No fixture or baseline
changes.

tsrs had the same panic (its comment said so) and follows in `try_parse_base64_url`
(`crates/tsrs_sourcemap/src/source_mapper.rs`), with Go's length check and constant. Both Go tests are mirrored as
`test_try_parse_base64_url` and `test_source_mapper_skips_malformed_data_url` in
`crates/tsrs_sourcemap/tests/integration/source_mapper_test.rs`. No deviation from Go. The published pin is unchanged.

Validation, on the dev box: the `tsrs_sourcemap` tests pass (42); with the parent's `source_mapper.rs` both new tests
panic in `try_parse_base64_url`. Through `tools/go-fourslash/run.mjs`, the 309 groups matching
`DeclarationMap|SourceMap|GoToDefinition|GoToImplementation|GoToTypeDefinition|FindAllRefs.*Map` (case-insensitive)
give 308 passed, none failed and 1 skipped. Warnings-denied Clippy on `tsrs_sourcemap`, the source lint and rustfmt
pass. No compiler fixture, scenario baseline or fourslash test changes, so the gate should show no pass-list change
in either history or fourslash, and two more workspace tests. Gate: `g140-9f6c5a2aa`; results in the batch 5 gate
table at the end of this file.

### 141. `acd44c3886` — Restore the enclosing variance diagnostic context

Upstream `acd44c388605de5ab0b9aa8138112a60c9f7c49d` (#65466) fixes the save and restore around the assignability check
of a variance annotation in `checkTypeParameterDeferred`: it saved the type parameter being checked instead of the
checker's current `varianceTypeParameter`, so after the check the field kept that type parameter instead of going back
to the enclosing value (none at the top level). The field only names the two marker types of the check (`sub-T` and
`super-T`) when a type is printed. No fixture, baseline or test changes upstream.

tsrs follows in `check_type_parameter_deferred` (`crates/tsrs_checker/src/checker_02.rs`): it saves
`self.variance_type_parameter` and restores it as it was. No deviation from Go. No tsrs test is added: no input was
found whose output changes. Checks of deferred type parameters never nest (`checkDeferredNodes` only runs from
`checkSourceFile`, which does not re-enter), and the marker types are only printed inside the check, which sets the
field first; over the 40 fixture variants with variance annotations (the `variance` fixtures and the 14 others whose
sources declare `in`/`out` type parameters), Go's `tsc` built at this commit and at its parent and tsrs before and after
this change print identical diagnostics. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: entry 138's slice of 1034 fixture variants gives the same
947 passed and 87 skipped, with no failure, crash or timeout in either mode. `--extendedDiagnostics` counts over the 40
variance variants do not change, in Go or in tsrs's default mode or `--fast --singleThreaded`, and Symbols and
Instantiations equal Go's in all 40 (`varianceAnnotations`: Symbols 49448, Instantiations 27583; Types 30084 in Go and
29818 in tsrs, as before). Warnings-denied Clippy and the tests of `tsrs_checker`, the source lint and rustfmt pass.
The gate should show no pass-list change. Gate: `g141-acd44c388`; results in the batch 5 gate table at the end of
this file.

### 142. `2244019f63` — Route typed emit paths to per-file trace threads

Upstream `2244019f63dd796034a86f4024b84685a442736b` (#65468) puts the `emitJsFileOrBundle` and
`emitDeclarationFileOrBundle` events of a `--generateTrace` trace on the thread of the file they write, as the other
per-file events already were: `traceThreadKeyFromArgs` (`tracing/tracing.go`) took a file thread only from a `string`
argument, and the emitter passes those output paths as `tspath.RootedFilePath`, so the two events landed on the main
thread. Upstream adds `TestTypedEmitPathsUseFileThreads` (`tracing_test.go`), and the three `generateTrace` tsc
scenario baselines that emit declarations (`creates-types-in-a-stable-order` and the two
`index-signature-sibling-types` ones) now name a `file:…/out/main.d.ts` thread. No compiler fixture or SDK file
changes.

Nothing in tsrs corresponds: tracing is not ported (`docs/PORTING.md`, "What not to port"), so `--generateTrace` prints
Go's "Failed to start tracing" warning and writes no trace (entry 51 left out the `emitPrint` events the same way),
and the Go test, which drives the trace writer directly, has no tsrs home. The three changed baselines can only match
with a ported trace writer and the checker's type tracer. This is an evidence-only entry and the commit gets no gate
of its own; the next gate covers this commit's upstream tree. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the scenario tables dumped from Go (767 scenarios) replayed
for the five `generateTrace` scenarios give five failures, as before this commit (tsrs prints the warning and the
baselines' `trace/` files are missing), and no crash; the three changed baselines differ from tsrs's output only by
the missing trace files and the warning line, as they did at the parent.

### 143. `1855302171` — Restore fourslash marker selection and native JS test discovery

Upstream `18553021717818e5042f44adbfd706f47d94cab4` (#65476) fixes Go's fourslash harness and test files, not the
language service. `GoToEachMarker` (`fourslash/fourslash.go`) tested the length of its still-empty result instead of
the names it was given, so it always visited every marker; it now visits only the named ones, in the given order
(new harness unit test `TestGoToEachMarker`, `fourslash_test.go`). `VerifyRenameSucceeded` and `VerifyRenameFailed`
now also count a rename's `documentChanges`, not only its `changes`. Thirteen tests whose file names ended in
`_js_test.go` never ran, because Go reads that suffix as a `GOOS=js` build constraint; they are renamed to
`_jsFile_test.go` (test names unchanged), `TestFindAllRefs_importType_js` gets a source that type-checks, and four
references baselines are added for them. `TestAllowRenameOfImportPath` had ranges but no markers, so it checked
nothing; it now puts named markers in its three import paths and renames at each.

Nothing in tsrs's Rust code corresponds: tsrs runs Go's own fourslash harness and tests (`tools/go-fourslash/`,
extracted at the published pin) against its LSP server, and has no Rust copy of the marker selection. No skip list,
expectation or harness patch names any renamed test, and `overlay-edits.json` does not touch the changed harness
lines, so its edits still apply at this commit. This is an evidence-only entry and the commit gets no gate of its own;
the fixed harness and the renamed tests reach tsrs's fourslash runs when the pin moves at the end of the batch. The
published pin is unchanged.

Validation, on the dev box with the Go fourslash tests extracted at this commit (a separate runner work directory and
the pin commit swapped in the box's scratch checkout only): the 13 renamed tests and both tests in
`importAllowRenameOfImportPath_test.go` pass against tsrs's server; at the published pin only the latter two run. The
244 groups matching `Rename|_js$` (every test using `VerifyRenameSucceeded` or `VerifyRenameFailed`, and the renamed
ones) give 242 passed, none failed and 2 skipped (Go's own skips). So the fourslash pass count should gain the 13
renamed tests when the pin moves.

### 144. `6bdcb54d23` — Cancel mapper requests before waiting for host shutdown

Upstream `6bdcb54d23f41bc7098c1f3488ac599c75b852ca` (#65492) makes the content mapper host's `Close`
(`contentmapper/hostimpl.go`) cancel the host's context before it takes the lifecycle lock, instead of after. Every
mapper request runs under that context and holds the lifecycle lock for reading, so a `Close` that came while a
mapper was slow to answer an `initialize`, `openProject`, `transform` or `closeProject` request waited for the
answer (up to the five-second initialize timeout, or forever for the others); now the pending request fails with
`context.Canceled` and `Close` returns at once. Upstream adds `TestHostCloseCancelsPendingRequests`
(`host_test.go`), which blocks each of the four requests in turn, and gives its `blockingMapper` the method to block.

tsrs had no host context to cancel: its `AsyncConn::call` waited for the response or the end of the connection, and
`call_with_timeout` stood in for the initialize request's `context.WithTimeout`. So the context is ported where Go
uses it. `Conn::call` (`crates/tsrs_ipc/src/conn.rs`, `conn_async.rs`) takes a `Context`, as Go's `Call` does, and
stops waiting with `ctx.Err()` (the new `ErrorTag::Canceled`, or `DeadlineExceeded`) when the context ends first: a
`Context::after_func` callback unregisters the call's response channel on cancellation, and the context's deadline
bounds the receive; `call_with_timeout` goes. `HostImpl` (`crates/tsrs_contentmapper/src/hostimpl.rs`) gets Go's
`ctx` and `cancel` (a cancelable background context, since tsrs's host has no parent context, so Go's `stop` stays
out), passes `ctx` to the dial, `openProjectLocked`, `closeProject` and `transformLocked` requests as Go does, derives
the initialize request's timeout context from it, counts `context.Canceled` as a mapper that did not answer, as Go
does, and `close` cancels it before taking the lifecycle lock. Go's `Run` and `Notify` still take no context in tsrs
(Go's `Run` only checks it between messages and the host closes the stream itself; `Notify` ignores it). No other
deviation from Go. The Go test is mirrored as `test_host_close_cancels_pending_requests` (`tsrs_contentmapper`
`host_test.rs`); Go's `synctest.Wait` and non-blocking check become a three-second wait for `Close`, shorter than the
initialize timeout so the initialize case also fails if `Close` waits. `test_host_set_locale_waits_for_transform`
names its blocked method as Go's does. The `tsrs_ipc` tests that used `call_with_timeout` use a timeout context, and
tsrs adds `a_canceled_call_stops_waiting_with_context_canceled`. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the `tsrs_contentmapper` (36 passed) and `tsrs_ipc` (34)
tests pass; with the cancellation moved back after the lock, the new host test fails (Close blocked on the pending
`initialize`, and, with a longer bound, on `openProject`). The content-mapper tests of `tsrs_execute` (5),
`tsrs_project` (29) and `tsrs_lsp` (17), and the replay of the 11 `contentMapper*` tsc and tsbuild scenarios dumped
from Go, pass. Warnings-denied Clippy on `tsrs_ipc`, `tsrs_contentmapper` and `tsrs_contentmappertest`, a check of
the other `tsrs_ipc` users (`tsrs_execute`, `tsrs_lsp`, `tsrs_project`), the source lint and rustfmt pass. No
compiler fixture, scenario baseline or fourslash test changes, so the gate should show no pass-list change and two
more workspace tests. Gate: `g144-6bdcb54d2`; results in the batch 5 gate table at the end of this file.

### 145. `5e32f32495` — Remove the compiler options dependency from the printer

Upstream `5e32f3249529c40a56011c583b416ad838ffb682` (#65523) drops `GetProjectReferenceFromSource` from the printer's
`EmitHost` interface (`printer/emithost.go`), which nothing in the printer or the transformers called, so package
`printer` no longer imports `tsoptions`. The compiler's `emitHost` keeps the method, which the declaration emit host
(through the module specifier host) and `sourceFileMayBeEmitted` still need. Nothing users see changes; no test,
fixture or baseline changes.

tsrs follows: `get_project_reference_from_source` leaves the `EmitHost` trait in
`crates/tsrs_transformers/src/emithost.rs` (tsrs's home of Go's printer `EmitHost`) and its implementation for the
compiler's host in `crates/tsrs_compiler/src/emithost.rs`, which was only there for that trait. The compiler host's
`ModuleSpecifierGenerationHost` implementation keeps the method, and `source_file_may_be_emitted` reads it from the
program, as before. `tsrs_transformers` keeps its `tsrs_tsoptions` dependency, which its module transforms still use.
No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the `tsrs_transformers` (3) and `tsrs_compiler` (60)
integration tests, warnings-denied Clippy on both crates, the source lint and rustfmt pass, and the 342 compiler and
conformance fixtures matching `declarationEmit|projectReference|outDir|composite` have no failure, crash or timeout
in any baseline. With no behavior change, the gate should show no pass-list change. Gate: `g145-5e32f3249`; results in
the batch 5 gate table at the end of this file.

### 146. `ef0c06e25a` — Preserve reliability flags for cached relations during variance measurement

Upstream `ef0c06e25aa9265d3e1d69b1282b0c6528426161` (#65030) makes `isTypeRelatedTo` (`checker/relater.go`) add the
`ReportsUnmeasurable` and `ReportsUnreliable` flags recorded with a cached object-to-object relation result to the
checker's `reliabilityFlags` when it answers from the cache, as `recursiveTypeRelatedTo` already did. When variance
measurement restarted after a circularity, its marker-type probes were answered from the cache without those flags,
so a type parameter was measured as plain invariant with no structural fallback, and assignments between
instantiations of such types were wrongly rejected with TS2322 (microsoft/TypeScript#64995, #64891). Upstream adds
the fixtures `circularVarianceCachedReliability.ts` and `circularVarianceCachedReliability2.ts`.

tsrs follows in `is_type_related_to` (`crates/tsrs_checker/src/relater_1.rs`), at the same point and with Go's mask.
No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: both new fixtures pass every baseline in Go history and with
`--fast`; tsrs at the parent and Go's `tsc` built at the parent each report the one wrong TS2322 in both, and neither
does at this commit. Entry 138's slice of fixture variants now gives 949 passed (the two new ones) and 87 skipped, with
no failure, crash or timeout in either mode. With `--extendedDiagnostics` over the 364 materialized variants matching
`variance|circular|recursive|conditionaltype|mappedtype` (case-insensitive), Go's `tsc` built at this commit and at
its parent changes counts only in `circularVarianceCachedReliability`, and tsrs's default mode changes it by the same
amounts: Symbols 55812 → 55823, Types +32 (Go 34977 → 35009, tsrs 34709 → 34741) and Instantiations 34150 → 34245;
with `--fast --singleThreaded` Symbols +10, Types +29 and Instantiations +77. Symbols and Instantiations equal Go's in
all 364 variants, and no variant's Types gap to Go moves. Warnings-denied Clippy and the tests of `tsrs_checker`, the
source lint and rustfmt pass. The gate should gain `compiler/circularVarianceCachedReliability` and
`compiler/circularVarianceCachedReliability2` in the pass, types, symbols and JS lists of both histories, and show no
other change. Gate: `g146-ef0c06e25`; results in the batch 5 gate table at the end of this file.

### 147. `29a3cc977b` — Update localization files

Upstream `29a3cc977bbd8afce1c4baec08c9495cbad3f802` (#65354) is an automated translation handback for the 13 locales.
Twelve `<locale>.generated.json` handbacks get 17 first translations: the content mapper messages TS18125, TS18127,
TS18128, TS18130 to TS18141, TS6810 (the `rewriteRelativeImportExtensions` option for non-literal imports) and
TS7062; Czech gets six of them plus TS6215. Spanish rewords TS6687 and Brazilian Portuguese rewords TS1355, TS2549
and TS8029. The 13 runtime `<locale>.json.gz` archives are regenerated with those translations, so Go's `--locale`
prints them translated instead of in English.

tsrs keeps these files only as validated data (the compiler ignores `--locale`, and no Rust code reads them), and has
no generator for them. As in entries 41, 74 and 89 it copies all 26 files from upstream byte for byte, and every file
in `crates/tsrs_diagnostics/loc/` again matches upstream's `tsc/internal/diagnostics/loc/` blob at this commit (`git
hash-object`; upstream's `README.md` there is not copied, as before). The `--locale` row of `docs/COMPATIBILITY.md`
now names this commit as the source of the catalogs and archives; `tools/gen-diagnostics/README.md` still names
`7d0980895` (README edits wait for a maintainer). No Rust code changes; no deviation from Go. The published pin is
unchanged.

Validation, on the dev box with `ts-ref` at this commit: `tools/gen-check.sh` reports the generated code up to date
(8 generators), its locale check validates the 13 pairs against the 2,246 Rust diagnostics (each archive equals its
handback's translations of current diagnostics), and the two importer unit tests and the 7 `tsrs_diagnostics`
tests pass. Upstream changes no compiler input, fixture or baseline, so the gate should show identical pass lists in
both histories, the same tsc/tsbuild/watch scenario passes and a clean generated-code stage. Gate: `g147-29a3cc977`;
results in the batch 5 gate table at the end of this file.

### 148. `bc541beed1` — Remove the obsolete `Atomics.pause` parameter from the bundled lib

Upstream `bc541beed160465d6574cb360bef886b357e60bb` (#65352) declares `Atomics.pause` in
`lib.esnext.sharedmemory.d.ts` without its optional `n` parameter, which the final proposal dropped, so
`Atomics.pause(1)` now reports TS2554 ("Expected 0 arguments, but got 1."). The conformance fixture
`esnextSharedMemory.ts` gains an `.errors.txt` baseline with that error, and its `.types` baseline prints
`() => void`.

tsrs regenerates its bundled libs with `tools/gen-libs/gen.mjs`, which copies the changed file into
`crates/tsrs_vfs/libs/`; the generated registry (`libs_generated.rs`, `embed_generated.rs`) is unchanged after
rustfmt. No Rust code changes; no deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: `esnextSharedMemory` passes every baseline in Go history and
with `--fast`, and fails its errors and types baselines with the previous lib. The 420 fixture variants matching
`sharedmemory|atomics|doYouNeedToChangeYourTargetLibrary|esnext` (case-insensitive) give 351 passed and 69 skipped,
with no failure, crash or timeout in either mode. `tools/gen-check.sh` reports the generated code up to date, and the
`tsrs_vfs` tests (96) pass. The fixture kept its name and passed before against its old baselines, so the gate should
show no pass-list change. Gate: `g148-bc541beed`; results in the batch 5 gate table at the end of this file.

### 149. `3772d1ef3a` — Bind every destructured parameter in node-builder scopes

Upstream `3772d1ef3a0224726ffcee38e966119487f5e2a1` (#65467) fixes the fake parameter scope that the node builder
enters for a signature (`enterNewScope`, `checker/nodebuilderscopes.go`): `bindPatternWorker` returned after the first
element of a destructured parameter, and before binding anything when that element was omitted, so only the first
name of each binding pattern shadowed outer names. A later name such as `isNaN` in `([first, isNaN]) =>
globalThis.isNaN` therefore did not count as shadowing the global, and declaration emit printed the return type as
`typeof isNaN` instead of `typeof globalThis.isNaN`. It now binds every element, skipping omitted ones. Upstream
extends `declarationEmitGlobalThisPreserved.ts` with later array and object elements, an omitted element and nested
patterns.

tsrs follows in `bind_pattern` (`crates/tsrs_checker/src/nodebuilderscopes.rs`), which had copied the early return
(with a comment saying so): it now loops over every element and binds each binding element. No deviation from Go. The
published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: `declarationEmitGlobalThisPreserved` passes every baseline
in Go history and with `--fast`; with the previous checker it fails only its JS/declaration baseline. The 925 fixture
variants matching `declarationEmit|isolatedDeclaration|globalThis|destructur|bindingPattern` (case-insensitive) give
824 passed and 101 skipped, with no failure, crash or timeout in either mode. Warnings-denied Clippy and the tests of
`tsrs_checker`, the source lint and rustfmt pass. The fixture kept its name and passed before as the shorter upstream
version, so the gate should show no pass-list change. Gate: `g149-3772d1ef3`; results in the batch 5 gate table at
the end of this file.

### 150. `e7e1efd3bc` — Create declaration emit accessibility diagnostic closures lazily

Upstream `e7e1efd3bc387b38c6dad3c7b36b4d901b45e14d` (#65026) is a speed change in the declaration transformer with
no change in output. Every declaration, parameter, type parameter and inferred type it emitted built a selector
closure (`createGetSymbolAccessibilityDiagnosticForNode` or `...ForNodeName`) up front, in case a private-name error
had to be reported; such errors are rare. The shared state now holds a small value, `symbolAccessibilityDiagnosticContext`
(`diagnostics.go`: a node, a for-node-name flag or a custom function), and its `getDiagnostic` builds the selector only
when the symbol tracker reports an accessibility error (`tracker.go`); with neither node nor custom function it panics
as `throwDiagnostic` did. `setupDiagnosticContext` (`transform.go`) returns a `savedDiagnosticContext` value that
`restoreDiagnosticContext` puts back, instead of a cleanup closure, and the export-assignment, CommonJS export and
class `extends` sites wrap their custom functions with `customDiagnosticContext`. No test, fixture or baseline changes.

tsrs follows in `tsrs_declarations`: `SymbolAccessibilityDiagnosticContext` and `SavedDiagnosticContext`
(`types.rs`) replace the `get_symbol_accessibility_diagnostic` field (an `Rc<dyn Fn>` allocated at each site) of the
shared state; `diagnostic_context_for_node`, `diagnostic_context_for_node_name`, `custom_diagnostic_context` and
`get_diagnostic` are in `diagnostics_.rs`; `setup_diagnostic_context` returns the saved value and the new
`restore_diagnostic_context` restores it (`transform_1.rs`, callers in `transform_3.rs`), and every other save and
restore site (`check_name`, `ensure_type`, `transform_top_level_declaration`, `build_class_members`,
`ensure_type_params`, `ensure_parameter`, the import-equals check) switches to the context value, as in Go. Go's value
copy becomes a `Clone` that copies a node handle and, for the custom contexts only, an `Rc`. `ensure_type_params` now
starts from the empty context as Go's zero value does, instead of an `Option`. The tracker clones the context before
calling `get_diagnostic`, as it cloned the function before. No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the 1323 fixture variants matching
`declarationEmit|privacy|isolatedDeclaration|declFile|declarationMap|jsDeclarations|expando|exportAssignment|exportDefault|importEquals|computedPropertyNames`
(case-insensitive) give 1098 passed and 225 skipped, with no failure, crash or timeout in any baseline, in Go history
and with `--fast`; against the runner built at entry 146 (the transformer before this change) the pass lists differ
only by entry 149's `declarationEmitGlobalThisPreserved` JS pass. The `tsrs_compiler` integration tests (60), warnings-denied Clippy on
`tsrs_declarations` (which has no tests of its own), the source lint and rustfmt pass. With no output change, the gate
should show no pass-list change. Gate: `g150-e7e1efd3b`; results in the batch 5 gate table at the end of this file.

### 151. `68672025cc` — Optimize `getPropertiesOfUnionOrIntersectionType`

Upstream `68672025cc6f01c845051d9f9b04200b0382942c` (#65529) changes which constituent lists a union's properties.
Since a property of a union must exist in every constituent, `getPropertiesOfUnionOrIntersectionType`
(`checker/checker.go`) walked the constituents only up to the first one without an index signature; it now first
picks, among the constituents without an index signature, the one with the fewest properties (stopping at the first
with none), and lists only that one's properties, in its order, through `getPropertyOfUnionOrIntersectionType`. The
count comes from the new `getPropertyCountOfType`, which reads the reduced apparent type's lazy member layout size
(`layout.members.Len()`) when it has one and the property list length otherwise, so counting a class or interface
member does not resolve its members' types. `isStringIndexSignatureOnlyTypeWorker` (`checker.go`) and `isWeakType`
(`relater.go`) use the count instead of the layout property list's length. Errors and baselines do not change; fewer
union properties and types are created when the first constituent is not the smallest.

tsrs follows: `get_property_count_of_type` (`crates/tsrs_checker/src/checker_09.rs`, next to
`get_layout_properties_of_type`), the representative search in `get_properties_of_union_or_intersection_type` with
Go's order of `get_index_infos_of_type` and count calls, its strict `<` and its early stop at zero, and the two
predicates (`is_string_index_signature_only_type_worker` in `checker_13.rs`, `is_weak_type` in `relater_1.rs`, whose
tsrs-only memo is unchanged). Since batch 1 both modes run upstream's member layouts, so the lazy-layout branch runs
the same with `--fast`. No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the 1122 fixture variants matching
`union|discriminat|weak|indexSignature|excessProperty|intersection|narrowing|keyof|mappedType|spread|typeGuard|controlFlow|literalType|conditionalType|objectRest|optionalPropert`
(case-insensitive) give 1092 passed and 30 skipped in Go history with no failure, crash or timeout, and the same with
`--fast` except one timeout in the debug-build runner (below); entry 138's slice still gives 949 passed and 87 skipped
in both modes. With `--extendedDiagnostics` over the same 1122 materialized variants (leaving out
`jsEmitIntersectionProperty`, an `--incremental` case whose repeated runs reused the build info), Go's `tsc` built at
this commit and at its parent changes counts in 1049 of the 1121, mostly through the lib's unions (typically Symbols
−84 and Types −8), and tsrs's default mode changes Symbols and Instantiations by exactly Go's amounts in all 1121
(Symbols −99550 and Instantiations −243 in total, e.g. `unionAndIntersectionInference3` Symbols 58638 → 58430);
Symbols and Instantiations still equal Go's in all but the same two variants as before
(`contextualTypeFunctionObjectPropertyIntersection` and `excessPropertyChecksWithNestedIntersections`, unchanged).
Types fall by Go's amount in 1101 variants; in the other 20 the Types gap to Go narrows in 14 (by up to 34, e.g.
`objectRestSpread` Go 5560 → 5478, tsrs 5521 → 5473) and widens by one to three types in 6 (`weakType` Go 29856 →
29851, tsrs 29590 → 29582), at most 0.01 points; in total Types fall by 9583 in Go and 9303 in tsrs. With
`--fast --singleThreaded` 1049 variants move as well, by smaller amounts where fast mode creates fewer symbols and
types to begin with (Symbols −91725, Types −8524, Instantiations −244 in total; only `mappedTypeRecursiveInference2`'s
Instantiations change differs from Go's, −66 against −65). Go is about 5% slower on the cross-product union fixture
`crossProductUnionIntersectionRepeatedPropDeclarationsNoOOM1` (check time 4.08 → 4.29 s single-threaded), where every
constituent's properties are now counted, and tsrs adds about the same absolute time (`ci` profile 1.03 → 1.18 s);
the debug-build runner takes 51 → 60 s on it, hence the one timeout above, while the gate's `ci` build is far below
its limit. Through `tools/go-fourslash/run.mjs` (Go tests at the published pin, which this commit does not change),
the 1240 completion, quick info, signature help and hover groups give 1088 passed, none failed and 152 skipped, and the
149 groups matching `Union|Destructur|BindingPattern|GlobalThis|Weak|IndexSignature` (case-insensitive, covering
entry 149's node-builder change too) give 139 passed, none failed and 10 skipped. Warnings-denied Clippy and the tests
of `tsrs_checker`, the source lint and rustfmt pass. Upstream changes no fixture or baseline, so the gate should show
no pass-list change. Gate: `g151-68672025c`; results in the batch 5
gate table at the end of this file.

### Pin move — `typescript@7.1.0-dev.20261117.1`

The batch ends on the published nightly `typescript@7.1.0-dev.20261117.1`, whose `gitHead` is
`68672025cc6f01c845051d9f9b04200b0382942c` (entry 151), and moves the published pin to it, as batch 4's pin move did.
Cargo's `[workspace.metadata.typescript]` (version, commit and nightly), the root and `npm/` TypeScript dev
dependencies, `bench/projects.json`'s `tsgo` and `reference` (no recipe changed) and the two files
`tools/gen-release-version.mjs` writes from Cargo (the release stamp in `crates/tsrs_execute/src/release_generated.rs`
and the `.tsbuildinfo` build identity in `crates/tsrs_incremental/src/release_generated.rs`) now name it;
`tools/gen-check.sh --write` changes nothing else. The lockfile resolves the nightly with its seven native packages;
their integrities match the npm registry's, and a frozen install succeeds. No workspace manifest changes. No
`packages/typescript/` file changes in this batch (`056d69edb..68672025c`), so `sync-upstream.mjs --source-commit` at
the pin rewrites only the commit in `npm/tsrs/UPSTREAM.json`; `sync-upstream.mjs --check` matches its 205 files.
`tools/port/generated.mjs --write` changes only the API inventory header. Entry 126 mirrored upstream's new `extends`
case in the generated tsconfig tests by hand while ts-ref was ahead of the pin; at the pin the tool writes the same
option declarations and tsconfig fixtures that are committed, and its inventory check passes: `proto.go` still has 190
methods, and this batch adds none. The root package version stays `7.1.0-beta.tsrs9`. Documents that name the current
pin follow it (COMPATIBILITY, DEFAULTS, EMIT, LSP, NODE_API, NODE_API_VALIDATION, the npm README, the codec and
checker-lane READMEs and the codec and transport Node test oracles). The recorded-run counts that COMPATIBILITY,
NODE_API and NODE_API_VALIDATION cite are the same in the run below, and so are COMPATIBILITY's content-mapper counts
(all 61 content-mapper Fourslash groups pass at the pin, and no content-mapper fixture changes in this batch). Other
README text this batch made stale (`tools/gen-diagnostics/README.md` still names `7d0980895` as the source of the
locale catalogs entry 147 copied at `29a3cc977`) is left for a README pass.

Version string: Go's source default is still `7.1.0-dev` at the pin (`tsc/internal/core/version.go` does not change in
this batch), so `crates/tsrs_core/src/version.rs` keeps it. Go's package.json values and tsconfig parsing change in
this batch (entry 126), so the handcrafted module resolver oracle (`tools/oracle/module/main.go`) was built at the pin
and rerun on its 18 scenarios: its output equals the committed `crates/tsrs_module/testdata/oracle/expected.jsonl`
byte for byte, and the 53 `tsrs_module` tests pass. The LSP protocol changes too (entry 134, which re-recorded
`oracle.txt` at its own commit), so the protocol codec oracle (`tools/oracle/lsproto`) was rebuilt at the pin. It
compiles unchanged, and its type registry regenerates unchanged (569 types). At the pin Go gives the committed answers
for all 6,869 `oracle.txt` inputs, apart from json/v2's per-process choice between "cannot unmarshal" and "unable to
unmarshal" (3,131 lines), which the test already ignores; `filename.txt` is unchanged; and a fresh recording at the pin
(6,826 lines, not committed, since a new recording reshuffles its random cases) passes the three `tsrs_lsproto` oracle
tests. Entry 127's glob matcher has no oracle program; its two mirrored Go tests pass with the other `tsrs_core`
tests. Entry 148 changes a standard library file (`lib.esnext.sharedmemory.d.ts`), so the nightly's libraries differ
from the previous nightly's; tsrs's libraries hash the same as the new nightly's. `build-published.mjs` builds a
`noembed` CLI that reports `Version 7.1.0-dev.20261117.1 (tsrs 7.1.0-beta.tsrs9, microsoft/TypeScript@68672025cc6f)`,
and `version-check.mjs` passes against the published compiler (tsbuildinfo `version`, `typesVersions` selection,
version and source stamps, library hash).

Benchmark oracle snapshots: `tsrs_determinism snapshot` rewrote all 22 from the published nightly's Go compiler
(`@typescript/typescript-linux-arm64@7.1.0-dev.20261117.1`, on a Linux arm64 machine with all 22 catalog projects
already prepared), in CI's work directory (`/home/runner/work/_temp/determinism-work`) for the reasons batch 1's pin
move gives. The prepared catalog was linked there file by file (nothing writes to it), and the 32 absolute symlinks
xstate's install makes were pointed at the copy. All 22 cases passed. Every snapshot changes `typescript_commit` and
the reference provenance (version, native version, binary hash), and 21 change nothing else. webpack also loses one
diagnostic, `node_modules/zod/v4/classic/schemas.d.cts(806,5): error TS5115: Instantiations of the following types
appear infinitely circular: 'IsOptionalIn', '$ZodTypeInternals', '$InferZodRecordInput'.`; its exit status and every
other diagnostic and their order stay the same. Entry 139 removes it: Go's `tsc` built at entry 138's commit reports
it on webpack, and built at entry 139's commit (as at entries 141, 142 and 150 and at the pin) does not, the same
zod-like circularity that entry's extended fixture covers. On the same machine a `ci`-profile build of this commit
passes `tsrs_determinism check` against the new snapshots in all 528 cases (all 22 projects, every assignment, checker
count and repetition), so tsrs no longer reports that error on webpack either.

Node API: the published oracle was installed with `tools/lib/typescript-reference.mjs --install-oracle`, the step
`setup.sh --published-reference` runs once ts-ref is ready (as at the earlier pins, setup.sh itself does not handle this
linked-worktree checkout), after reinstalling the upstream client's dependencies from the pinned lockfile, which this
batch does not change. On Linux the upstream and parity suites, 1,044 tests (no entry of this batch adds one), give
1,041 passes and 3 todos on both the published Go compiler and the nightly-stamped tsrs, with no failures and no skips.
The soft mismatches are those of batch 4's pin: on tsrs, the unported profiling requests and the two oversized-payload
transport cases, and on both servers the buildinfo `version` batch 1's pin move explains (the golden keeps the
source-built server's `7.1.0-dev`). No golden changed or was re-recorded. `method-coverage.mjs --require-pass` against
the published Go compiler and the nightly-stamped tsrs (given by its resolved path, as before) passes 1,072 of 1,072
SDK tests on both, with responses for 183 of 190 methods on both and every method's response counts unchanged, so
`npm/sdk/METHODS.md` changes only the commit in its header.

Known Node API differences, unchanged: a fresh recording of the checker lane's Go probe at the pin (`regen.sh` with a
clean TypeScript checkout at `68672025c`, kept out of the tree) was put in place of the committed goldens, with the
override files emptied, and the `tsrs_api` tests run against it. The probe and flags tests pass, and the shape test
differs in exactly the same 15 of 84 responses as before (14 wrong-kind requests answered with `panic: Invalid type
cast`, and `getSymbolAtPosition` without `file` with `panic: path must not be empty`), which keep tsrs's earlier
answers as `docs/NODE_API.md` lists. So the committed goldens, including their override files, still match Go at the
pin everywhere else.

Fourslash: `tools/go-fourslash/run.mjs` extracts its Go tests at the Cargo pin, so this commit is where tsrs's
Fourslash runs pick up the batch's new and renamed Go tests. The full suite at the pin, run once against the
`dev`-profile Fourslash server built from this commit, has 4,608 groups: 4,199 pass, 409 are skipped and none fail
(4,180 passed and 409 were skipped at batch 4's pin). Compared group by group with the pass list of batch 4's last
gate, nothing is lost, and the 19 new passes are the two new tests each of entries 125, 132 and 133 and entry 143's 13
tests whose `_js_test.go` names kept Go from building them. The gates of those entries had already run them with the
Go tests taken from ts-ref (`g144` and `g149` give the same 4,199 and 409). All 61 `ContentMapper` groups pass.

Checked on a Linux arm64 machine (this commit, ts-ref at `68672025c`): `tools/gen-check.sh` (8 generators),
`generated.mjs --check` and `sync-upstream.mjs --check` report no stale output; the dev CLI, test runner, determinism
task, Fourslash server and `noembed` nightly-stamped CLI build; `cargo check -p tsrs_wasm -p tsrs_lint --lib --target
wasm32-wasip1` with the nightly version stamp passes; the `tsrs_core` (163), `tsrs_execute` (24), `tsrs_api_transport`
(38, including the pinned Node client round trip), `tsrs_module` (53), `tsrs_tsoptions` (86), `tsrs_api` (155,
including the method inventory and the pinned Go differential), `tsrs_incremental` (32) and `tsrs_lsproto` (40) tests
pass, as do `tsrs_cli`'s two build-identity tests; and the nightly's JavaScript client decodes tsrs's codec encodings
like the Go server's (19 encodings, 2,687 lines, no mismatch). Checked locally on macOS: the source lint, the script
check and `git diff --check`. Not run: the packed-package consumer smoke test, for the reason batch 1's pin move
gives. Gate: `g152-pin-68672025c`; results below.

`g152-pin-68672025c` passed every stage: 13,790 passes in both histories with all twelve pass lists unchanged against
entry 151's gate, regressions, source lint, generated code, Clippy, workspace 1,719, scenarios 737 of 767 with none
lost, Fourslash 4,199 with none lost, the SDK copy at `68672025c`, and the Node API suites 1,041 of 1,044 on Go (built
from ts-ref) and on tsrs. It gated the pin commit after the review fixes below, rebased onto `main`.

### Batch 5 gate table

Entries were ported while earlier gates ran, so their notes point here. Porters built and tested on a Linux arm64
machine instead of locally. The gates ran on a second Linux arm64 build machine seeded with batch 4's last pass lists;
its first run, `b5-base-a4a73eee` (batch 4's last commit, compared with `g126-on-main`), reproduced batch 4's results:
13,785 passes in both histories, workspace 1,685, scenarios 737 of 767, Fourslash 4,180, and Node API 1,041 of 1,044 on
Go and tsrs. Each later gate builds the commit with the `ci` profile, runs the full conformance suite in Go history and
fast mode with ts-ref at the entry's upstream commit, and compares all twelve pass lists with the previous passing gate;
then regressions, source lint, generated code, Clippy, workspace tests and Go's tsc/tsbuild/watch scenarios (737 of 767
at every gate, none lost), plus Fourslash and the Node API suites where the entry touches them. "Gained" counts entries
across the twelve lists. Entries without a gate change no Rust, test or generated code; the next gate's suite covers
their upstream fixtures. After the review fixes below were squashed into entries 134, 137 and 144, the branch was rebased
onto `main` (batch 4's merge, the same tree as batch 4's last commit), so gate labels name the commits as they were gated.

| Entry | Upstream | Gate | Passes (both histories) | Pass lists | Other stages |
| --- | --- | --- | ---: | --- | --- |
| 125 | `318d1c6e1` | `g125-318d1c6e1` | 13,785 | unchanged | Fourslash 4,182 (+2) |
| 126 | `c99f21251` | `g126-c99f21251` | 13,785 | unchanged | workspace 1,688 |
| 127 | `d55dd50a4` | `g127-d55dd50a4` | 13,785 | unchanged | workspace 1,690 |
| 128 | `9a658196e` | `g128-9a658196e` | 13,786 | +8 (`objectShorthandGrammar`) | |
| 129 | `745e05507` | `g129-745e05507` | 13,787 | +8 (`missingSymbolLibraryDiagnostic`) | |
| 130 | `9dcc38222` | `g130-9dcc38222` | 13,787 | unchanged (the extended fixture passed before too) | |
| 131 | `2246758f3` | `g131-2246758f3` | 13,787 | unchanged | Fourslash 4,182 |
| 132 | `f936cf8e6` | `g132-f936cf8e6` | 13,787 | unchanged | Fourslash 4,184 (+2) |
| 133 | `43ab5e711` | `g133-43ab5e711` | 13,787 | unchanged | Fourslash 4,186 (+2 tests, 8 results); Node API 1,041/1,044 |
| 134 | `4f1391ecd` | `g134-4f1391ecd` | 13,787 | unchanged | workspace 1,693; Fourslash 4,186 |
| 135 | `7d744e3ca` | none (no code) | | | |
| 136 | `c04e14002` | `g136-c04e14002` | 13,787 | unchanged | workspace 1,697; Fourslash 4,186 |
| 137 | `006485800` | `g137-006485800`, then `g137-006485800-r2` | 13,787 | unchanged | see below; workspace 1,707; Fourslash 4,186; Node API 1,041/1,044 |
| 138 | `3f953582b` | `g138-3f953582b`, then `g138-3f953582b-r2` | 13,788 | +8 (`syntheticDefaultImportTypeInference`) | see below |
| 139 | `bd5148a89` | `g139-bd5148a89` | 13,788 | unchanged (the extended fixture passed before too) | |
| 140 | `9f6c5a2aa` | `g140-9f6c5a2aa` | 13,788 | unchanged | workspace 1,709; Fourslash 4,186 |
| 141 | `acd44c388` | `g141-acd44c388` | 13,788 | unchanged | |
| 142-143 | `2244019f6`, `185530217` | none (no code); entry 143's tests counted at `g144` | | | |
| 144 | `6bdcb54d2` | `g144-6bdcb54d2` | 13,788 | unchanged | workspace 1,711; Fourslash 4,199 (+13, entry 143's renamed tests) |
| 145 | `5e32f3249` | `g145-5e32f3249` | 13,788 | unchanged | |
| 146 | `ef0c06e25` | `g146-ef0c06e25` | 13,790 | +16 (`circularVarianceCachedReliability`, `circularVarianceCachedReliability2`) | |
| 147 | `29a3cc977` | `g147-29a3cc977` | 13,790 | unchanged | |
| 148 | `bc541beed` | `g148-bc541beed` | 13,790 | unchanged (the changed lib's fixtures pass before and after) | |
| 149 | `3772d1ef3` | `g149-3772d1ef3` | 13,790 | unchanged | Fourslash 4,199 |
| 150 | `e7e1efd3b` | `g150-e7e1efd3b` | 13,790 | unchanged | |
| 151 | `68672025c` | `g151-68672025c` | 13,790 | unchanged | Fourslash 4,199 |
| pin, review fixes, on `main` | `68672025c` | `g152-pin-68672025c` | 13,790 | unchanged | workspace 1,719; Fourslash 4,199; Node API 1,041/1,044 |

Node API counts are the same on Go (built from ts-ref) and tsrs at every gate that ran them (3 upstream `todo` tests).
Two gates failed one stage each, and neither is a compiler difference:

- `g137`: the workspace tests' command-line signal tests. The gate runs its stages from a background shell, where SIGINT
  is ignored, so every compiler the tests started inherited the ignored signal and, as Go's `ExitWithSignal` does,
  exited with status 130 after cleanup instead of ending by the signal; one test also raced its own cancellation. Go's
  test makes the same foreground-shell assumption. The tests now start each child with default signal handling (or
  with SIGINT ignored where a case asks for it) and run active compilations in a helper process whose file system
  blocks until the command is cancelled, as Go's do; `g137-006485800-r2` passed every stage.
- `g138`: gated entry 138 on the first entry 137, so it failed only the same tests; `g138-3f953582b-r2` passed.

### Batch 5 catalog check

Release builds on one AWS m8g.8xlarge, all 22 benchmark catalog projects (`-p <project> --noEmit --incremental false
--pretty false`), comparing `main` before this batch (batch 4's merge) with entry 151, the last ported commit; the pin
commit changes only metadata, and the review fixes change cancellation, signal and URI handling, none of which a
single command-line check reaches. Entry 151 prints byte-identical diagnostics and exit codes to the published Go
compiler `typescript@7.1.0-dev.20261117.1` on all 22 projects, both in default mode and with `--fast`. Only webpack's
output changes against `main`: it no longer reports TS5115 for zod, as entry 139 brings over, and now matches Go. No
project's Types gap to Go moves by more than 0.08 percentage points (Compiler and Compiler-Unions, single-threaded and
with four checkers, toward Go), and no Instantiations gap moves. Symbols equal Go's on 21 projects; lobehub has 2
fewer single-threaded and 5 fewer with four checkers, as at batch 4.

Against `main`, entry 151 runs -0.24% instructions (geometric mean; date-fns -2.55% to cal-diy +0.38%) and -0.20% peak
RSS in default mode, and -0.25% instructions and -0.21% peak RSS with `--fast`. No project is more than 1% slower.

### Batch 5 review

An independent review compared each commit with its Go commit and found the nine checker entries, the evidence-only
entries and the other ports faithful. Its 3 high, 9 medium and 4 low findings were all in entries 134, 137 and 144, about
cancellation, shutdown and URI edge cases rather than compiler output. Fixed: a content mapper that never answers no
longer keeps a command alive after an interrupt, because the mapper host now closes when the command's context is
cancelled, as in Go (in entry 144, which gave the host its context); API build, clean, emit and transpile requests stop
when their request is cancelled; a cancelled split check no longer reaches the checker's "previously cancelled"
assertion; mappers and other child processes start with the signal mask the process started with; Windows Ctrl+C and
console close cancel the command and exit with status 1 after cleanup, and a Windows API server waiting for its first
client returns on shutdown (both compile-checked for Windows only); the stdio API stops writing after shutdown; root
lookups and import prefetching stop at cancellation; file listings and `--explainFiles` stop at the first cancelled
write, as Go's test checks; a program cancelled after loading is freed; an idle watch ends at its context's deadline;
diagnostic formatting stops at cancellation; the language server's signal test checks for "context canceled" again;
and two LSP map keys that decode to the same URI are rejected with Go's duplicate-name error. Two lows stay: Go's
`GODEBUG=urlstrictcolons=0` opt-out has no counterpart, since tsrs reads no `GODEBUG`; and two LSP URIs that differ only
by an invalid UTF-8 byte name one file, because tsrs file names are UTF-8 strings (`docs/LSP.md`).

## Batch 6: `7.1.0-dev.20261117.1` → `7.1.0-dev.20261120.1`

### 152. `87c44d6c7d` — Clarify the error when an interface extends a constrained type parameter

Upstream `87c44d6c7dd13f0a2888c159d45b5d3064917f0d` (#65506) adds TS2884 "Interface '{0}' cannot extend type parameter
'{1}'." and reports it instead of TS2430 "Interface '{0}' incorrectly extends interface '{1}'." when the base type
that an interface fails to be assignable to is a type parameter: `interface Constrained<T extends object> extends T
{}` now gets TS2884 with the same elaboration as before. `checkInterfaceDeclaration` (`checker/checker.go`) picks the
message per base type from its `TypeFlagsTypeParameter` flag. An unconstrained type parameter is still rejected
earlier as a base type (TS2312), and other interfaces keep TS2430. Upstream adds the compiler fixture
`interfaceExtendsConstrainedTypeParameter.ts`.

tsrs follows in `check_interface_declaration` (`crates/tsrs_checker/src/checker_03.rs`), choosing the message the same
way before the assignability check. The message is generated with `tools/gen-diagnostics/gen.mjs`, and
`message_count_matches_go` moves to Go's 2247 at this commit. No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: `interfaceExtendsConstrainedTypeParameter` passes its errors
and `.js` baselines in Go history and in fast mode (it has `@noEmit` and `@noTypesAndSymbols`), and fails its errors
baseline with TS2430 when the old message is put back. The 94 fixtures matching interface `extends`/inheritance,
base types and heritage clauses pass every baseline they have in both modes. The `tsrs_diagnostics` (7) and
`tsrs_checker` (25) integration tests, warnings-denied Clippy on both crates and `tools/gen-check.sh` (8 generators
up to date, locale check) pass. The gate should gain `interfaceExtendsConstrainedTypeParameter` in the errors and JS
pass lists of both histories and lose nothing. Gate: `g152-87c44d6c7`, or the next gated entry's; results in the
batch 6 gate table at the end of this file.

### 153. `c73262b743` — Fix kqueue descriptor ownership across watch replacement

Upstream `c73262b74386c46defe294bce1c98d1c4d0c2ba9` (#65495) stops the kqueue file watcher (the BSD default, and the
macOS fallback when FSEvents is unavailable) from closing descriptors it no longer owns and from missing removals. Each
subscription cached the descriptor it started with, and closing a watch or shutting the backend down closed that
cached number, which after an atomic replacement and rewatch could belong to the new watch or to an unrelated file;
a removed directory only cleaned the subscriptions at its own path, dropping every watch's subscription there, so a
watch nested below a renamed ancestor kept watching the moved tree and an overlapping watch already on a replacement
inode lost its own. Now `entriesByWatch` records each watch's entries, and `closeWatch` and `closeSubscriptions`
close exactly the descriptors those entries hold; every open goes through the new `openEntryLocked`, which also
records the descriptor's device and inode (`kqueueIdentity`); and the new `removePathLocked` handles every removal (a
delete, rename or revoke event, or a path `compareDir` finds replaced or gone): in each watch with an entry at the
path, it removes that entry and its descendants when it is the removed entry, has no descriptor or has the same
identity, and it ends a nested watch whose root no longer resolves to the inode it watches; a watch whose root goes
gets `ErrWatchTerminated`. `compareDir` holds the lock for its whole run, checks a replaced path with `stat` (falling
back to `lstat` for a dangling link) and reports a path it rewatches after a replacement as created rather than
updated. Upstream adds six tests in the new `kqueue_test.go` (darwin and BSD only). No fixture or baseline changes.

tsrs follows in `crates/tsrs_fswatch/src/kqueue.rs`: `KqueueIdentity`, `entries_by_watch` (a watch's entries map id,
since tsrs keeps the maps in `entry_maps` and identifies an entry by map id and path where Go compares pointers),
`open_entry_locked`, `remove_path_locked`, `remove_subs_for_entry_locked`, and Go's new `close_watch`,
`close_subscriptions`, `handle_file_event`, `subscribe` and `compare_dir`. Two tsrs-only fixes for the same
descriptor bug (shutdown closed every descriptor in `fd_to_entry`; a watch's map closed once its last subscription
left) give way to Go's, the subscription id that stood in for Go's `&sub.entries` comparison goes, and the header no
longer says `compare_dir` holds the lock longer than Go. tsrs keeps its out-of-descriptors error, now on any failure
of `open_entry_locked`. Where Go would dereference a nested watch's missing root entry (it cannot happen: a watch
loses its root entry only as it leaves `entriesByWatch`), tsrs counts the watch as affected instead of panicking. The
six Go tests are mirrored in `tests/integration/kqueue_test.rs` (built only on macOS, like the module); the three
that control descriptor numbers, which Go keeps out of its parallel tests, run alone in a child process
(`isolated::in_child`), as the tsrs-only descriptor test there does, which keeps its checks and now registers its
entries in `entries_by_watch`. They need a watcher with its own backend (Go's `newTestKqueueWatcher`), so
`PlatformWatcher`'s `factory`, `DwKey`'s field and the backend's `kq` become public, and `PlatformWatcher::leak`
gives such a watcher the process lifetime that its watches' `&'static` reference needs (recorded in
`tools/lint/unsafe_sites.tsv`). Entry 180 later fixes one of these tests on macOS upstream. The published pin is
unchanged.

Validation, on the Linux dev box with `ts-ref` at this commit: the `tsrs_fswatch` tests pass (42; inotify, since the
kqueue module and its tests are not built on Linux); warnings-denied Clippy with `--all-targets` passes on
`tsrs_fswatch` for Linux and, with the `aarch64-apple-darwin` standard library added, for macOS, so the kqueue
backend and the mirrored tests compile and lint clean; the source lint and rustfmt pass. The mirrored tests were not
run (no macOS machine). No fixture, scenario or Fourslash test changes, so the gate should show no pass-list change.
Gate: `g153-c73262b74`, or the next gated entry's; results in the batch 6 gate table at the end of this file.

### 154. `6f229dad8e` — Update repo docs re: AI activity

Upstream `6f229dad8e0ddfee11d20d616b79e5faa3997ae1` (#65528) rewrites the contribution rules of microsoft/TypeScript
for people and for coding agents: `CONTRIBUTING.md` gets separate "for Humans" and "for Agents" sections (AI usage,
pull requests, issues, comments), `.github/copilot-instructions.md` becomes `AGENTS.md` and points agents at that
section, and a new issue form `.github/ISSUE_TEMPLATE/agent.yml` points AI-written bug reports at upstream's issue
skill. These are rules for working in upstream's repository; tsrs has its own `AGENTS.md` and `CONTRIBUTING.md`, which
do not follow upstream's (as for entry 07), and no copy of upstream's issue forms. The upstream `tsc/` tree
(`53ce812f45fe`) and `packages/typescript/` tree (`b6a76f766e03`) are identical before and after the commit, so no
compiler, SDK, fixture or generated input changes. This is an evidence-only entry and the commit gets no gate of its
own; the next gate covers this commit's upstream tree. The published pin is unchanged.

### 155. `64a4530623` — Omit DWARF from race-instrumented test archives

Upstream `64a453062389eccb5b921da56687e95a0c5a6943` (#65551) makes its Herebyfile's `goTestFlags` pass
`-gcflags=all=-dwarf=false` for race-detector test runs too, not only for coverage runs, because Go 1.27's larger
debug information filled its CI disks. Only `Herebyfile.mjs` changes. tsrs does not use upstream's Herebyfile or run
Go's tests under the race detector (its one Go test run, `tools/oracle/tsctests/dump.sh`, calls `go test` directly to
dump the scenario tables), so nothing applies. The upstream `tsc/` tree (`53ce812f45fe`) and `packages/typescript/`
tree (`b6a76f766e03`) are identical before and after the commit, so no compiler, SDK, fixture or generated input
changes. This is an evidence-only entry and the commit gets no gate of its own; the next gate covers this commit's
upstream tree. The published pin is unchanged.

### 156. `c823de7235` — Publish PR builds from validated, extracted files

Upstream `c823de7235bc795058ef28ecf11e0a03e0128a69` (#65550) hardens the pull-request build publishing that entries
112 and 115 recorded: `tools/scripts/validate-pr-build.mjs` now extracts each tarball into an empty output directory,
checks the extracted files (plain, unlinked files and directories under `package/`, allowed root entries) and allows
only a fixed list of `package.json` fields, and `.github/workflows/pr-build.yml` publishes those checked directories
with `npm publish --ignore-scripts` instead of the tarballs, so npm never reads unvalidated input. tsrs has neither
the workflow nor the script, and its own release publishing (`npm/tsrs`, the `@tsrs/` platform packages) is
separate, so nothing applies. The upstream `tsc/` tree (`53ce812f45fe`) and `packages/typescript/` tree
(`b6a76f766e03`) are identical before and after the commit, so no compiler, SDK, fixture or generated input changes.
This is an evidence-only entry and the commit gets no gate of its own; the next gate covers this commit's upstream
tree. The published pin is unchanged.

### 157. `be7b4fec65` — Preserve JSON-RPC error details in string formatting

Upstream `be7b4fec65ab12fddc4d3dcf1ff8c6421501b74d` (#65500) makes a JSON-RPC error's text (`ResponseError.String`
and `Error`, `jsonrpc/jsonrpc.go`) include its data: `[code]: message`, a newline and the data's JSON when the error
has data that encodes. Before, the inverted check left the data out whenever it encoded and printed `[]` after the
message when it did not; now an error without data, or with data that cannot be encoded, prints `[code]: message`.
Upstream adds `TestResponseErrorString` (`lsp/lsproto/jsonrpc_test.go`). No fixture or baseline changes.

tsrs has two ports of `jsonrpc.go`, both follow: `ResponseError::string` in `crates/tsrs_ipc/src/jsonrpc/jsonrpc.rs`
(the content mapper and other IPC connections) and in `crates/tsrs_lsproto/src/jsonrpc/jsonrpc.rs` (the language
server). The API transport's `ResponseError` has no data (the API server never sets it, and errors it receives are
reported as `ipc: remote error [code]: message`, as in Go), so it is unchanged. The Go test is mirrored as
`test_response_error_string` in `tsrs_lsproto`'s `lsproto_jsonrpc_test.rs`, without Go's nil-receiver case (a Rust
`ResponseError` is never nil) and with a non-finite number standing in for Go's unencodable channel. `tsrs_ipc`'s
`response_error_string`, which pinned Go's old `[]` output, now expects Go's new text and checks Go's data case too.
No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the `tsrs_ipc` (34) and `tsrs_lsproto` (42) tests pass, and
warnings-denied Clippy on both crates passes. No fixture, scenario or Fourslash test changes, so the gate should show
no pass-list change. Gate: `g157-be7b4fec6`, or the next gated entry's; results in the batch 6 gate table at the end
of this file.

### 158. `21ba970871` — Fix panic when declaration emit resolves an oversized tuple type

Upstream `21ba970871efd2766ee46813d0bb67253e7878fa` (#64385) fixes a crash in declaration emit. When the emit resolver
resolves a type whose spread would make a tuple of 10,000 or more elements (`TupleNormalizer.normalize`,
`checker/checker.go`), the checker has no current node, and `ast.IsPartOfTypeNode(nil)` panicked while choosing
between TS2799 and TS2800. It now reports the error only when there is a current node, and otherwise just fails the
normalization (the type becomes the error type), since an error raised during emit has no location and is never shown.
Upstream adds the compiler fixture `noCheckDeclarationEmitOversizedTuple.ts` (`@noCheck` with declaration emit of a
class property typed with a recursive tuple-doubling alias).

tsrs follows in `TupleNormalizer::normalize` (`crates/tsrs_checker/src/checker_11.rs`), with Go's comment: the
diagnostic is chosen and reported only when `current_node` is set. tsrs did not panic before: with no current node it
reported TS2800 without a location, which the test runner caught as a diagnostic added by the emit resolver, and its
`.types` baseline printed `any` where Go prints `error`. No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: `noCheckDeclarationEmitOversizedTuple` passes its errors,
`.types`, `.symbols` and `.js` baselines in Go history and in fast mode; with the previous checker it fails its errors
baseline (the TS2800 emit-resolver error above) and its `.types` baseline in both modes. The 293 fixture variants
matching `tuple|noCheck|tooLarge|variadic|restElement|spread` (case-insensitive) give 280 passed and 13 skipped in
errors and `.js` and 276 passed in `.types` and `.symbols`, with no failure, crash or timeout in either mode. The
`tsrs_checker` integration tests (25) and warnings-denied Clippy on `tsrs_checker` pass. The gate should gain
`noCheckDeclarationEmitOversizedTuple` in every pass list of both histories and lose nothing. Gate: `g158-21ba97087`,
or the next gated entry's; results in the batch 6 gate table at the end of this file.

### 159. `aaca0a466f` — Check the preceding rune before recognizing conflict markers

Upstream `aaca0a466f8d41e9a6446b60a4bc0cc8354bca79` (#65464) fixes the line-start test in `isConflictMarkerTrivia`
(`scanner/scanner.go`). When the byte before a possible marker was not an ASCII line break, it decoded the last rune
of the text ending two bytes before the marker instead of the rune right before it, so a marker two bytes after a line
break (`\nab<<<<<<< x`, or one indented by two spaces) was taken as a conflict marker, and one right after U+2028 or
U+2029 was not. It now decodes the rune that ends at the marker, and only when the preceding byte is not ASCII.
Upstream adds the Go test `TestConflictMarkerLineStart`.

tsrs had the same code and follows in `is_conflict_marker_trivia` (`crates/tsrs_scanner/src/scanner.rs`), which
becomes public for the test. Go's test is mirrored as `test_conflict_marker_line_start` in the `tsrs_scanner`
scanner tests, with every case and the four marker kinds; its two invalid UTF-8 prefixes are given as their lossy
decoding (U+FFFD), which is what tsrs's scanner sees for such source text, with the same expected answers. No
deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the `tsrs_scanner` integration tests (12) pass, and the
mirrored test fails with the previous scanner (first on the line separator case). The 219 fixture variants matching
`conflictMarker|lineSeparator|paragraphSeparator|unicode|scanner` (case-insensitive) give 142 passed and 77 skipped,
with no failure, crash or timeout in either mode, and through `tools/go-fourslash/run.mjs` the 7 groups matching
`ConflictMarker|ConflictDiff3|MergeConflict` (formatting and syntactic classification of conflict markers) pass.
Warnings-denied Clippy on `tsrs_scanner` passes. No upstream fixture or baseline changes, so the gate should show no
pass-list change. Gate: `g159-aaca0a466`, or the next gated entry's; results in the batch 6 gate table at the end
of this file.

### 160. `10eae76e23` — Fix JSDoc node types

Upstream `10eae76e2336079679a31f94fca8774334e04e76` (#65499) corrects two AST node shapes in its schema
(`tools/scripts/tsc/ast.json`) and everything generated from it. `JSDocSignature`, the type expression of a
`@callback` or `@overload` tag, no longer embeds `FunctionLikeBase`: it has its own `TypeParameters` (a list of
`JSDocTemplateTag`), `Parameters` (a required list of `JSDocParameterTag` and `JSDocThisTag`) and `Type` (a
`JSDocReturnTag`), since those are the tags, not declarations. So it is no longer a function-like node or a locals
container: `IsFunctionLikeKind` (`ast/utilities.go`) drops it, it leaves the generated `FunctionLikeData` and
`LocalsContainerData` dispatch tables (`ast_generated.go`), the factory takes the new types, and
`reparseJSDocSignature` (`parser/reparser.go`) reads the three fields directly instead of going through the
function-like `Parameters()` and `Type()` accessors. And the `ModuleBody` alias gains `Identifier`, since the last name
of a JSDoc namespace path (`@typedef {string} Outer.Inner.Value`) is one. The SDK's generated AST types, factory,
guards and visitor follow, its generator parenthesizes a union element type of a raw list (`schema.ts`,
`generate-ts-ast.ts`), and `test/sync/ast.test.ts` gains two tests for these shapes. No compiler output changes.

tsrs follows: `tools/gen-ast/gen-ast.ts` regenerates `crates/tsrs_ast/src/generated.rs` from the new schema (the
`JSDocSignature` struct with the three fields, its accessors, factory, child visitors, and both dispatch tables without
it), and its declaration policy row for `JSDocSignature` keeps only the `symbol` accessors it hides, because the
function-like ones it also hid are no longer generated. `tools/gen-ast/schema.ts`, the copy of upstream's
`schema.ts`, takes the `formatTypeScript` change (TypeScript output, which tsrs does not generate) and still differs
from upstream only in how it finds the checkout root. `is_function_like_kind` (`crates/tsrs_ast/src/utilities_1.rs`)
drops `JSDocSignature`; `parse_jsdoc_signature` (`crates/tsrs_parser/src/jsdoc.rs`) passes the required parameter
list; `reparse_jsdoc_signature` (`reparser.rs`) reads the parameters, their list's position and the return tag from
the node's fields; and the `JSDocSignature` case of `nodecopy.rs` passes the node's own type parameters and
parameters, as Go's `nodecopy.go` does (it would otherwise reach the function-like accessors, which now panic on this
kind in both). The checker's `can_have_locals` keeps `JSDocSignature`, as Go's does. The API codec generator and the
AST oracle's field tables produce the same output as before (the wire format does not change), and the SDK copy is
re-synced to this commit (`npm/tsrs/UPSTREAM.json` and five files, with the two new tests). No deviation from Go. The
published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the 910 fixture variants matching
`jsdoc|callback|overload|typedef|template` (case-insensitive) give 868 passed and 41 skipped in errors and `.js` and
861 passed in `.types` and `.symbols`, in Go history and with `--fast`, with no failure or crash; the one timeout in
both modes, `templateLiteralTypeExcessiveLength`, is the debug runner's speed (it passes every baseline in 44 s with a
longer limit). Upstream's Node API suites at this commit (`run-upstream.mjs --suite all --source-commit`, Linux dev
box, no trace) pass 1,043 of 1,046 tests with 3 todo on both the source-built Go oracle and a dev build of tsrs,
including the two new AST tests. Through `tools/go-fourslash/run.mjs` the 345 groups matching JSDoc, callback,
overload and typedef tests give 311 passed, none failed and 34 skipped. The `tsrs_ast` (36), `tsrs_parser` (12) and
`tsrs_api_codec` (18) integration tests, warnings-denied Clippy on those crates and `tsrs_checker`, the parser's
examples, `tools/gen-check.sh` (8 generators up to date), `sync-upstream.mjs --check` (205 files), the source lint and
rustfmt pass. No compiler fixture or baseline changes, so the gate should show no pass-list change, and with
`--node-api` the SDK copy at this commit and the two new tests passing on both binaries. Gate: `g160-10eae76e2`, or
the next gated entry's; results in the batch 6 gate table at the end of this file.

### 161. `aacfe85418` — Fix incorrect node type annotations

Upstream `aacfe85418fb7d9dd76bca79e008f818d64cbe3e` (#65489) corrects the documented node kinds in Go signatures:
`tryReuseExistingNodeHelper` (`checker/nodecopy.go`) takes and returns any node rather than a type node; the printer
factory's `getName`, `GetLocalName(Ex)`, `GetExportName(Ex)` and `GetDeclarationName(Ex)` return any node and
`GetNamespaceMemberName` a property access (`printer/factory.go`); the `transformNamedEvaluationOf...` functions
return the kind they update instead of an expression (`transformers/estransforms/namedevaluation.go`); and
`IsGeneratedIdentifier` (`transformers/utilities.go`) takes any node. These names are all Go aliases of `ast.Node`
(`ast_generated.go`), so no code path or output changes. tsrs passes every node as `P<Node>` (`docs/PORTING.md`
"Naming": no alias names for the common pointer), and its `try_reuse_existing_node_helper`, `get_name` and the other
factory name helpers, `transform_named_evaluation*` and `is_generated_identifier` already have the signatures these
annotations now describe, so nothing applies. The upstream `tsc/` tree changes (`29ea3130200f` to `9d359e4c0563`)
only in these four Go files, and `packages/typescript/` (`beee38c7c7b4`) not at all. This is an evidence-only entry:
no Rust, test or generated code changes. The published pin is unchanged. Gate: `g161-aacfe8541`, queued on this
commit for the main lane's entries since batch 5's merge (152, 154 to 156 and 158 to 161); results in the batch 6
gate table at the end of this file.

### 162. `3898ae1001` — Prevent emitted files from retriggering native watch builds

Upstream `3898ae1001a2b3c813158e3a675c8694d7f4d30b` (#65475) stops `tsc --watch` from rebuilding for files its own
builds wrote, and from missing changes behind a directory event. The watcher (`execute/watcher.go`) now records each
file it writes (`emittedFiles`, output to source, through an emit `WriteFile` hook; on the first build also the
declaration outputs that restored build info says were emitted, through the new incremental
`ForEachEmittedDeclarationFile`) and drops them again when their source goes or stops emitting there
(`pruneEmittedFiles`). `isRelevantChange` becomes `filterRelevantChanges`, which keeps only the relevant events: a
file the build read or a content mapper watches; a directory under a watch that the build saw or the config does not
exclude (the new `ParsedCommandLine.IsExcludedDirectory`, which matches excluded directories themselves); or a new
file with a supported extension that the config may match and the watch did not write. A path that was a directory
the build saw (`seenDirectories`, every ancestor of a seen file) still counts as a directory after it is deleted or
replaced by a file (`isDirectoryChange`); such a change, or a deleted directory, forces a full build, and evicts the
cached files below it. No fixture or baseline changes; upstream adds 13 tests to `watch_shallow_test.go` and
`TestContentMapperWatchNewUppercaseExtension`.

tsrs follows in `crates/tsrs_execute/src/watcher.rs` (`filter_relevant_changes`, `is_directory_change`,
`seen_directories`, `emitted_files`, `prune_emitted_files`, the `write_file` hook in `compile_and_emit`, the
first-build pass and the directory eviction), `crates/tsrs_incremental/src/program.rs`
(`for_each_emitted_declaration_file`) and `crates/tsrs_tsoptions/src/parsedcommandline.rs` (`is_excluded_directory`),
and ports Go's `FastPathBuilds`/`FullBuilds`; `tsc::Watcher` gets `Any` as its supertrait so tests can reach them, as
Go's tests type-assert the watcher. Upstream's mechanism replaces two tsrs-only ones: `drop_own_output_events` (which
dropped events for every output the config could produce, plus their parent directories) and the narrowing of Go's
old `PossiblyMatchesDirectoryName` test to directories; keeping them would contradict Go's new tests (an output
never written is a new input; a seen directory's event rebuilds even when an output event comes with it). For Go
parity, `--watch` also drops the two tsrs-only filters that remained: events of files whose modification time had not
changed since they were parsed (`drop_unchanged_file_events`), and, of the directories Go's rule keeps that the build
did not see, those neither matched by the config's wildcards nor in a `node_modules` (`directory_change_matters`). The
first hid an edit that keeps the file's time (a tool that preserves timestamps, a file system that rounds them),
since Go evicts the parsed file of every event of a file the build read and reads it again; the second left out the
cycle, and its status line, that Go runs for a new directory under a watch that the config does not exclude. So
`--watch` now runs a cycle with unchanged diagnostics for a metadata-only change (chmod, which FSEvents reports) and
for such a directory, and on macOS can run one more for a file saved during the first build, whose late FSEvents event
follows the cycle that the rescan of such files already ran. `-b --watch` keeps both filters: its orchestrator is not
part of this change, and it also reuses a parsed file whose modification time is unchanged, so an edit that keeps the
time can be missed there. (Since fixed: `-b --watch` lets these events through too, and the next read of a file an
event names compares its text, `HostImpl::reread_watch_source_files`.) `prune_emitted_files` deletes entries as it ranges, as Go does, through a new
`SyncMap::retain` that filters each shard under its write lock, instead of first copying every output/source pair.
The tsrs-only `the_watch_ignores_its_own_outputs` now sends the outputs' events itself: the scenario runner also sends
an event for each parent directory of a changed file, and the project directory is one the build saw, so in Go and now
in tsrs it starts a cycle. `docs/DEFAULTS.md` says that tsgo's `--watch` now skips the files it wrote too, and that
only `-b --watch` keeps the two filters; `notes/watch-macos.md` marks the macOS fixes `--watch` no longer has. The 14
Go tests are mirrored in the new `tsctests/watch_shallow_test.rs` and in `watch_test.rs`. Two tsrs tests at the end of
`watch_shallow_test.rs` send only file and directory events: an edit that keeps the file's time reports TS2322 and
undoing it clears it, and a new directory under the watch of a `files` config starts a full build with the "File
change detected" status; both fail while the filters are in place. `SyncMap::retain` has a `tsrs_core` test. The
macOS-only `watch_macos.rs` tests that asserted the removed filters now expect Go's cycle in `--watch`, with a fresh
build's diagnostics (`a_metadata_change_reports_what_a_fresh_build_does`,
`a_new_directory_beside_the_project_starts_a_cycle_in_watch`); they were not run (no macOS runner), but the CLI on
Linux watches the project's parent in the same case and runs one cycle with no errors for the new directory beside
the project. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the 14 mirrored tests and the rest of `tsrs_execute`'s
integration tests (40), and the `tsrs_tsoptions` (86) and `tsrs_incremental` (32) tests pass; warnings-denied Clippy on
the three crates, the source lint and rustfmt pass. Go's `tsc` and `tscWatch` scenario tables, dumped from this commit
(767 scenarios in all), replay with the same 375 passes and 27 failures (help, `--init`, locale, generateTrace and the
other known gaps) with and without this change. The removal of the two filters and the in-place pruning were checked
with `ts-ref` at the batch end (`f5a247c0c`; none of this entry's Go files change after it): `tsrs_execute`'s 42
integration tests, `tsrs_core`'s 165 and `tsrs_tsoptions`'s 86, the CLI's Linux watch and termination tests (5),
warnings-denied Clippy on `tsrs_core` and `tsrs_execute`, the source lint and rustfmt pass, and all 767 scenarios of
the `tsc`, `tsbuild` and watch tables replay with the same 737 passes and 30 failures (375 and 27 in `tsc` and
`tscWatch`) before and after them. No fixture, baseline or Fourslash test changes, so the gate should show no
pass-list change and 17 more workspace tests. Gate: `g162-3898ae100`, or the next gated entry's; results in the
batch 6 gate table at the end of this file.

### 163. `53e665f94d` — Match typed-path lint URL detection to runtime roots

Upstream `53e665f94d5dad40ce64ab573fb6e28d6a305224` (#65490) fixes the `typedpaths` analyzer in its Go lint tooling
(`tools/customlint/typedpaths.go`, added with #64159's strongly typed paths), which checks constant string arguments to
the Go `tspath` typed-path constructors and conversions (`RootedPathFromNormalized`, `RootedPathFromAbsolute`, ...).
`isLiteralURLPath` treated any constant whose second byte is `:` as a drive root, so `c:d://server/a?b` and
`1:x://server/a#b` were not checked as URLs and their query or fragment went unreported; it now takes only an ASCII
letter, a colon and then the end of the string or a separator as a volume root, as the runtime's root detection does,
and `literalURLPathPart` reuses it. Its testdata gains three newly rejected and five accepted constants. The
analyzer checks Go source only and has no tsrs counterpart, as for the analyzers of entries 35, 43 and 59: tsrs's
`tools/lint/source.mjs` checks unsafe sites, atomic orderings, Send/Sync impls and unit tests, and tsrs did not port
Go's typed-path newtypes (notes/typescript-623-ports.md entry 31: paths stay strings and the canonical `Path`), so
there are no typed constructor calls with constant arguments to lint. The runtime root detection the analyzer now
matches is unchanged. The upstream `tsc/` tree (`c2c96723d1e4`) and `packages/typescript/` tree (`beee38c7c7b4`) are
identical before and after the commit, so no compiler, SDK, fixture or generated input changes. This is an
evidence-only entry and the commit gets no gate of its own; the next gate covers this commit's upstream tree. The
published pin is unchanged.

### 164. `1188c91a18` — Keep formatting fragments out of source-file statement lists

Upstream `1188c91a186786ce9e55c9a6710783c2a4125d30` (#65491) stops putting a printed fragment (a class member, case
clause, type literal or import specifier that a code fix, completion snippet or the API's `formatNodeForInsertion`
inserts) into the statement list of the synthetic source file the formatter reads, which made that file an invalid
AST. `CreateSyntheticSourceFile` (`printer/syntheticfile.go`) no longer takes the node and gives the file an empty
statement list, so it only supplies the text and line map; `FormatNodeGivenIndentation` (`format/api.go`) formats the
whole text with the node as the traversal root, so comments outside the node's range, such as a trailing comment
after a removed semicolon, are formatted too; `assignPositionsToNodeWorker` (`printer/changetrackerwriter.go`) sets
the parent of every child (its callback returned true, which stopped after the first), since the synthetic file no
longer sets them; `childStartsOnTheSameLineWithElseInIfStatement` (`format/indent.go`) finds the `else` keyword from
the `if` statement instead of the file root, which no longer contains the fragment; and the change tracker
(`ls/change/trackerimpl.go`) formats the positioned node in a synthetic file made with the target file's parse
options, as completions and the API already did. Upstream adds the Go test `TestFormatPrintedFragment` and the
benchmark `BenchmarkFormatPrintedFragmentBranches`.

tsrs follows in `create_synthetic_source_file` (`crates/tsrs_printer/src/syntheticfile.rs`),
`assign_positions_to_node_worker` (`changetrackerwriter.rs`, dropping the comment that explained the old early stop),
`format_node_given_indentation` (`crates/tsrs_ls/src/format/api.rs`),
`child_starts_on_the_same_line_with_else_in_if_statement` (`format/indent.rs`, through
`astnav::find_preceding_token_ex`), `get_formatted_text_of_node` and `get_nonformatted_text` (`change/trackerimpl.rs`),
and the two other callers, `print_and_format_node_with_settings` (`completions_4.rs`) and the API's
`handle_format_node_for_insertion` (`crates/tsrs_api/src/printing.rs`). Go's test is mirrored as
`test_format_printed_fragment` in the `tsrs_ls` format API tests, with all eight cases; Go's benchmark is not ported,
as tsrs has no home for Go's package benchmarks (as in entry 06). No deviation from Go. The published pin is
unchanged.

Validation, on the dev box with `ts-ref` at this commit: the `tsrs_ls` (83, the new test included), `tsrs_printer`
(18) and `tsrs_api` (157) integration tests and warnings-denied Clippy on the three crates pass, and the new test
fails ("trailing line comment" keeps its semicolon) with the previous formatter range, `else` lookup and parent
assignment. Through `tools/go-fourslash/run.mjs` the 1,063 groups matching formatting, code fixes, organize imports,
import fixes, auto-imports and class member, object literal method and snippet completions give 937 passed, none
failed and 126 skipped. Upstream's Node API `api` suites (sync and async, `run-upstream.mjs --suite upstream --filter
api --source-commit`, no trace), which include `formatNodeForInsertion`, pass 801 of 801 on both the source-built Go
oracle and a dev build of tsrs. The source lint passes. No compiler fixture, fourslash test or baseline changes, so
the gate should show no pass-list change, with `--fourslash` and `--node-api` unchanged. Gate: `g164-1188c91a1`, or
the next gated entry's; results in the batch 6 gate table at the end of this file.

### 165. `0f7a537886` — Parse JSDoc `@augments` and `@implements` as TypeReference

Upstream `0f7a5378866a644e86ce1a491c3f7533a660c42f` (#65537) parses the class name of a JSDoc `@augments`/`@extends`
or `@implements` tag as a type reference (an entity name of identifiers and qualified names, with type arguments)
instead of an expression with type arguments, so a JS class's `@implements {Base}` reports the ordinary TS2314
"Generic type 'Base<T>' requires 1 type argument(s)." instead of TS8026, which asks for an `@extends` tag. The AST
schema (`ast.json`) types both tags' `ClassName` as `TypeReferenceNode`; `parseJSDocHeritageTypeReference`
(`parser/jsdoc.go`) replaces `parseExpressionWithTypeArgumentsForAugments` and
`parsePropertyAccessEntityNameExpression`; the reparser's `@augments` case compares the `extends` expression with
the tag's entity name through the new `isSameEntityName`, and `ast.HasSamePropertyAccessName` is deleted;
`isPartOfTypeExpressionWithTypeArguments` no longer counts the two tags as parents; and in the checker,
`getIntendedTypeFromJSDocTypeReference` skips a reference that names a heritage class (new `isHeritageTypeReference`),
so `@extends {String}` and `@implements {Boolean}` keep naming the global or local class rather than becoming
`string` or `boolean`, the TS8026 test drops its `@augments` exception, and `checkJSDocAugmentsTagMatchesExtends`
takes the source name from the entity name (new `getLastIdentifierOfEntityName`). Hover reads the tag's type name.
The SDK's AST types, factory, visitor and `isPartOfTypeExpressionWithTypeArguments` follow. Upstream adds the
compiler fixtures `jsdocHeritageBuiltinNames` and `jsdocImplementsTagMissingTypeArguments`.

tsrs follows in `parse_jsdoc_heritage_type_reference` (`crates/tsrs_parser/src/jsdoc.rs`), the `JSDocAugmentsTag`
case of `reparse_hosted` and the new free function `is_same_entity_name` (`reparser.rs`), removes
`has_same_property_access_name` and the two tag cases of `is_part_of_type_expression_with_type_arguments`
(`crates/tsrs_ast/src/utilities_2.rs`), adds `is_heritage_type_reference` and the guard to
`get_intended_type_from_jsdoc_type_reference` and drops the exception from `get_type_from_class_or_interface_reference`
(`crates/tsrs_checker/src/checker_11.rs`), adds `get_last_identifier_of_entity_name` (`grammarchecks.rs`) for
`check_jsdoc_augments_tag_matches_extends` (`jsdoc.rs`), whose source name is now never absent, and reads the type
name in hover (`crates/tsrs_ls/src/hover.rs`). The `@implements` case still clones the class name into the class's
`implements` clause, which now holds that type reference, as in Go. The regenerated AST, codec and AST oracle field
tables do not change (tsrs types every child as `P<Node>`). The SDK copy is synced to this commit
(`npm/tsrs/UPSTREAM.json` and four files); no patch is affected. Two Go-recorded test inputs follow the new parse:
`test_jsdoc_augments_heritage` (the `tsrs_parser` mirror of Go's `TestJSDocAugmentsHeritage`) reads the tag's type
arguments with the generic accessor, as Go's test does, and the `tsrs_api_codec` goldens are re-recorded with Go's
`tsc` and the SDK client built at this commit (`oracle.mjs`, `goprobe.sh`, Linux dev box): the server and client
encodings of `jsdoc_tags.js` and Go's re-encoding of the client one change, the manifest records the new commit, Go
version and executable, and the other goldens and `get_index.txt` are unchanged. `crates/tsrs_api_codec/README.md`
still names the old golden commit `1b86397ef` (README edits wait for a maintainer). No deviation from Go. The
published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: both new fixtures pass every baseline they have in Go history
and with `--fast`; with the previous parser and checker `jsdocImplementsTagMissingTypeArguments` fails its errors
baseline (TS8026 for TS2314), and without the new heritage guard `jsdocHeritageBuiltinNames` fails it (TS8023 and
TS2422). The 293 fixture variants matching JSDoc and the 46 fixtures that use `@augments`, `@extends` or
`@implements` pass every baseline they have in both modes (282 passed and 11 skipped in errors and `.js`, 278 passed
in `.types` and `.symbols`). The two JSDoc heritage regression fixtures print what Go prints at this commit, in both
modes. The `tsrs_ast` (36), `tsrs_parser` (12), `tsrs_checker` (25), `tsrs_ls` (83) and `tsrs_api_codec` (18, whose
encoder golden test fails before the re-recording) integration tests, warnings-denied Clippy on the touched crates,
`tools/gen-check.sh` (8 generators up to date) and `sync-upstream.mjs --check` (205 files) pass. Through
`tools/go-fourslash/run.mjs` the 846 groups matching JSDoc, implements, augments, extends, hover and quick info give
740 passed, none failed and 106 skipped. Upstream's Node API suites at this commit (`run-upstream.mjs --suite all
--source-commit`, no trace) pass 1,043 of 1,046 tests with 3 todo on both the source-built Go oracle and a dev build of
tsrs. The gate should gain the two new fixtures in every pass list they have in both histories and lose nothing.
Gate: `g165-0f7a53788`, or the next gated entry's; results in the batch 6 gate table at the end of this file.

### 166. `e1ae04d264` — Revert "Align object binding defaults with arrays"

Upstream `e1ae04d264bf5256cc4818a7d2aae123693e8f7f` (#65556) reverts an earlier change to `padObjectLiteralType`
(`checker/checker.go`), which builds the type of an object binding pattern's default (`({ required, optional = false }
= {}) => ...`) by adding the pattern's names that the default's type lacks as optional properties. The reverted
change padded every element but a rest element and resolved each added property's type with errors reported, as
`padTupleType` does for array patterns; after the revert only elements with an initializer are padded and their types
are resolved without reporting errors. So `required` above no longer gets an implicit-any error of its own (TS7031)
but the property-does-not-exist error TS2339 on the default's type `{ optional?: boolean | undefined; }`, and
`wrap(({ cancelable } = {}) => {})` (`inferredRestTypeFixedOnce`) has no error again. Upstream deletes that fixture's
errors baseline and extends `objectBindingPatternDefaultMissingElements` with contextually typed and nested defaults,
JSDoc-typed functions and an unchecked JS file, recording the reverted behavior.

The reverted change predates this catch-up and upstream's grafted history in `ts-ref` (which starts at `b85298b6a`):
tsrs ported `padObjectLiteralType` with it when the checker was first ported, so there is no separate tsrs commit,
notes entry, fixture or test of it to revert. tsrs reverts the same code in `pad_object_literal_type`
(`crates/tsrs_checker/src/checker_08.rs`): only elements with an initializer whose name the type lacks are padded, and
`get_type_from_binding_element` is called with `reportErrors` false. The result matches Go's function after the revert.
No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: `objectBindingPatternDefaultMissingElements` and
`inferredRestTypeFixedOnce` pass every baseline they have in Go history and with `--fast`; with the previous checker
both fail their errors baselines (the TS7031 errors above) and `objectBindingPatternDefaultMissingElements` its
`.types`. The 2,219 fixture variants matching binding, destructuring, default, initializer, optional, contextual,
parameter, tuple and rest (case-insensitive) give 1,981 passed and 238 skipped in errors, 1,870 passed in `.types` and
`.symbols` and 1,972 passed in `.js`, with no failure, crash or timeout, the same in both modes. The `tsrs_checker`
integration tests (25), warnings-denied Clippy on `tsrs_checker` and the 98 regression fixture checks
(`tools/regressions.sh`) pass. Both fixtures passed their old baselines before and pass the new ones now, so the gate
should show no pass-list change in either history. Gate: `g166-e1ae04d26`, or the next gated entry's; results in the
batch 6 gate table at the end of this file.

### 167. `e086ad3b82` — Preserve short-circuiting in downlevel private logical assignments

Upstream `e086ad3b8205668290a81baed890c536047003db` (#65335) fixes the class fields transform's lowering of a logical
or nullish assignment to a private name (`this.#a ||= rhs()`, `&&=`, `??=`) for targets without private names. It
was lowered like other compound assignments, `__classPrivateFieldSet(this, _a, __classPrivateFieldGet(this, _a) ||
rhs())`, which always calls the setter (and the getter-only accessor's missing setter). Now
`createPrivateIdentifierAssignment` (`transformers/estransforms/classfields.go`) emits `__classPrivateFieldGet(this,
_a) || __classPrivateFieldSet(this, _a, rhs())`: it copies the receiver once (a temporary for a non-simple receiver),
reads through the initializing expression, and calls itself with a clone of the receiver and a plain `=` for the
right operand, with a new `suppressReceiverComments` parameter that puts `EFNoComments` on that second receiver so a
receiver comment is printed once. The other three callers pass false. Upstream adds the compiler fixture
`privateAccessorLogicalAssignment` (fields, accessors, static members, computed receivers and comments, at ES2015,
ES2020, ES2021 and ES2022) and updates the `nullishCoalescingAssignmentVsPrivateFieldsJsEmit1` emit baseline.

tsrs follows in `create_private_identifier_assignment` (`crates/tsrs_transformers/src/estransforms/classfields_1.rs`)
and its three callers (the prefix/postfix unary and binary expression visitors there and the destructuring target
wrapper in `classfields_2.rs`), with the same evaluation order. No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the four `privateAccessorLogicalAssignment` variants and
`nullishCoalescingAssignmentVsPrivateFieldsJsEmit1` pass their errors and `.js` baselines (the fixture has
`@noTypesAndSymbols`) in Go history and with `--fast`; with the previous transformer the ES2015, ES2020 and ES2021
variants and the nullish fixture fail their `.js` baselines (the setter call wraps the logical expression). The 856
fixture variants matching private, class field, logical assignment, nullish coalescing assignment, accessor,
`useDefineForClassFields` and static class members (case-insensitive) give 726 passed in errors, 644 in `.types` and
`.symbols`, 725 in `.js` and 2 in the source map baselines, with no failure, crash or timeout, the same in both modes.
The `tsrs_transformers` integration tests (3), warnings-denied Clippy on `tsrs_transformers` and the 98 regression
fixture checks pass. The gate should gain the four new `privateAccessorLogicalAssignment` variants in the errors and
`.js` pass lists of both histories and lose nothing (the nullish fixture passed its old baseline and passes the new
one). Gate: `g167-e086ad3b8`, or the next gated entry's; results in the batch 6 gate table at the end of this file.

### 168. `19b6a60f69` — Avoid closure and slice allocations in core helpers and type filtering

Upstream `19b6a60f69ff0c5f853fd8e4530b61edb3d4aa93` (#65041) is a speed change in the Go checker and core helpers with
no change in output. `core.Filter` and `core.FilterIndex` (`core/core.go`), once they meet the first rejected element,
look ahead to the next kept one and size the result to an upper bound up front (nothing is allocated when nothing is
kept), and `core.Deduplicate` sizes its result to the input length less one. In the checker, `filterType`
(`checker/checker.go`) returns the union unchanged as soon as no constituent is rejected (`slices.IndexFunc`) instead
of building a filtered list and comparing it, and builds the filtered constituent and origin lists in borrowed
temporary type sets; `removeType` handles a two-member union by identity before its binary search, returning the other
member, or the union itself when the target is neither; `containsMissingType` becomes a method instead of a closure
field; and the `relateVariances` closure of `structuredTypeRelatedToWorker` (`checker/relater.go`) becomes a
`Relater` method that takes the captured `reportErrors`, `saveErrorState`, `varianceCheckFailed` and
`originalErrorChain` as parameters and no longer writes the worker's `result`. No test, fixture or baseline changes.

tsrs follows where the mechanics carry over: `tsrs_core::filter` (`crates/tsrs_core/src/core.rs`) looks ahead and
reserves the same upper bound, with Go's comment, calling the predicate on the same elements in the same order;
`deduplicate` reserves the input length less one; `filter_type` (`crates/tsrs_checker/src/checker_13.rs`) returns
early from the position of the first rejected constituent and then copies the prefix and filters the rest, so the
predicate runs on each constituent once in order as before; and `remove_type` takes Go's two-member shortcut before
its binary search, so like Go it no longer calls `compare_types` for those unions. tsrs has no pool of temporary type
sets (entry 88 of `notes/typescript-623-ports.md` measured one and did not keep it), so the filtered lists stay in the
`SmallVec` scratch storage `filter_type` already used, which `get_union_type_from_sorted_list` copies when it
publishes a new type, as Go's does. `relate_variances` (`crates/tsrs_checker/src/relater_2.rs`) was already a method
taking the captured variables as `&mut` parameters, since Rust closures cannot borrow the relater and the checker
that way; it now takes Go's parameter order and comment and keeps its result local like Go, and the worker's `result`
is declared without the initial value it no longer needs (Go's zero value is never read). Not applicable: tsrs has no
`FilterIndex` (Go has no caller outside `core`), and `contains_missing_type` was already a method (a Rust closure
needs no allocation either way). Types are created in the same order, so no output or counter changes. No deviation
from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the 2,725 fixture variants matching narrowing, unions,
variance, type guards, control flow, discriminants, optional and nullish types, generics, tuples, mapped and
conditional types, inference, assignability, intersections, `keyof`, spread and destructuring (case-insensitive) give
2,608 passed in errors, 2,545 in `.types` and `.symbols` and 2,603 in `.js`, the same in Go history and with `--fast`,
and every pass, fail, skip and timeout list is byte-identical to that of the runner built without this change. The one
timeout, `crossProductUnionIntersectionRepeatedPropDeclarationsNoOOM1`, is the debug runner's speed (it passes every
baseline in both modes with a 200 s limit). On two real projects (vite's `packages/vite` and vitest's
`packages/vitest`) the diagnostics and the Symbols, Types and Instantiations counts are identical before and after
with `--singleThreaded` and with the default four checkers; with `--fast` they vary between runs of the same binary
(work stealing), before and after alike. The `tsrs_core` (163) and `tsrs_checker` (25) integration tests,
warnings-denied Clippy on both crates, the source lint and rustfmt pass. With no output change, the gate should show
no pass-list change. Gate: `g168-19b6a60f6`, or the next gated entry's; results in the batch 6 gate table at the end of
this file.

### 169. `62b4f963d1` — Return a missing identifier from parseDecoratedExpression when no class follows

Upstream `62b4f963d1003e52d6f073f5579a53791f495a46` (#65496) changes how the parser recovers from a decorator in an
expression that is not followed by `class` (`x = @dec 1`, `for await (@d of y)`, `({...@d} = {})`, `@dec () => {}`).
`parseDecoratedExpression` (`parser/parser.go`) still reports TS1109 "Expression expected." but now returns a missing
identifier instead of a `MissingDeclaration` node holding the decorators, so no declaration node ends up where an
expression, assignment target or for-of initializer is expected. `MissingDeclaration` therefore leaves the expression
kinds: `isLeftHandSideExpressionKind` (`ast/utilities.go`), `GetOperatorPrecedence` (`ast/precedence.go`) and the
printer's `emitExpression` (`printer/printer.go`) drop it, and the AST schema's `ForInitializer` alias no longer lists
it. In `decoratorOnArrowFunction` the arrow function after `@dec` is now parsed as one (TS7006 for its missing
parameter instead of TS1005, and emit keeps the arrow function), and `decoratorOnFunctionExpression` no longer
resolves `dec`. The SDK's generated AST types and `isLeftHandSideExpressionKind` (`is.ts`) follow. Upstream adds the
compiler fixture `decoratorMissingClassExpression` (the three cases above in separate files).

tsrs follows in `parse_decorated_expression` (`crates/tsrs_parser/src/parser_3.rs`, which now returns
`create_missing_identifier()`), `is_left_hand_side_expression_kind` (`crates/tsrs_ast/src/utilities_1.rs`),
`get_operator_precedence` (`precedence.rs`) and `emit_expression` (`crates/tsrs_printer/src/printer_2.rs`, whose
`MissingDeclaration` arm goes, so the kind now reaches the "unexpected Expression" panic as in Go). Statement-level
`MissingDeclaration` (the parser's declaration recovery, the checker, the declaration transformer and statement
printing) is unchanged, as in Go. The AST generator and codec generator produce the same output (tsrs does not
generate the alias types), and the SDK copy is synced to this commit (`npm/tsrs/UPSTREAM.json` and two files); no patch
is affected. No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: `decoratorMissingClassExpression`, `decoratorOnArrowFunction`
and `decoratorOnFunctionExpression` pass every baseline they have in Go history and with `--fast`; with the previous
parser and printer the first two fail their errors baselines, all three their `.types`, the last two their `.symbols`
and `decoratorOnArrowFunction` its `.js`, in both modes. The 894 fixture variants matching decorators, missing nodes,
`for await`, object rest and parser recovery (case-insensitive) give 629 passed in errors, 348 in `.types` and
`.symbols` and 628 in `.js`, with no failure, crash or timeout, the same in both modes. Through
`tools/go-fourslash/run.mjs` the 141 groups matching decorators, missing nodes, `for await`, parser recovery and
syntactic classification give 135 passed, none failed and 6 skipped. Upstream's Node API suites at this commit
(`run-upstream.mjs --suite all --source-commit`, no trace) pass 1,043 of 1,046 tests with 3 todo on both the
source-built Go oracle and a dev build of tsrs. The `tsrs_ast` (36), `tsrs_parser` (12) and `tsrs_printer` (18)
integration tests, warnings-denied Clippy on those crates, `tools/gen-check.sh` (8 generators up to date),
`sync-upstream.mjs --check` (205 files), the source lint and rustfmt pass. The gate should gain
`decoratorMissingClassExpression` in every pass list it has and `decoratorOnArrowFunction` and
`decoratorOnFunctionExpression` in the lists where their baselines changed, in both histories, and lose nothing.
Gate: `g169-62b4f963d`, or the next gated entry's; results in the batch 6 gate table at the end of this file.

### 170. `838ee5de25` — Bound printing of deferred array and tuple references by their node

Upstream `838ee5de25cbbf2e2a5028f322b78e32688fc119` (#65544) fixes unbounded type printing of recursive types that
expand through arrays or tuples. `visitAndTransformType` (`checker/nodebuilderimpl.go`) picks the identity it uses to
bound nesting; arrays and tuples got none, so that finite nesting such as `number[][][]` is not cut off by the shared
`Array` symbol or tuple target, but that also exempted deferred array and tuple references, through which a recursive
type like `type G<T> = T extends unknown ? (T | G<[T]>)[] : never` nests without end. The switch now tests a
deferred type reference (keyed by its node) and a conditional type (keyed by its root's node) before the array and
tuple case, so such references are bounded by their node like other deferred references, and finite array nesting
keeps no identity. Upstream extends the compiler fixture `recursiveContainerDeclarationSerialization` with that type
(`expanding.ts`, under `@noErrorTruncation`): its declaration emit reports TS7056, and the TS2322 message prints a
bounded type.

tsrs follows in `visit_and_transform_type` (`crates/tsrs_checker/src/nodebuilderimpl_2.rs`), with the same order and
Go's comments. Before the change tsrs recursed on the new case until its stack overflowed. No
deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: `recursiveContainerDeclarationSerialization` passes its
errors, `.types`, `.symbols` and `.js` baselines in Go history and with `--fast`, and crashes with a stack overflow
with the previous node builder in both modes. The 1,355 fixture variants matching declaration emit, recursive,
cyclic and circular types, tuples, arrays, truncation, deferred types, `declFile` and isolated declarations
(case-insensitive) give 1,248 passed in errors and `.js` and 1,213 in `.types` and `.symbols`, with no failure or
crash, the same in both modes; the one timeout, `hugeDeclarationOutputGetsTruncatedWithError`, is the debug runner's
speed (it passes every baseline in both modes with a 300 s limit). Through `tools/go-fourslash/run.mjs` the 659 groups
matching quick info, hover, recursive, circular, tuple, inlay hint and signature help tests give 575 passed, none
failed and 84 skipped. The `tsrs_checker` integration tests (25) and warnings-denied Clippy on `tsrs_checker` pass. The
gate should gain `recursiveContainerDeclarationSerialization` in every pass list of both histories and lose nothing.
Gate: `g170-838ee5de2`, or the next gated entry's; results in the batch 6 gate table at the end of this file.

### 171. `f4164425c9` — Assert checker errors cannot use the Message diagnostic category

Upstream `f4164425c93ad1a5c5c600c471d57e3ef6a84d32` (#65318) adds an assertion to the checker's `addDiagnostic`
(`checker/checker.go`), which every checker error goes through: `debug.Assert(diagnostic.Category() !=
diagnostics.CategoryMessage, "Cannot report a Message-category diagnostic as an error.")`, so a diagnostic built from a
Message-category message (meant only as text inside other diagnostics) can no longer be reported as an error.
Suggestion diagnostics go through `addSuggestionDiagnostic` and are not checked. No test, fixture or baseline changes.

tsrs follows in `add_diagnostic` (`crates/tsrs_checker/src/checker_07.rs`) with `assert!` and Go's message, which is
how the checker ports `debug.Assert` (`docs/PORTING.md`, "Control flow"); like Go's, it is checked in every build. No
deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the 5,982 fixture variants matching assignment,
elaboration, overloads, JSX, implicit any, strict mode, diagnostics, errors, unused and deprecated code, suggestions,
excess properties, missing members, unreachable code, overrides, abstract members, decorators, modules, imports and
exports (case-insensitive) give 5,110 passed in errors and 871 skipped, with no failure or crash (so no checker error
is built from a Message-category message there), the same in Go history and with `--fast`; the one timeout in both
modes, `templateLiteralTypeExcessiveLength`, is the debug runner's speed. The 98 regression fixture checks
(`tools/regressions.sh`), the `tsrs_checker` integration tests (25) and warnings-denied Clippy on `tsrs_checker` pass.
No upstream fixture or baseline changes, so the gate should show no pass-list change and no new crash. Gate:
`g171-f4164425c`, or the next gated entry's; results in the batch 6 gate table at the end of this file.

### 172. `8c0e7e0a7d` — Fix crash in path completions for URLs with a query or fragment

Upstream `8c0e7e0a7d0b9fce100c0d1d9890fff1820910e6` (#65342) stops path completions from crashing inside a module
specifier such as `"https://example.com/a?b/c"`: resolving the typed text as a directory asserted that the result was
not a URL with a query or fragment. The new `RootedDirectoryPath.TryResolveDirectory` (`tspath/rooted_path.go`)
returns false where `ResolveDirectory` would panic, and `getCompletionEntriesForDirectoryFragment`
(`ls/string_completions.go`) returns the completions gathered so far when it does. Upstream adds
`TestTryResolveDirectoryRejectsURLQueryOrFragment` and the Fourslash test
`TestCompletionForStringLiteralUrlQueryOrFragmentNoCrash`.

tsrs adds `tspath::try_resolve_directory` (`crates/tsrs_core/src/tspath/rooted_path.rs`; the resolution itself is
`resolve_file`, which stands for Go's `ResolveDirectory`) and uses it in `crates/tsrs_ls/src/string_completions.rs`.
tsrs's own path functions do not port Go's assertions, but the request still failed: the Fourslash test's Go file
system rejected `directoryExists` for `https://example.com/a?b`. The Go unit test is mirrored in
`tests/integration/tspath/typed_paths_test.rs`. No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the mirrored test and the other 36 `tspath` tests pass;
warnings-denied Clippy on `tsrs_core` and `tsrs_ls` passes. With the pin moved to this commit in the box's copy only,
the new Fourslash test passes (it fails without the change, with the error above), and the 101 runnable tests
matching `TestCompletionForStringLiteral`, `TestPathCompletions` and `TestCompletionsPaths` pass. The gate should show
one more Fourslash pass and one more workspace test. Gate: `g172-8c0e7e0a7`, or the next gated entry's; results in
the batch 6 gate table at the end of this file.

### 173. `551bdf887d` — Report TS1003 for JSX tag and attribute names starting with `#`

Upstream `551bdf887dd2fa5450eda5c4d6d7465e7788dbd5` (#65431) makes a JSX tag or attribute name that starts with `#`
(`<#a></#a>`, `<div #b />`, `<a:#f />`, `<div j:#k />`) a syntax error, TS1003 "Identifier expected.".
`ScanJsxIdentifier` (`scanner/scanner.go`) no longer extends a private identifier token into a JSX name, and the
new `parseJsxIdentifierName` (`parser/parser.go`), used by `parseJsxTagName` and `parseJsxAttributeName` for both
halves of a namespaced name, reports TS1003 at a private identifier, skips it and returns a missing identifier, as
`parseRightSideOfDot` already did for `<a.#g />`. Upstream adds the compiler fixture `jsxNamesStartingWithHash`
(`@jsx: preserve,react`).

tsrs follows in `scan_jsx_identifier` (`crates/tsrs_scanner/src/scanner.rs`), which the formatter's scanner also
calls, and the new `parse_jsx_identifier_name` with its two callers (`crates/tsrs_parser/src/parser_3.rs`), with Go's
comments. No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: both `jsxNamesStartingWithHash` variants pass their errors,
`.types`, `.symbols` and `.js` baselines in Go history and with `--fast`, and fail all four with the previous scanner
and parser in both modes. The 603 fixture variants matching JSX, TSX, private names and identifiers, hashbangs and
namespaced names (case-insensitive) give 581 passed in errors and `.js` and 567 in `.types` and `.symbols`, with no
failure, crash or timeout, the same in both modes. Through `tools/go-fourslash/run.mjs` the 452 groups matching JSX,
TSX, formatting, classification and private names give 438 passed, none failed and 14 skipped. The `tsrs_scanner` (12)
and `tsrs_parser` (12) integration tests and warnings-denied Clippy on both crates pass. The gate should gain both
`jsxNamesStartingWithHash` variants in every pass list of both histories and lose nothing. Gate: `g173-551bdf887`, or
the next gated entry's; results in the batch 6 gate table at the end of this file.

### 174. `01f4108270` — Disallow `timeZone` option in `Temporal.ZonedDateTime.prototype.toLocaleString`

Upstream `01f410827027608195568488a30b72f66550954b` (#65434) declares `Temporal.ZonedDateTime.toLocaleString` in
`lib.esnext.temporal.d.ts` with a new options interface, `ZonedDateTimeToLocaleStringOptions`, which extends
`Omit<Intl.DateTimeFormatOptions, "timeZone">`, since a zoned date-time always formats in its own time zone. Passing
`{ timeZone: ... }` in an object literal now reports TS2353 ("Object literal may only specify known properties, and
'timeZone' does not exist in type 'Omit<DateTimeFormatOptions, "timeZone">'."); other Temporal types keep accepting the
option. The `temporal` compiler fixture gains that error and the new type in its `.types` baseline, and upstream adds
the compiler fixture `temporalZonedDateTimeToLocaleStringTimeZone`.

tsrs regenerates its bundled libs with `tools/gen-libs/gen.mjs`, which copies the changed file into
`crates/tsrs_vfs/libs/`; the generated registry (`libs_generated.rs`, `embed_generated.rs`) is unchanged after
rustfmt. No Rust code changes; no deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: `temporal` and `temporalZonedDateTimeToLocaleStringTimeZone`
pass their errors, `.types`, `.symbols` and `.js` baselines in Go history and with `--fast`, and both fail their errors
and `.types` baselines with the previous lib in both modes. The 446 fixture variants matching Temporal, `Intl`,
`toLocaleString`, `esnext`, `DateTimeFormat`, `doYouNeedToChangeYourTargetLibrary` and `Omit` (case-insensitive) give
375 passed in errors, 208 in `.types` and `.symbols` and 374 in `.js`, with no failure, crash or timeout, the same in
both modes. `tools/gen-check.sh` reports the generated code up to date (8 generators), and the `tsrs_vfs` tests (96)
pass. The gate should gain `temporalZonedDateTimeToLocaleStringTimeZone` in every pass list of both histories and
lose nothing (`temporal` passed its old baselines and passes the new ones). Gate: `g174-01f410827`, or the next gated
entry's; results in the batch 6 gate table at the end of this file.

### 175. `a2fcfdeb25` — Fixed a crash related to variadic tuple elements with intersections containing `InstantiableNonPrimitive`

Upstream `a2fcfdeb253830c8aee89d1d9e9a4c9979670f71` (#64239) fixes tuple normalization of a variadic element whose
type is an intersection with a generic member, such as `[0, ...(T & readonly unknown[])]` or `[0, ...(T & { tag?: 1
})]`. `TupleNormalizer.normalize` (`checker/checker.go`) kept a variadic element as it is only when the type itself was
instantiable or a generic mapped type, so such an intersection fell through to the case for everything else, which
makes it a rest element of its number index type, and `(T extends [...infer R] ? [...F<R>] : never) & boolean` (issue
#63040) crashed the checker. It now keeps the element when any member of a union or intersection is instantiable or
a generic mapped type, through the new helper `someContainedType` (the `some` counterpart of `everyContainedType`).
Upstream adds the compiler fixtures `variadicTupleSpreadIntersection` and `recursiveConditionalCrash5` (TS2589
instead of the crash).

tsrs follows in `TupleNormalizer::normalize` (`crates/tsrs_checker/src/checker_11.rs`) and adds `some_contained_type`
next to `every_contained_type` (`checker_13.rs`). The condition is tested at the same point and creates no type of its
own (`is_generic_mapped_type` was already called there), so other tuples are normalized as before. No deviation from
Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: both new fixtures pass their errors, `.types` and `.symbols`
baselines in Go history and with `--fast` (they have `@noEmit`); with the previous checker `recursiveConditionalCrash5`
crashes and `variadicTupleSpreadIntersection` fails its `.types` baseline in both modes. The 1,768 fixture variants
matching tuples, variadic and spread elements, rest, intersections, conditional, inferred, recursive, mapped and
generic types, instantiation and crashes (case-insensitive) give 1,720 passed in errors, 1,688 in `.types` and
`.symbols` and 1,718 in `.js`, with no failure or crash, the same in both modes, and their pass, fail, skip, crash and
timeout lists differ from those of the runner built at entry 174 only by these two fixtures; the one timeout,
`crossProductUnionIntersectionRepeatedPropDeclarationsNoOOM1`, is the debug runner's speed (entry 168). On two real
projects (vite's `packages/vite` and vitest's `packages/vitest`) the diagnostics and the Symbols, Types and
Instantiations counts are identical to entry 174's with `--singleThreaded` and with the default four checkers. The
`tsrs_checker` integration tests (25) and warnings-denied Clippy on `tsrs_checker` pass. The gate should gain both new
fixtures in every pass list they have in both histories and lose nothing. Gate: `g175-a2fcfdeb2`, or the next gated
entry's; results in the batch 6 gate table at the end of this file.

### 176. `665c1eb058` — Prevent LSP position-conversion panic after content mapper failure

Upstream `665c1eb058988c477cbadceee262539051251c33` (#65554) stops the language server from crashing when it converts
an editor position in a file whose content mapper failed. Such a file is an empty placeholder with no span map, but
its line map still describes the original text, so a line past the first started beyond the empty text and the
UTF-16 scan read out of range. `lineAndCharacterToPosition` (`ls/lsconv/converters.go`) now clamps the line's start
and end to the text's length. Upstream adds `TestConvertersFailedContentMapperPosition`, which converts a hover
position and an inlay-hint range in such a file and expects offset 0. No fixture or baseline changes.

tsrs follows in `line_and_character_to_position` (`crates/tsrs_ls/src/lsconv/converters.rs`), where the same request
panicked slicing the text. Go's ASCII branch keeps `max(start, …)`, which tsrs dropped earlier; with both ends clamped
the line end is never before its start, so it still makes no difference. The Go test is mirrored in
`tests/integration/lsconv/converters_test.rs`, and so is the older `TestConvertersSourceFileProjectionExpansion`,
which that file had left out because content mappers were out of scope when it was written; they are now ported. For
the two tests `from_lsp_position_for_source_file`, `from_lsp_range_intersecting_for_source_file` and the `script`
fields of `MappedPosition` and `MappedSpan` become public, as they are exported in Go. No deviation from Go. The
published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the two mirrored tests and the other 82 `tsrs_ls` integration
tests pass, and the new test panics without the change; warnings-denied Clippy on `tsrs_ls` and the source lint pass.
Only a file whose text is shorter than its line map (a failed mapper's placeholder) reaches the new clamps, so no
fixture or Fourslash result should change; the gate should show two more workspace tests. Gate: `g176-665c1eb05`, or
the next gated entry's; results in the batch 6 gate table at the end of this file.

### 177. `f52bfa70bd` — Revert "Report cyclic structures and truncation during declaration emit"

Upstream `f52bfa70bd6a9c2a299e83e59e5aaeadf116281c` (#65567) reverts `834e7862c` (#64461), so declaration emit of
self-referential inferred types writes `/*elided*/ any` again instead of failing. In `checker/nodebuilderimpl.go` the
helper `createCyclicStructurePlaceholder` is removed: the cycle guards for anonymous object types, instantiation
expression types, reverse mapped types and `visitAndTransformType`'s visited-type check go back to
`createElidedInformationPlaceholder` without an error, and only a union revisited in
`typeToTypeNodeOrCircularityElision` still reports TS5088 (unless anonymous identifiers are allowed). Exceeding the
symbol nesting limit in `visitAndTransformType` no longer sets `truncating`, so it no longer leads to TS7056 and the
rest of the type is printed (the TS2322 message in `recursiveContainerDeclarationSerialization`). 33 baselines change:
12 fixtures emit their `.d.ts` again instead of TS5088 or TS7056 (`declFileTypeofFunction`, `noImplicitThisBigThis`,
`varianceAnnotations`, ...), 4 `.types` baselines print more of a deep type, and the incremental scenario
`recursive-tagged-tuple-after-incremental-edits` records the full declaration signature again. Upstream also extends
`declarationEmitUnserializableTypes` with seven cases from the issues and projects the reverted change broke.

The reverted commit was ported as tsrs `892c21ce` (`notes/typescript-623-ports.md`, entry 4). tsrs reverts its checker
part in `crates/tsrs_checker/src/nodebuilderimpl_2.rs`: `create_cyclic_structure_placeholder` is removed, its six
callers write `create_elided_information_placeholder` again, `type_to_type_node_or_circularity_elision` reports the
error inline as before, and `visit_and_transform_type` no longer sets `truncating` at depth > 10 (it still restores the
reverse mapped origin's depth there, Go's deferred restore from a later commit). The port had no tsrs fixture or test;
its line in `docs/COMPATIBILITY.md`'s declaration emit row is removed, and the row no longer says recursive array and
tuple types report cyclic serialization errors. `892c21ce`'s file watcher repairs were tsrs-side fixes unrelated to
the upstream commit and stay. The result matches Go's functions after the revert. No deviation from Go. The published
pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit (before-state: the checker of entry 175, applied in the box's
copy): the 17 variants of the 15 fixtures whose baselines change pass every baseline in Go history and with `--fast`;
before, 13 fail their errors, 4 their `.types` and 12 their `.js` baselines in both modes. The 2,759 fixture variants
matching declarations, recursive, cyclic, circular, truncated, deferred and reverse mapped types, class expressions,
variance, `noImplicitThis`, `typeof` functions, CommonJS imports, inferred types and expandos (case-insensitive) give
2,324 passed in errors, 1,954 in `.types` and `.symbols` and 2,300 in `.js`, with no failure, crash or timeout, the
same in both modes, and differ from the before-state only by those fixtures. Go's `tsc/incremental` scenarios, dumped
from `ts-ref` and replayed by the tsctests harness, pass 47 of 48 (before: 46; the new pass is
`recursive-tagged-tuple-after-incremental-edits`, and `internal-symbolname-in-tsbuildInfo` fails in both). On the
catalog project mikro-orm (`tests`, `--noEmit`), Go built from `ts-ref` and tsrs give the same two diagnostics and exit
code 2 with `--singleThreaded` and with default checkers; the before-state adds nine TS5088 errors (the ones
`tasks/determinism/snapshots/mikro-orm.json` records from the old pin), and Symbols match Go while Types and
Instantiations are identical before and after. Through `tools/go-fourslash/run.mjs`, with the box copy's pin moved to
this commit, the 843 groups matching quick info, hover, inlay hints, signature help, recursive, circular, cyclic,
declaration, isolated declarations and type annotation tests give 739 passed, none failed and 104 skipped. The
`tsrs_checker` integration tests (25), warnings-denied Clippy on `tsrs_checker`, rustfmt and `tools/lint/source.mjs`
pass. Every changed fixture and the scenario passed their old baselines before and pass the new ones now, so the gate
should show no pass-list change in either history or in tsctests. Gate: `g177-f52bfa70b`, or the next gated entry's;
results in the batch 6 gate table at the end of this file.

### 178. `26d0ee81ab` — Add missing content-mapper LSP fallbacks

Upstream `26d0ee81abeed2c5b30d7bcd48da4272de4cb984` (#65557) widens the language server's answers for documents whose
content mapper has gone (the short window after the server unregisters a mapper's extensions and before the editor
stops asking about those files). Such a request fails with `ErrNoProjectForUnknownScriptKind`, and
`contentMapperFallbackResponse` (`lsp/server.go`) turned that into an empty answer only for diagnostics, hover,
signature help, definitions, references, highlights, completion and rename. It now also answers null for code
actions, semantic tokens (full and range), document symbols, folding and selection ranges, inlay hints, code lenses,
formatting (document, range and on type), linked editing, call hierarchy (prepare, incoming and outgoing) and prepare
rename, and echoes the item back for `completionItem/resolve`, for which it takes the request's params. Upstream
extends `TestSetContentMapperContributionsBeforeDidOpen` (`lsp/server_contentmapper_test.go`) with all these requests,
a stale completion item and a stale code lens, whose resolve still fails with `ContentModified`. No fixture or
baseline changes.

tsrs follows in `content_mapper_fallback_response` (`crates/tsrs_lsp/src/server.rs`), which now takes the request's
raw params like Go's `req.Params`; it returns `Option<Option<Value>>` for Go's `(any, bool)`, so a handled request with
no params would omit the result as in Go (the params decoder rejects such a request first). Six `Method` constants
the server now names become public: `tools/gen-lsproto/generate.mts` drops them from its list of narrowed names and
`lsp_generated.rs` is regenerated. tsrs's `server_contentmapper_test.rs` had ported only the registration checks of
the Go test, because it did not spawn a mapper; with the in-process test mappers of `tsrs_contentmappertest` (now a
dev-dependency of `tsrs_lsp`, which exports `COMPONENT_MAPPER` as Go exports `ComponentMapper`) it now ports the
whole test as of this commit: every registration Go expects, opening and hovering the mapped document, removing the
mapper from the config, the fallback answers and the unregistrations. Requests whose params structs have private
fields here are sent as the JSON Go's structs marshal to. Go echoes the resolve request's params as the raw json.Value
it read, so the client's numbers come back as written (`9007199254740993` stays exact, `1.0` stays `1.0`), where
re-encoding the parsed value would round or respell them: the language server's reader now keeps the literal of every
number in a message's params or result that is not a plain integer of at most 15 digits
(`lsproto::unmarshal_message` over `tsrs_core::json::unmarshal_with_lexemes`, by JSON pointer), and the writer puts
them back for the resolve echo (`ResponseMessage::result_lexemes`, `json::marshal_with_lexemes`). The ported test also
sends such a stale item as raw JSON through the wire protocol and checks the response text against Go's answer.
No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the ported test passes and fails without the server change
(code actions answer "no project for unknown script kind"); the other 75 `tsrs_lsp` tests, the `tsrs_lsproto` (42) and
`tsrs_contentmappertest` tests pass; warnings-denied Clippy on the three crates, the generator's name check, the
regenerated `lsp_generated.rs` and the source lint pass. The kept literals were added after review and checked on the
batch's last commit (`ts-ref` at `f5a247c0c`): the raw resolve request fails without them (the echo keeps no literal for
`opaque`, which would be written as `9007199254740992`) and passes with them, a new `tsrs_core` JSON test checks the
kept literals, their pointers and the re-encoding, and the `tsrs_lsp` (76), `tsrs_core` (165) and `tsrs_lsproto` (42)
tests, the 998 Go fourslash groups matching `Completion` (887 passed, 111 skipped, none failed), warnings-denied Clippy
on these crates and `tsrs_core`, and the source lint pass. No fixture or Fourslash test changes, so the gate should show
no pass-list change. Gate: `g178-26d0ee81a`, or the next gated entry's; results in the batch 6 gate table at the end of
this file.

### 179. `f47609967c` — Stop building invalid type syntax for hover and code fixes

Upstream `f47609967cf96ed56567299c4840e4dee6f75c17` (#65502) stops the node builder from putting expressions into type
trees. For hover text it used to build instantiated qualified names such as `C<string>.x` as property access
expressions with `ExpressionWithTypeArguments` inside type nodes, and to put a signature's type arguments into its
type parameter list (`WriteTypeArgumentsOfSignature`). Now the trees stay valid type syntax (qualified names, type
references, `typeof` with its type arguments on the type query), and the type arguments are recorded on the emit
context as display type arguments of the identifier or signature node (`EmitContext.SetDisplayTypeArguments`,
`printer/emitcontext.go`); the printer writes them after an identifier and in place of a signature's type parameters
(`emitDisplayTypeArguments`, `emitSignatureTypeArgumentsOrParameters`, `printer/printer.go`). The outermost
type-to-string operation clears them (`getNodeBuilder`'s release), `visitAndTransformType` skips its serialized-type
cache while a display flag is set, and `TypeToTypeNode` / `SignatureToSignatureDeclaration`, which return trees,
clear the two hover-only flags (`checker/printer.go`). `IsTypeNodeKind` (`ast/utilities.go`) no longer counts
`ExpressionWithTypeArguments`, and `GetTypeNodePrecedence` and the printer's type and entity name emitters drop their
pseudo-type cases; so the checker now sees an assignment inside a class's `extends` expression, and `class C extends
(x = 1, Base) {}` ends the narrowing of `x` in an earlier closure (new compiler fixture
`closureNarrowingAssignmentInClassExtends`, TS2339). In the language service, inlay hints drop their exception for
that kind, `getAncestorTypeNode` treats a heritage clause element as a type node itself, and the missing type
annotation fix builds `typeof N.Nested.values` as a qualified name through the new `printer.CreateEntityNameFromExpression`.
Quick info for a member of a local type in a generic function now shows its type argument (`(Anonymous
function)<Date>.Y<string>`, baseline `quickInfoLocalTypeInGenericFunctionCrash`); upstream adds the Go fourslash test
`TestCodeFixMissingTypeAnnotationOnQualifiedObjectSpread`, extends `TestQuickInfoForGenericPrototypeMember`, and drops
`ExpressionWithTypeArguments` from the SDK's `isTypeNodeKind` and its API tests.

tsrs follows in `is_type_node_kind` (`crates/tsrs_ast/src/utilities_1.rs`) and `get_type_node_precedence`
(`precedence.rs`); in `crates/tsrs_printer/src/emitcontext.rs` (the `display` table, `set_original_ex` copying it,
`display_type_arguments`, `set_display_type_arguments`, `clear_display_type_arguments`; tsrs's own `reset` also frees
it), `factory_2.rs` (`create_entity_name_from_expression`, a free function over `tsrs_ast::NodeFactory` like Go's) and
`printer_1.rs`; in the checker's `get_node_builder` (`nodebuilder.rs`), `append_reference_to_type` with the new
`get_last_identifier` (its expression helpers removed), `symbol_to_type_node`, `create_access_from_symbol_chain` and
`create_expression_from_symbol_chain` (`nodebuilderimpl_1.rs`), `signature_to_signature_declaration_helper`,
`visit_and_transform_type`, `set_display_type_arguments_if_any` and `reference_type_arguments` replacing
`create_access_expression` and `create_expression_with_type_arguments` (`nodebuilderimpl_2.rs`), `DISPLAY_FLAGS`
(`nodebuilder_types.rs`) and `HOVER_ONLY_NODE_BUILDER_FLAGS` with the two entry points (`printer.rs`); and in
`crates/tsrs_ls` (`inlay_hints.rs`, `get_ancestor_type_node` in `utilities.rs`, `codeactions_fixmissingtypeannotation.rs`).
The SDK copy is synced with `sync-upstream.mjs` (no tsrs patch touched). No deviation from Go. The published pin is
unchanged.

Validation, on the dev box with `ts-ref` at this commit (before-state: entry 177's crates, applied in the box's copy):
`closureNarrowingAssignmentInClassExtends` passes its errors, `.types` and `.symbols` baselines (it has `@noEmit`) in
Go history and with `--fast`, and fails all three before in both modes. The 5,298 fixture variants matching classes,
`extends`, heritage clauses, `implements`, mixins, narrowing, closures, assignments, `typeof`, instantiation,
qualified names, namespaces, signatures, overloads, JSDoc, declarations, quick info and type queries
(case-insensitive) give 4,700 passed in errors, 4,286 in `.types` and `.symbols` and 4,673 in `.js`, with no failure,
crash or timeout, the same in both modes, and differ from the before-state only by the new fixture. Through
`tools/go-fourslash/run.mjs`, with the box copy's pin moved to this commit, the 2,186 groups matching quick info,
hover, signature help, inlay hints, code fixes, completions, type annotations, generics, prototypes, instantiation,
qualified names, isolated declarations, `typeof`, heritage, `extends` and `implements` give 1,907 passed, 1 failed
and 278 skipped; the failure, `TestCompletionForStringLiteralUrlQueryOrFragmentNoCrash`, is entry 172's test, which
the side lane ports. `TestQuickInfoLocalTypeInGenericFunctionCrash` fails before (it prints `.Y`) and passes now; the
extended `TestQuickInfoForGenericPrototypeMember` and both missing type annotation fix tests pass before and after.
Upstream's Node API suites at this commit (`run-upstream.mjs --suite all --source-commit`, no trace) pass 1,043 of
1,046 tests with 3 todo on both the source-built Go oracle and a dev build of tsrs. On mikro-orm (`tests`), vite
(`packages/vite`) and vitest (`packages/vitest`) the diagnostics and exit codes are identical to Go built at this
commit with `--singleThreaded` and default checkers, and Symbols, Types and Instantiations are identical before and
after. The `tsrs_ast` (36), `tsrs_printer` (18), `tsrs_checker` (25) and `tsrs_ls` (83) integration tests,
warnings-denied Clippy on those crates, `tools/gen-check.sh` (8 generators up to date), `sync-upstream.mjs --check`
(205 files), the source lint and rustfmt pass. The gate should gain `closureNarrowingAssignmentInClassExtends` in
the errors, `.types` and `.symbols` lists of both histories and `TestCodeFixMissingTypeAnnotationOnQualifiedObjectSpread`
in Fourslash, and lose nothing; Node API unchanged. Gate: `g179-f47609967`, or the next gated entry's; results in the
batch 6 gate table at the end of this file.

### 180. `6e2fde4a73` — Fix kqueue file watcher test failing on macOS

Upstream `6e2fde4a73aab0120608c2bf61922df76dff8b70` (#65569) fixes `TestKqueueReplacementWatchBeforeParentDispatch`
(`fswatch/kqueue_test.go`, added by entry 153) on macOS. The test pauses the kernel's events for two watched
directories with `EV_DISABLE` and resumes one with `EV_ENABLE`; on macOS those calls also set the watch's event mask,
so passing no flags left the directories watching for nothing. The test now passes the backend's full mask, which
`kqueue.go` names `kqueueVnodeFflags` and `openEntryLocked` now uses. The watcher's behavior is unchanged. No fixture or
baseline changes.

tsrs follows in `crates/tsrs_fswatch/src/kqueue.rs`: its private `VNODE_FFLAGS` becomes `KQUEUE_VNODE_FFLAGS`, at
Go's place after `new_kqueue_identity` with Go's comment, and public, since the mirrored test in
`tests/integration/kqueue_test.rs` (outside the crate, where Go's is in the package) sets it on both changes as Go's
does now. No deviation from Go. The published pin is unchanged.

Validation, on the Linux dev box with `ts-ref` at this commit: the `tsrs_fswatch` tests pass (42; inotify, since the
kqueue module and its tests are built only for macOS and the BSDs); warnings-denied Clippy with `--all-targets` passes
on `tsrs_fswatch` for Linux and for `aarch64-apple-darwin`, so the kqueue backend and the changed test compile and
lint clean on macOS; the source lint passes. The changed test was not run (no macOS machine), and a FreeBSD check
stops earlier, in `tsrs_core` (`libc::MAP_NORESERVE` is missing there), as before this change. No fixture, scenario
or Fourslash test changes, so the gate should show no pass-list change. Gate: `g180-6e2fde4a7`, or the next gated
entry's; results in the batch 6 gate table at the end of this file.

### 181. `fb1d462f2e` — Preserve synthesized node ranges across API serialization

Upstream `fb1d462f2e27281217ab2c24fcadeb9c69ed0060` (#64903) keeps the -1 positions of synthesized nodes when the
JavaScript client sends a tree to the server, so the server no longer prints source comments on them: the client's
`encodeNode` (`packages/typescript/src/api/node/encoder.ts`) writes a node's or list's position as it is instead of
clamping negatives to 0, `RemoteNodeList` reads list positions as signed (`getInt32`; generated by
`tools/scripts/tsc/generate-encoder.ts`), and the Go decoder (`api/encoder/decoder.go`) reads them as `int32`, so
0xFFFFFFFF decodes to -1 rather than 4294967295. Upstream adds the Go test `TestDecodeSourceFile_SynthesizedRanges`,
a client encoder test, and a sync and async API test where `printNode`/`printFile` of a file with a statement added
in front no longer gives that statement the file's leading comment.

tsrs's decoder already read 0xFFFFFFFF (and its 0xFFFFFFFE trailing-comma marker) as a synthesized position;
`decode_text_pos` (`crates/tsrs_api_codec/src/decoder.rs`) now treats every value with the sign bit set as
synthesized, as Go's `int32` reading does. Go's encoder writes a source file's own string offsets as `uint32(pos)`,
which for a synthesized file decoded from a client encoding is 0xFFFFFFFF; tsrs's `StringTable::add`
(`stringtable.rs`) expected source positions there and panicked, so it now writes 0xFFFFFFFF for a synthesized
position too. Go's test is mirrored as `decode_synthesized_ranges` (`tests/integration/decoder.rs`). The SDK copy is
synced with `sync-upstream.mjs` (no tsrs patch touched); tsrs's own codec generator (`gen/gen-codec.ts`) ports only
the Rust side of `generate-encoder.ts`, which this commit does not change. The `tsrs_api_codec` goldens are
re-recorded with Go's `tsc` and the SDK client built at this commit (`oracle.mjs`, `goprobe.sh`, Linux dev box): the
client encodings of the six synthesized and mixed print inputs and of `jsdoc_tags.js` (one identifier there has -1
positions) and Go's re-encodings of them change, Go's `printNode` output for the two mixed inputs no longer
has the file's reference comments on synthesized nodes, the manifest records the new commit and executable, and the
server encodings and `get_index.txt` are unchanged. One difference from Go remains, found in review and left as is: Go
keeps the decoded int32, so a client position of -3 is re-encoded as 0xFFFFFFFD, while tsrs's AST has one synthesized
position (`TextPos::Synthetic`), so every negative position is re-encoded as 0xFFFFFFFF. Keeping other negative values
would change the position type every node uses, or need a side table from the decoder to the encoder; no server request
re-encodes a decoded client tree (`printNode` and the formatting request print it), and Go's printer treats every
negative position as synthesized (`ast.PositionIsSynthesized`): a Go probe at `f5a247c0c` printed a file whose node
positions were all -1, -3 or -8 to the same text, with and without the source file, while its re-encoding kept -3 and
-8. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit (before-state: entry 179's crates, applied in the box's copy):
the `tsrs_api_codec` integration tests pass (19, one benchmark ignored), including the print parity test against Go's
new `printNode` outputs; before, `decode_reencode_matches_pinned_go` panics in the string table on the re-recorded
synthesized source files, while `decode_synthesized_ranges` passes in both states. Upstream's Node API suites at this
commit (`run-upstream.mjs --suite all --source-commit`, no trace) pass 1,045 of 1,048 tests with 3 todo on both the
source-built Go oracle and a dev build of tsrs, including the two new API tests. The `tsrs_api` integration tests
(157), warnings-denied Clippy on `tsrs_api_codec`, `tools/gen-check.sh` (8 generators up to date),
`sync-upstream.mjs --check` (205 files) and rustfmt pass. No compiler fixture or baseline changes, so the gate should
show no conformance pass-list change, and with `--node-api` the two new tests passing on both binaries. Gate:
`g181-fb1d462f2`, or the next gated entry's; results in the batch 6 gate table at the end of this file.

### 182. `9c4ad5cbc5` — Update types for SourceFile.jsDoc and JSDocTypeDefTag.typeExpression

Upstream `9c4ad5cbc5a24f3e8893c6e395ac8981c1154c16` (#65572) tightens two types of the JavaScript API: a node's
`jsDoc` is `readonly JSDoc[]` instead of `readonly Node[]` (`packages/typescript/src/ast/ast.ts`, and the remote node's
getter, which now picks its children with `isJSDoc`), and `JSDocTypedefTag.typeExpression` is `JSDocTypeExpression |
JSDocTypeLiteral` instead of `Node`, recorded in `tools/scripts/tsc/ast.json` with the type guard
`isJSDocTypeExpressionOrJSDocTypeLiteral`, from which the SDK's AST, factory and visitor are regenerated. No Go code
changes; upstream adds an API test that a `@typedef` with a type, an `@typedef {Object}` with properties and one
without a type give a `JSDocTypeExpression`, a `JSDocTypeLiteral` and no type expression.

The SDK copy is synced with `sync-upstream.mjs` (no tsrs patch touched). tsrs's own generators that read `ast.json`
(`tools/gen-ast/gen-ast.ts`, `crates/tsrs_api_codec/gen/gen-codec.ts`) were rerun with `tools/gen-check.sh --write` and
change nothing: like Go's, the Rust AST and codec type every child as `P<Node>`. No Rust code changes; no deviation
from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: upstream's Node API suites (`run-upstream.mjs --suite all
--source-commit`, no trace) pass 1,046 of 1,049 tests with 3 todo on both the source-built Go oracle and a dev build of
tsrs, including the new typedef test. The `tsrs_api_codec` (19, one benchmark ignored) and `tsrs_ast` (36) integration
tests, `tools/gen-check.sh` (8 generators up to date) and `sync-upstream.mjs --check` (205 files) pass. No compiler
fixture or baseline changes, so the gate should show no conformance pass-list change, and with `--node-api` the new
test passing on both binaries. Gate: `g182-9c4ad5cbc`, or the next gated entry's; results in the batch 6 gate table
at the end of this file.

### 183. `c30d3f9ff0` — Fix incorrect last bytes sent API timing data from nested requests

Upstream `c30d3f9ff0807083a0d68f68ecf1caf22edec904` (#65449) fixes the JavaScript sync client's request timing: when a
callback (such as a file system read the server asks the client for) sends a nested request while the client waits
for a response, the nested request overwrote the outer request's bytes sent, so `getTimingInfo` recorded the nested
size for both. `SyncRpcChannel` (`packages/typescript/src/api/syncChannel.ts`) now records the outer request's
payload size again when its response arrives. Upstream adds the client test `test/sync/timing.test.ts`. No Go code
changes.

The SDK copy is synced with `sync-upstream.mjs` (no tsrs patch touched); the new test file is not one of the test
files the sync script copies into the npm package (its list is curated), and upstream's Node API runner runs it from
`ts-ref`. tsrs's API server keeps only Go's server-side timing (`crates/tsrs_api_transport/src/timing.rs`, a port of
`ipc/timing.go`: request counts and processing times, no byte counts), which this commit does not touch, so nothing
in Rust has this bookkeeping to fix. No Rust code changes; no deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: upstream's Node API suites (`run-upstream.mjs --suite all
--source-commit`, no trace) pass 1,047 of 1,050 tests in 22 files with 3 todo on both the source-built Go oracle and a
dev build of tsrs, including the new timing test, which issues a nested request from a file system callback. The
`tsrs_api_transport` tests (38, including the pinned Node clients' round trip against the example server) and
`sync-upstream.mjs --check` (205 files) pass. No compiler fixture or baseline changes, so the gate should show no
conformance pass-list change, and with `--node-api` one more test file passing on both binaries. Gate:
`g183-c30d3f9ff`, or the next gated entry's; results in the batch 6 gate table at the end of this file.

### 184. `f142b34d65` — Fix Windows module resolution for reserved path segments

Upstream `f142b34d65982d30c76e2810310b88479478659a` (#64658) lets Windows resolve real paths below a directory named
like a DOS device, such as `node_modules\con\foo.d.ts`. Windows opens `con`, `nul`, `com1`, `lpt²`, `conout$` and the
like as devices even inside a path, so `Realpath` (`nativepath/realpath_windows.go`) failed for such files and module
resolution kept their unresolved names. Now, when opening the path fails and one of its elements starts with a
reserved prefix and is not a local name for `filepath.IsLocal` (`hasReservedPathComponent`, `hasReservedNamePrefix`),
`openMetadata` retries with the full path in the extended syntax (`\\?\`, or `\\?\UNC\` for a share), which Windows
reads literally. Upstream adds `TestRealpathReservedDeviceName`, `TestHasReservedPathComponent` and
`TestHasReservedPathComponentAllocs` (Windows only). No fixture or baseline changes.

tsrs's Windows `native_realpath` (`crates/tsrs_vfs/src/osvfs/os.rs`) resolves with `fs::canonicalize`, which makes
the same Windows calls as Go's `openMetadata` and `GetFinalPathNameByHandle` and fails the same way for short paths.
It now retries the same way: `extended_path` builds the extended path from `std::path::absolute` (Go's
`windows.FullPath`; both call `GetFullPathNameW`), and `has_reserved_path_component` and `has_reserved_name_prefix`
follow Go. Go's standard library `filepath.IsLocal` has no Rust counterpart, so its Windows version (Go 1.27, the
version `ts-ref` builds with) is ported next to them: `is_local` for the single path elements it is given here (for
those, Go's path loop sees one element and its `Clean` changes nothing), `is_reserved_name`, `is_reserved_base_name`
and `equal_fold`. For a reserved name with an extension Go asks `RtlIsDosDeviceName_U`, which Windows 11 answers
differently from earlier versions; tsrs calls it too, from `windows-sys` (now a Windows dependency of `tsrs_vfs`, with
the workspace's `Wdk_Storage_FileSystem` feature), and the call is recorded in `tools/lint/unsafe_sites.tsv`.
`native_realpath` (Go's exported `Realpath`) and `has_reserved_path_component` become public for the tests. The first
two Go tests are mirrored in `tests/integration/osvfs/realpath_windows_test.rs`, built only on Windows like Go's;
`TestHasReservedPathComponentAllocs` is not ported (Rust has no `testing.AllocsPerRun`, and the Rust function only
slices its argument). Other platforms are unchanged. No deviation from Go. The published pin is unchanged.

Validation, on the Linux dev box with `ts-ref` at this commit: the `tsrs_vfs` tests (96) pass on Linux; for
`x86_64-pc-windows-msvc`, warnings-denied Clippy with `--all-targets` passes on `tsrs_vfs`, so the new code and the
mirrored tests compile and lint clean for Windows, and `cargo check` passes for `tsrs_core` and `tsrs_api_transport`
with the added `windows-sys` feature (`tsrs_cli` cannot be cross-checked there, as at entry 137: mimalloc's C build
needs a Windows C compiler). The Windows tests were not run (no Windows machine). Warnings-denied Clippy on
`tsrs_vfs` for Linux, the source lint and rustfmt pass. No fixture, scenario or Fourslash test changes, so the gate
should show no pass-list change. Gate: `g184-f142b34d6`, or the next gated entry's; results in the batch 6 gate table
at the end of this file.

### 185. `8846c4717d` — Update localization files

Upstream `8846c4717d71f861f86b26bf443dd2c0aaa50b0e` (#65545) is an automated translation handback for Czech only. The
`cs-CZ.generated.json` handback gets 12 first translations, the content mapper messages TS18130 to TS18141 that entry
147 translated for the other 12 locales (Czech then got only six of that set), and the runtime `cs-CZ.json.gz` archive
is regenerated with them, so Go's `--locale cs-CZ` prints them in Czech instead of in English. No other locale, no
compiler input, fixture or baseline changes.

tsrs keeps these files only as validated data (the compiler ignores `--locale`, and no Rust code reads them), and has
no generator for them. As in entries 41, 74, 89 and 147 it copies the changed files from upstream byte for byte, and
every file in `crates/tsrs_diagnostics/loc/` again matches upstream's `tsc/internal/diagnostics/loc/` blob at this
commit (`git hash-object`; upstream's `README.md` there is not copied, as before). The `--locale` row of
`docs/COMPATIBILITY.md` now names this commit as the source of the catalogs and archives;
`tools/gen-diagnostics/README.md` still names `7d0980895` (README edits wait for a maintainer). No Rust code changes;
no deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the locale check (`tools/gen-diagnostics/check_localizations.mjs`)
validates the 13 pairs against the 2,246 Rust diagnostics (the Czech archive equals its handback's translations of
current diagnostics), and the two importer unit tests and the 7 `tsrs_diagnostics` tests pass. The rest of
`tools/gen-check.sh` was not run in this lane: at this `ts-ref` its generators see upstream changes (entries 152 and
160) that this branch has not ported yet. Upstream changes no compiler input, fixture or baseline, so the gate should
show identical pass lists in both histories, the same tsc/tsbuild/watch scenario passes and a clean generated-code
stage. Gate: `g185-8846c4717`, or the next gated entry's; results in the batch 6 gate table at the end of this file.

### 186. `f8ee3a2254` — Convert patterns in object rest bindings to assignment targets

Upstream `f8ee3a2254f0e41295c5fa030cf1d998d1ef2651` (#65493) stops emit from crashing on an exported destructuring
whose object rest element is itself a pattern, such as `export const {...{object}} = source;` under CommonJS (a parse
error, TS1003, that still emits). The module transformer turns the exported declaration into an assignment, and
`convertBindingElementToObjectAssignmentElement` (`transformers/utilities.go`) kept the rest element's name as is, so a
binding pattern ended up inside a spread assignment, which the printer cannot print. It now converts the name with
`convertBindingNameToAssignmentElementTarget`, as the property and array cases already did, and emits
`({ ...{ object: exports.object } } = source);`. An identifier name is returned unchanged, so valid code emits as
before. Upstream adds the fixture `commonjsExportNestedRestBinding` (targets ES2018 and ESNext; errors, types,
symbols and JavaScript baselines).

tsrs follows in `convert_binding_element_to_object_assignment_element`
(`crates/tsrs_transformers/src/utilities.rs`). No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: both variants of the new fixture pass all their baselines in
Go history and in fast mode (source-map baselines are skipped, as the fixture has no source maps); before the change
they crashed ("unexpected Expression: ObjectBindingPattern" in the printer). On 710 variants matching destructuring,
rest, spread and CommonJS export fixtures, run before and after the change in both modes with all baselines, the only
difference is the new fixture moving from crash to pass; the five failures in both runs
(`objectBindingPatternDefaultMissingElements` and `inferredRestTypeFixedOnce`, entry 166;
`variadicTupleSpreadIntersection`, entry 175; `excessivelyLargeTupleSpread(checkorder=typesfirst)`, entry 158;
`checkOrderSpreadCycle(checkorder=isolated)`, see entry 190) come from upstream fixture changes this lane does not
carry. The `tsrs_transformers` tests and warnings-denied Clippy on the crate pass. The gate should gain the new
fixture's two variants in both histories. Gate: `g186-f8ee3a225`, or the next gated entry's; results in the batch 6
gate table at the end of this file.

### 187. `20448db177` — Fix CommonJS declaration emit crashes

Upstream `20448db177e87e0747592de9fc4afa4ab5c3a6a2` (#65498) fixes three crashes of declaration emit for CommonJS
JavaScript files, all in the printer, which got a property name it cannot print as a module export name
(`transformers/declarations/transform.go`). A `require` destructuring such as `const {[key]: dynamic, ["text"]: text,
nested: {value}, ...rest} = require("./a")` became one named import, so a dynamic key ended up as an import name.
Now, when a binding has a dynamic property name (`canTransformCjsRequireToImport`), the declaration keeps its
identifier bindings with static names as an import (`isCjsRequireImportableBinding`; `transformVariableStatement`
adds that import, with `visitDeclarationSubtree`'s `@internal` and visibility checks), and declares the dynamic,
nested and rest bindings as variables with their types (`transformVariableDeclaration`, through
`recreateBindingElements`, split out of `recreateBindingPattern`), as in `declare const dynamic: any, value: number,
rest: any;`. Numeric and literal computed keys (`0`, `[1]`, `` [`a b`] ``, `[-0]`) become an identifier or a string
import name (`[-0]` names property `"0"`). And `getNameExpressionPreferringIdentifier` turns a template literal export
name (``exports[`a b`] = value``) into a string literal. Upstream adds the fixtures
`declarationEmitCommonjsRequireComputedKey`, `declarationEmitCommonjsRequireNumericKey` and
`declarationEmitCommonjsTemplateExportName` (declaration-only emit; types, symbols and JavaScript baselines).

tsrs follows in `crates/tsrs_declarations/src/transform_1.rs` (`transform_variable_declaration`, the new
`can_transform_cjs_require_to_import` and `is_cjs_require_importable_binding`, `transform_cjs_require_variable_declaration`,
`recreate_binding_pattern` and the new `recreate_binding_elements`), `transform_2.rs` (`transform_variable_statement`,
whose fold over the declarations becomes Go's loop) and `transform_3.rs` (`get_name_expression_preferring_identifier`).
The first helper and `transform_cjs_require_variable_declaration` become `pub(crate)`, since
`transform_variable_statement` is in another file. Before the change tsrs crashed in the same three places as Go
("unexpected ModuleExportName: ComputedPropertyName", `NumericLiteral`, `NoSubstitutionTemplateLiteral`). No deviation
from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the three new fixtures pass all their baselines in Go history
and in fast mode (source-map baselines are skipped, as they have no source maps). On 1,641 variants matching CommonJS,
`require`, JS declaration, declaration emit, module export, template literal, computed property and destructuring
fixtures, run before and after the change in both modes with all baselines, the only difference is the three new
fixtures moving from crash to pass. The failures in both runs come from upstream changes this lane does not carry:
`declarationEmitInferredTypeAlias4`, `declarationEmitStaticMethodNonIdentifierNames`,
`declarationEmitUnserializableTypes` and `commonJSImportNestedClassTypeReference` (entry 177),
`noCheckDeclarationEmitOversizedTuple` (entry 158), and the debug build's timeout on
`templateLiteralTypeExcessiveLength`. Warnings-denied Clippy on `tsrs_declarations` (which has no integration tests)
and the source lint pass. The gate should gain the three new fixtures in both histories. Gate: `g187-20448db17`, or
the next gated entry's; results in the batch 6 gate table at the end of this file.

### 188. `5440a4cc39` — Add support for setting emit flags and synthetic comments

Upstream `5440a4cc395c5a4f3292af04282c9bde0b75be5f` (#65447) lets JavaScript API clients attach emit flags and
synthetic comments to the nodes they print: the SDK gains the `EmitFlags` enum and `Printer.createEmitContext()`
(`setEmitFlags`, `add`/`set`/`getSynthetic{Leading,Trailing}Comments`), and `printNode`/`printFile` with an
`emitContext` send `emitNodes`, a map from each node's index in the client encoding (`encodeNode` now reports them)
to its flags and comments. Go's `PrintNodeParams.EmitNodes` (`map[int]*PrintEmitNode`, comments as
`PrintSynthesizedComment`) feeds `decodePrintNode`, which rejects a comment kind other than single- or multi-line,
decodes with the new `encoder.DecodeNodesWithCallback` to apply each entry to its node, and rejects a null entry or an
index no decoded node has; all three are client errors. The printer emits comments without a current source file
(`shouldEmitComments`), so synthetic comments now print for a node printed on its own and for a type printed without
an enclosing file (the checker's `/*unresolved*/ any`); a synthetic leading comment that brings a line break (a
single-line comment, either newline flag, or a line break in its text) and is not turned off by `NoLeadingComments`
parenthesizes a `return`/`throw` operand or its leftmost operand, so ASI cannot split them; and a trailing synthetic
comment starts a new line for `hasLeadingNewLine` and always ends the line after a single-line comment.
`emitflags.go` merges its constant blocks (no value changes) for the enum generator, and `enum_values_generated.go`
lists the flags. Upstream adds Go tests (`session_printnode_test.go`, `TestSyntheticLeadingCommentsIntroducingNewLine`)
and eight sync and eight async API tests.

tsrs follows it. In `tsrs_printer`: `should_emit_comments` (`printer_1.rs`),
`synthetic_leading_comment_will_emit_new_line`, `has_synthetic_leading_comment_introducing_new_line`,
`will_emit_leading_new_line` and `parenthesize_expression_for_no_asi` (`printer_2.rs`) and
`emit_trailing_synthesized_comment` (`printer_3.rs`); `SynthesizedComment`'s fields and the synthetic comment getters
become public, as Go exports them. Go scans the stored comment slice for one that brings a line break; tsrs's getter
returns a copy, so the scan uses `EmitContext::any_synthetic_leading_comment`, which tests the stored comments in
place (added after review; with `ts-ref` at `f5a247c0c` the `tsrs_printer` tests (19) and warnings-denied Clippy on
`tsrs_printer` pass with it). `tsrs_api_codec` gets `decode_nodes_with_callback`, which passes the callback to
`Decoder::decode` rather than storing it on the decoder (a Rust borrow detail). In `tsrs_api`, `printing.rs` gets
`PrintEmitNode`, `PrintSynthesizedComment` and Go's `decode_print_node` (the emit context is created when the first
node is decoded, so it lives and dies with the decoded tree's region), and `handle_print_node` prints with it;
`paramfields.rs` gets the new field and structs by hand as before, and `predecode.rs` checks a Go `map[int]` the way
encoding/json/v2 decodes it (key syntax and range, a key equal to an earlier one as a duplicate member name, then the
value), with Go's error texts recorded from Go's `unmarshalPayload` at this commit. No API method is added, so the
method inventory and coverage table are unchanged (`tools/port/generated.mjs` refuses to run while ts-ref is ahead of
the pin, and the `Method` constants it reads did not change); `enum_values_generated.go` has no tsrs counterpart, and
the synced `enums/emitFlags.*` match tsrs's `EmitFlags`. Two differences from Go, neither visible: tsrs's printer has a
port-only flag bit (`InternalSymbolName`, bit 25), which `decode_print_node` clears from client flags so the bit means
nothing, as in Go; and Go checks the comment kinds in random map order, tsrs in request order (one of Go's answers).
tsrs's own printer test `test_synthetic_comments_with_source_file` held Go's earlier answer for printing without a
source file (`any`); it is renamed `test_synthetic_comments_with_and_without_source_file` and expects Go's answer at
this commit (`/*unresolved*/ any`), recorded with a Go probe, plus the type literal without a file and the
remove-comments printer. Go's new tests are mirrored in `tsrs_printer`'s `printer_test.rs` and `tsrs_api`'s
`printing_test.rs` (which needs `tsrs_parser` as a dev-dependency), with a table of malformed `emitNodes` answered as
Go answers. The SDK copy is synced with `sync-upstream.mjs` (208 files; new `enums/emitFlags.{js,d.ts}` and
`src/api/printer.ts`; no tsrs patch touched). Re-recording the `tsrs_api_codec` goldens from Go and the client at this
commit changes none of them, so they stay. `docs/NODE_API.md` describes the callback decoder and the `printNode`
evidence, and `docs/COMPATIBILITY.md`'s Node API row the new printer option. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit (before-state: HEAD's crates, applied in the box's copy): the
`tsrs_printer` (19), `tsrs_api` (166), `tsrs_api_codec` (19, one benchmark ignored), `tsrs_ls` (83), `tsrs_checker`
(25), `tsrs_transformers` (3) and `tsrs_compiler` (61) integration tests pass; with only the printer change reverted,
the new and the updated `tsrs_printer` test and the four `tsrs_api` print tests fail. Go's new unit tests pass at this
commit. The 2,445 fixtures matching comments, `return`, `throw`, `yield`, ASI, parentheses, JSDoc, enums, arrows,
declaration emit and emit (case-insensitive) give 2,158 passed in errors, 2,059 in `.types` and `.symbols` and 2,150 in
`.js`, with no failure, in Go history and with `--fast`, and the same pass lists as the before-state; the 3 crashes are
the side lane's `declarationEmitCommonjs*` fixtures (entry 187) and the 2 timeouts
(`declarationEmitPrivatePromiseLikeInterface`, `hugeDeclarationOutputGetsTruncatedWithError`) are the same before.
mikro-orm's `core`, `sql`, `knex-compat` and `entity-generator` packages emit 764 identical JavaScript, declaration and
map files with Go built at this commit, tsrs and the before-state. Through `tools/go-fourslash/run.mjs`, with the box
copy's pin moved to this commit, the 2,394 groups matching quick info, hover, signature help, completions, inlay hints,
code fixes, refactors, extract, organize imports, auto imports, formatting, JSDoc and comments give 2,101 passed, 1
failed and 292 skipped; the failure, `TestCompletionForStringLiteralUrlQueryOrFragmentNoCrash`, is entry 172's test,
which the side lane ports. Upstream's Node API suites at this commit (`run-upstream.mjs --suite all --source-commit`, no
trace) pass 1,063 of 1,066 tests with 3 todo on both the source-built Go oracle and a dev build of tsrs, including the
16 new ones. Warnings-denied Clippy on the three changed crates, `tools/gen-check.sh` (8 generators up to date),
`sync-upstream.mjs --check` (208 files), the source lint and rustfmt pass. The gate should show no conformance or
Fourslash pass-list change, and with `--node-api` 16 more tests passing on both binaries. Gate: `g188-5440a4cc3`, or the
next gated entry's; results in the batch 6 gate table at the end of this file.

### 189. `95a2462ee9` — Generate content mapper types from json schema

Upstream `95a2462ee946a28d7c8ec858aa01be85819519d9` (#65565) describes the content mapper protocol in a JSON schema,
`packages/typescript/schemas/contentmapper.schema.json` (exported by the package), and generates from it, with
`tools/scripts/tsc/generate-contentmapper.ts`, the Go protocol types (`contentmapper/protocol_generated.go`, replacing
the hand-written ones in `hostimpl.go`), the span map value types (`spanmap/types_generated.go`: `Kind`, `Fidelity`,
`Feature`, `SegmentTuple`, `Segment`, `MappedPosition`, `MappedSpan`) and the SDK's `spanMapTypes.generated.ts`; the
SDK's span map enums are now generated from the schema too. The wire format is unchanged, but `MappedOutput.Mappings`
becomes typed span map tuples (`[]SpanMapSegment`, an alias of `spanmap.SegmentTuple`, `[]int32`) instead of raw JSON,
decoded with the transform response instead of by `spanmap.Unmarshal` afterwards, and `spanmap` gains `FromTuples`
and `SpanMap.Tuples`, under `Unmarshal` and `Marshal`. Go's test mappers return `Tuples()`, and upstream
adds `TestMappedOutputMappingsJSON`, `TestRunnerTransformSpanMapTuples`, `TestSegmentTuples` and
`TestInvalidSegmentTupleLengths`.

tsrs gets a matching generator, as for the LSP protocol and the API codec: `tools/gen-contentmapper/gen.mjs` ports
upstream's schema checks, Go names, types and comments, and writes `crates/tsrs_contentmapper/src/protocol_generated.rs`
and `crates/tsrs_spanmap/src/types_generated.rs`, giving each protocol type tsrs's hand-rolled json/v2 codec
(`ProtocolJson`; its helpers stay in `hostimpl.rs`). `tools/gen-check.sh` runs it, and `vp run gen:contentmapper` names
it. The hand-written types leave `hostimpl.rs` and `spanmap.rs`; `decode_mapped_output` decodes the tuples with the new
`tsrs_spanmap::from_tuples`, and `spanmap.rs` gains `from_tuples` and `SpanMap::tuples` with `unmarshal` and `marshal`
on top; the `tsrs_contentmappertest` mappers return `tuples()` (`identity_mapped_output` and `transform` keep Go's
always-nil error result); the four new Go tests are mirrored in the `tsrs_contentmapper` and `tsrs_spanmap`
integration tests. Kept tsrs representations, not new deviations: span map positions are `u32` source offsets, so a
negative tuple value stays an error in `from_tuples` where Go makes a negative position, and `Kind` is a newtype,
`Fidelity` an enum and `Feature` bitflags, as before. Go decodes the mapper's raw response, and encoding/json/v2 takes a
Go integer only from plain integer syntax and exactly: `1.0` or `1e0` for a tuple's int32 is invalid syntax, and the
transform fails as an invalid response, where the parsed f64 would pass them. So `Conn::call` (`tsrs_ipc`) now gives the
result with the literal of each number that is not a plain integer of at most 15 digits (`tsrs_core::json::Decoded`,
kept by `jsonrpc::Message::unmarshal`), `unmarshal_decoded` makes them available while the response decodes, and
`unmarshal_int` reads every generated integer field from its literal with json/v2's rules (`invalid syntax`, `value out
of range`, no sign for the unsigned policy); the generated directive tuple decoder does the same for its elements and
now gives Go's error texts, and the option path indexes of `openProject` are read the same way. The span map's
standalone `unmarshal` keeps its own check. The TypeScript output arrives with the SDK copy, synced at this
commit; `npm/tsrs/package.json` exports the schema as upstream's package does, and `CONTRIBUTING.md`'s sparse `ts-ref`
checkout includes `packages/typescript/schemas`. The touched files' Go line references are renumbered. The published
pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the `tsrs_spanmap` (33) and `tsrs_contentmapper` (40)
integration tests pass, including the four new ones; so do the out-of-process mapper test of `tsrs_contentmappertest`,
the content mapper tests of `tsrs_compiler` (25), `tsrs_project` (27) and `tsrs_execute` (2), Go's content mapper
`tsc` and `tsbuild` scenarios (dumped at this commit and replayed by the `tsctests` harness: 9 and 2 of 9 and 2), and
the 61 `ContentMapper` Go fourslash tests. Warnings-denied Clippy on `tsrs_spanmap`, `tsrs_contentmapper`,
`tsrs_contentmappertest` and `tsrs_ipc`, a warnings-denied `cargo check --all-targets` of every crate that uses them,
`tools/gen-check.sh` (9 generators up to date), `tools/lint/source.mjs`, `tools/check-scripts.mjs` and
`sync-upstream.mjs --check` (210 files) pass. None of these checks reach the fixtures and API tests of entries 184-188,
which this branch lacks; the Node API suites, which include entry 188's tests at this `ts-ref`, were not run here. The
literal-based integer decoding was added after review and checked with `ts-ref` at `f5a247c0c`: the new
`test_runner_transform_reads_integers_from_their_literals` sends 19 raw transform responses through a mapper connection
(`1.0`, `1e0`, `1E0`, `1e10` and an out-of-range tuple value, fraction and exponent diagnostic starts and codes, a
diagnostic start of 2^53+1, which is read exactly and named so in the error, directive tuples with `1.0`, `-1`, `-0`,
`256`, a string and too few elements, and `1`, `-0` and an unknown `1.5` that pass) and expects Go's results and error
texts, probed from Go's host at that commit; it fails before the change (`1.0` is accepted). The `tsrs_contentmapper`
(41), `tsrs_ipc` (35, with a new test of the kept result literals), `tsrs_spanmap` (33), `tsrs_contentmappertest`,
`tsrs_project` (176) and the content mapper tests of `tsrs_compiler` (25) and `tsrs_execute` (6) pass, as do the 61
`ContentMapper` Go fourslash tests, warnings-denied Clippy on the touched crates, a warnings-denied `cargo check
--all-targets` of their dependents, `tools/gen-check.sh` (9 generators up to date) and the source lint. No
compiler fixture or baseline changes, so the gate should show no conformance pass-list change. Gate:
`g189-95a2462ee`, or the next gated entry's; results in the batch 6 gate table at the end of this file.

### 190. `c71814e7d5` — Add order dependence tests

Upstream `c71814e7d5e8cdf4cac71297fcde36e189864f62` (#65291) adds check order tests to its compiler test runner. The
harness option `@checkOrder` (`default`, `reverse`, `isolated`, `typesfirst`, `editorfirst`) may vary like a compiler
option (`compilerTestVaryBy`), so a test lists several and gets one baseline per order, named
`<test>(checkorder=<order>)`. It changes how the pre- and post-emit programs are checked and emitted
(`getCheckerDiagnostics`, `emitInOrder`): per file in reverse, each file in a fresh program, after asking every
expression and name for its type, symbol, contextual type and signature innermost and last first (`queryNodes`), or
after an editor's signature help, inlay hints and hovers (`makeEditorRequests`). `TS_CHECK_ORDER_FUZZ=n` (with
`TS_CHECK_ORDER_FUZZ_SEED` and `TS_CHECK_ORDER_FUZZ_LS`) runs each test without the option n more times in fresh
programs that first answer random queries, on random checker assignments, and fails it with a minimized list of the
queries that change a result (`checkorderfuzz.go`, `checkorderfuzz_ls.go`); for those assignments the compiler gets
`ProgramFactories.AssignCheckers` and `newCheckerPoolWithAssignment`, which nothing else sets. Three tests are skipped
when programs check on several checkers, and a test whose baseline would be deleted now fails (`baseline.go`). Upstream
adds 110 fixtures, gives 25 existing ones the option (their baselines become order variants: 4 renamed, the rest new
files beside the old ones) and adds 818 baseline files. No compiler behavior changes.

tsrs follows in `crates/tsrs_testrunner`: the `checkOrder` option and Go's list of orders (`options.rs`), the
harness options as a fallback when splitting variant values and `checkorder` in the varying set (`harnessutil.rs`,
`options.rs`), the concurrent skips (`compiler_runner.rs`), `get_checker_diagnostics`, `emit_in_order`, `query_nodes`,
`make_editor_requests` and `create_program_with_checkers` (`compile.rs`, used by both programs of the emit harness in
`emit_harness.rs` and by the type-check-only mode), and the new `checkorderfuzz.rs` and `checkorderfuzz_ls.rs`, which
run the language service over the program, as Go does (the runner now depends on `tsrs_ls` and `tsrs_lsproto`). Go's
`math/rand/v2` PCG source and `hash/fnv` are ported for the fuzzing so a seed means the same queries as in Go, and
Go's `t` is a per-thread test context (its name, as `t.Name()` gives it, and the errors it reports, which fail the
variant as a harness error). `tsrs_compiler` gets `ProgramOptions::assign_checkers` and
`CheckerPoolImpl::new_with_assignment`. tsrs-only: an explicit assignment turns fast mode's work stealing off, so files
stay where it puts them, and so does the new `ProgramOptions::work_stealing` (on by default), which the runner turns
off for the programs of two tests (below); nothing else sets either, and a program without them counts and assigns
checkers as before. The concurrent skips also apply under `tsrs-test --checkers N` when N is more than 1 (its programs
check in parallel; `--checkers 1` runs the three tests, as Go's single-checker configuration does). tsrs's baseline
comparison already failed a test whose baseline would be deleted, so nothing changes there. The Go oracle `tools/oracle/testrunner` gets the same varying
option (it does not build at this upstream, as before), and `docs/DEBUGGING.md` describes the option, the fuzzing and
the runner's work stealing switch. The published pin is unchanged.

The `.js` baselines of `exportAssignmentNestedVisibilityQueryOrder` and `jsdocLinkImportElisionQueryOrder` with
`editorfirst` are the first with a "differs from original emit in noCheck emit" section, which Go writes with
`baseline.DiffText`: github.com/peter-evans/patience over `stringutil.SplitLines` of both texts, in its
`UnifiedDiffTextWithOptions` format. tsrs's `diff_text` (`baseline.rs`) splits the texts with
`tsrs_core::stringutil::split_lines` and diffs them with that library's algorithm (v0.3.0, as `tsc/go.mod` pins it),
implemented in Rust: common first and last lines are equal, the lines unique to both texts are matched by their
longest common subsequence (the library's table walk and tie-breaking), the gaps between them are diffed the same way,
and a gap with no such match is all deletions, then all insertions; then the library's hunks (3 lines of context before
and after, its start-line rules) and format (lines joined with "\n" and no final newline, an empty context line
without its leading space, both counts in every hunk header). `similar`'s patience diff, used before, runs Myers in an
unanchored gap and kept repeated lines as context there. On 30,001 generated text pairs (random lines from a small
alphabet, and edits of padded texts so that hunks split) the output equals Go's `baseline.DiffText` byte for byte, and
`baseline_test` checks the review's example (`a();`, `x();`, `x();`, `b();` against `c();`, `x();`, `x();`, `d();`:
four deletions, then four insertions).

The `isolated` order also exposed an older difference in `tsrs_compiler`. Go's `GetDeclarationDiagnostics` for all files
queues one work group task per file, and a single-threaded work group runs the last queued task first, so Go emits the
declarations of the last file first; tsrs's `Program::get_declaration_diagnostics` went through the files in program
order. With `isolated`, the post-emit program is checked only by its declaration diagnostics, so that order decides
where the checker enters the cycle of `checkOrderSpreadCycle`: Go enters it at `/ia.js` and gives `pa` its full type,
tsrs entered it at `/xb.js` and gave `pa: any` in `/ia.js` and `/ma.js` (Go's harness, made to ask for the files'
declaration diagnostics one by one in program order, writes tsrs's old `.types` byte for byte). tsrs now goes through
the files last first, also within each checker's group in parallel programs, as its emit already does
(`program_emit.rs`), so a program with one checker gives the same diagnostics either way; and
`collect_diagnostics_from_files` runs a sequential pass last first, like Go's work group (the external pool's
declaration diagnostics use it; syntactic and bind diagnostics, its other callers, read per-file results in any order).

Validation, on the dev box with `ts-ref` at this commit: the 95 test files with `@checkOrder` (230 variants) give, in Go
history, 229 of 230 error baselines, 229 of 230 types and symbols and all 230 JavaScript baselines, the same in three
runs (six variants of `relationComplexityError`, `relationComplexitySharedCheckOrder` and
`instantiationCountSharedCheckOrder` need 25 to 38 s in a debug build). The misses:
`excessivelyLargeTupleSpread(checkorder=typesfirst)` reports TS2800 without a location, which entry 158 removes; and the
`.types` and `.symbols` of `checkOrderSpreadCycle(checkorder=isolated)`, which the declaration diagnostics order (above)
fixes. That change was checked with all batch 6 entries joined (`ts-ref` at entry 192), before and after: all 230
variants then pass every baseline single-threaded in Go history (before it, all but that variant's `.types` and
`.symbols`); in parallel Go history (219 variants, 11 skipped) and in fast mode the pass lists are unchanged, in two
runs; 5,239 variants (`[a-c]` in both suites plus the declaration, JSDoc, `allowJs`/`checkJs` and CommonJS fixtures, all
baselines) keep their pass lists in all three settings apart from that gain, as do 767 replayed tsc, tsbuild and watch
scenarios of an older Go dump; the `tsrs_compiler` (61), `tsrs_incremental` (32) and `tsrs_testrunner` (12) tests and
warnings-denied Clippy on `tsrs_compiler` pass. With `TS_TEST_PROGRAM_SINGLE_THREADED=false` Go's runner skips the three
tests and checks every other program on four checkers with its fixed assignment; so does tsrs in Go history, where eight
such runs of the 135 files this commit adds or changes miss only `excessivelyLargeTupleSpread`.

Fast mode (`TSRS_FAST=1 TS_TEST_PROGRAM_SINGLE_THREADED=false TSRS_HISTORY=canonical`) skips the 11 variants of the
three tests. With work stealing, five variants passed in some runs and failed in others (14 runs of the 135 files):
`checkOrderAwaitedCycle` (`default`, `typesfirst`), `clonedTypeParameterUnionOrder(checkorder=default)`,
`bigintArbirtraryIdentifier(checkorder=typesfirst)` and `checkOrderEmitBeforeCheck(checkorder=default)`. Go has no
stealing: its runner checks each program on the checkers its assignment gives the files.

Two of the flaps were a fast mode defect: stealing did not know which checker had already worked on a file. The
`typesfirst` queries, or the post-emit program's emit, ran on a file's assigned checker before the type-check pass,
which could then check the file on another checker that had not seen them. `bigintArbirtraryIdentifier`'s pre- and
post-emit programs then disagreed ("Pre-emit (17) and post-emit (16) diagnostic counts do not match"), and
`checkOrderEmitBeforeCheck`'s TS2615 moved to (9,13), where a fresh checker reports it. tsrs-only, the checker pool now
records, per program file, whether its checker has worked on it: a query through `get_checker_for_file` and every
checker group pass (emit, declaration diagnostics, the type-check pass itself) set the flag (`PoolState::touched`, one
atomic store per file, no per-node work). A stealing pass then makes each checker's queue its own up to its last such
file, keeping the queue's order, so thieves take only what follows (`pin_touched`, through the queue's existing pinned
prefix), and does not split such a declaration file (`plan_splits`). The command line asks no checker about a file
before its type-check pass: with `pin_touched` instrumented, `--fast` checks of vite's `src/node` (558 files) and
`src/client` (277) and of vitest's package (1,432), with and without emit and declarations, each ran one stealing pass
and pinned nothing, so the CLI's scheduling is unchanged; `tsc -b`, watch mode and the linter never steal. A client of
the API that asks for types before all semantic diagnostics now gets them checked where Go checks them.

With that, the runner keeps stealing for check order tests, as on the command line, except for the two tests whose
results depend on which files share a checker (`compile.rs` `NO_WORK_STEALING_TESTS`): `checkOrderAwaitedCycle` and
`clonedTypeParameterUnionOrder`. In their `default` order nothing asks a checker about `a.ts` or `b.ts` before the
type-check pass, so stealing may move one of them onto the other's checker; with the pinning and stealing for every
test, 13 fast runs of the 95 files with `@checkOrder` varied only in `checkOrderAwaitedCycle(checkorder=default)`
(errors, 8 of 13 passed) and `clonedTypeParameterUnionOrder(checkorder=default)` (`.types`, 8 of 13), while without the
pinning `bigintArbirtraryIdentifier(checkorder=typesfirst)` and `checkOrderAwaitedCycle(checkorder=typesfirst)` also
varied (1 of 7 passed). The other orders of the two tests touch every file first and were stable, but the switch is
per test file, like upstream's concurrent skips. Without stealing they keep the locality placement, which splits `a.ts`
and `b.ts`, and fail the same way in every run (below). `tsrs-test --checkers` keeps stealing for every test.

The integration tests `check_order_stealing_test` run `bigintArbirtraryIdentifier(checkorder=typesfirst)` and
`checkOrderEmitBeforeCheckStealing` (`testdata/check-order-stealing`: `checkOrderEmitBeforeCheck` as the last of five
files of one import group, so that it sits at the back of a queue; its error, `.types`, `.symbols` and `.js` baselines
are Go's, recorded with Go's runner, which reports the TS2615 at the use of `x.type`) in fast mode with stealing, one
run per core at once in each of three rounds, each round in a process of its own, and require Go's baselines in every
run. Run alone, neither fixture flaps; under that load, without the pinning, 9 to 16 of each round's 32 runs differed
from Go on the 32-core dev box (23 to 47 of 64 at two runs per core), and with it every run of ten repeats passed. Each
round's process peaks at about 0.9 GB there, about 28 MB per core.

With the switch on these two tests, 14 fast runs of the 95 files with `@checkOrder` give the same pass and fail lists,
the same as before this change, when every check order test ran without stealing (212 of 230 error baselines pass,
7 fail, 11 skipped; `excessivelyLargeTupleSpread(checkorder=typesfirst)` passes since entry 158), and Go history gives
the same lists before and after it (230 of 230 single-threaded; 219, 11 skipped, in two parallel runs). Fast mode misses, in every run:

- `circularBaseTypesCheckOrder` (four orders; errors, types and symbols). Canonical history enters a cycle of base
  types at its member declared first (docs/STATUS.md, #177; notes/fix-history-dependent-diagnostics.md), which gives
  what the fixture's comment describes (`Base` has none, the others keep theirs, so no TS2339); Go enters it where the
  order first asks, and its baselines differ between orders. It also fails single-threaded and passes with
  `TSRS_CHECKER_ASSIGNMENT=go`.
- `checkOrderAwaitedCycle` (`default`, `reverse`, `typesfirst`; errors) and
  `clonedTypeParameterUnionOrder(checkorder=default)` (`.types`). The locality placement puts `a.ts` and `b.ts` on
  different checkers, so each reports TS1062 where Go reports it once, where a checker first awaits the cycle, and the
  union's members are made in another order. These are assignment-dependent results (docs/DEBUGGING.md, "Checker
  assignment"; notes/open-history-dependence.md); with Go's assignment they pass.
- `excessivelyLargeTupleSpread(checkorder=typesfirst)` before entry 158, as in Go history.

The check order fuzzing made up to two programs per seed and per minimization step and kept them all: tsrs leaks a
program's `Program` and its checkers unless they are freed. A trial program now puts its checkers in regions of their
own (`ProgramOptions::checker_regions`, as watch mode and `tsc -b` do) and is freed once its results, owned strings,
are copied out (`FuzzProgram`, `free_unshared_program`); the program whose nodes a seed's queries name lives until the
seed's last trial. The test files' trees are reparsed for each trial and stay (the library files come from the runner's
cache, shared by every program, so the trees are not given regions). With `TS_CHECK_ORDER_FUZZ=100`,
`bigintArbirtraryIdentifier(checkorder=default)` peaked at 529 MB before and 92 MB after (83 MB and 52 MB with 10),
and `aliasUsageInArray` at 153 MB and 54 MB; `TS_CHECK_ORDER_FUZZ=4` over the 135 files peaked at 3.6 GB before and
368 MB after, with every test's result and first difference unchanged (202 pass, 70 with fuzzing reports), as with
parallel programs in Go history (30 files) and with `TS_CHECK_ORDER_FUZZ_LS=1` (8 files), and again with
`TSRS_ARENA_POISON=1`, which poisons the freed regions.

The first two items are fast mode's designed behaviour, so `testdata/fast-baselines` records what fast mode prints
for them (7 error, 5 `.types` and 4 `.symbols` baselines, the same in five runs) and `tsrs-test` compares with those
in fast mode's default configuration only (`tsrs_determinism conformance --mode default`, CI's `default` run);
single-threaded, `--checkers`, a named assignment and Go history still compare with tsgo's baselines.

The 40 new fixtures without the option (43 variants) pass in both modes. The fuzzing matches Go's on eight tests
(`TS_CHECK_ORDER_FUZZ=4`, also with `TS_CHECK_ORDER_FUZZ_LS=1`): Go and tsrs report the same seeds, checker
assignments, minimized queries and differences, and the ported random source gives Go's numbers. At the side lane's
upstream base, 3,062 variants (`[a-c]` in both suites, all baselines) keep the gate's pass lists exactly, in Go
history and in fast mode. With the pinning, the two stealing exceptions, the fuzzing's freed programs and the patience
diff (`ts-ref` at entry 192), 5,257 variants (`[a-c]` in both suites plus the declaration, JSDoc, `allowJs`/`checkJs`
and CommonJS fixtures, all baselines) keep every pass list exactly in Go history, single-threaded and in parallel, and
in fast mode (two runs before and two after), and `tsrs-test --checkers 1` runs the three concurrently skipped
tests (11 variants, all baselines pass) while `--checkers 2` still skips them. The `tsrs_testrunner` (15) and
`tsrs_compiler` (62) tests, warnings-denied Clippy on both crates, `cargo check --workspace --all-targets`, the source
lint and rustfmt pass. The gate should lose only the
plain ids of the 25 files that now vary by order and gain their variants and the new fixtures, minus the misses above.
Gate: `g190-c71814e7d`, or the next gated entry's; results in the batch 6 gate table at the end of this file.

### 191. `1ce7a284ac` — Speed up property and index signature lookups

Upstream `1ce7a284acef906d01e3be87b5cfe0ddddb2a207` (#65043) adds fast paths to property and index signature lookups,
with no change in output. https://github.com/oxc-project/tsrs/pull/1229 (`847a219f`) ported part of it ahead of the
pin move (`notes/typescript-post-beta-speedups.md` section 4); comparing every hunk with tsrs at this commit found
four still in another form, now ported as Go has them. `createUnionOrIntersectionProperty` first asks the new
`getValueMemberOfResolvedObjectType` about the constituent itself and takes its apparent type, skips error and never
types and does the full lookup only when that does not answer; tsrs had the same test (`try_resolved_property`, now
`get_value_member_of_resolved_object_type`) but applied it to the apparent type, after the skip. It keeps its
answer for a missing name that none of the global `Object`/`Function` types has (`may_be_augment_member`), where
the full lookup finds nothing either. `getApplicableIndexInfoForName` returns before anything else when the type has
no index signatures, and a late-bound name then uses the infos already fetched (tsrs had the early return only for
other names). `findApplicableIndexInfo` keeps the first applicable signature and collects value types only from
the second on; tsrs collected the signatures, then their value types, in two four-entry `SmallVec`s, and now keeps
one for Go's slice (no heap allocation with up to four). `getTypeOfPropertyOfContextualTypeEx` handles a non-union
type directly and the old `mapType` callback is Go's `getTypeOfPropertyOfContextualTypeWorker` (it was
`contextual_property_type_of_constituent`); tsrs's large-union shortcut is unchanged. `getReducedApparentType` now
tests the object flag as Go does instead of `flags == Object` (the same types: object types carry no other type
flag).

Already in tsrs, compared by code: `resolve_anonymous_type_members` clones the exports only from the first inherited
base member (#1229); `is_inherited_member` exists, and `add_inherited_members` keeps its test inline, as #1229
measured the call at +0.08% instructions; the inline fast paths of `get_apparent_type` and `get_reduced_type` return
the type for a superset of Go's cases (every type the worker would return unchanged), and the workers now carry Go's
line markers; `get_type_from_index_infos_of_contextual_type` already returns before making the name's literal type.
The order of type creation and caching is Go's. No deviation from Go beyond those named. The published pin is
unchanged.

Validation, on the dev box with `ts-ref` at this commit, before (the parent commit) and after the change: 5,149
variants matching index, union, intersection, contextual, property, mixin, mapped, readonly, spread, signature,
keyof, discriminant, narrowing, object, class, static, inheritance, `this` and tuple fixtures, all baselines, in Go
history and in fast mode, have identical pass, fail and skip lists, and every failure's output is byte-identical.
The failures in both come from upstream changes this lane does not carry: entry 177 (six fixtures), entry 169
(`decoratorMissingClassExpression`, `decoratorOnArrowFunction`), entry 158 (`noCheckDeclarationEmitOversizedTuple`,
`excessivelyLargeTupleSpread(checkorder=typesfirst)`), entry 166 (`objectBindingPatternDefaultMissingElements`) and
entry 179 (`closureNarrowingAssignmentInClassExtends`), plus the debug build's timeout on
`crossProductUnionIntersectionRepeatedPropDeclarationsNoOOM1`. `--extendedDiagnostics` on two vite configurations and
vitest prints the same diagnostics and the same Types, Instantiations and Symbols before and after, in default mode
and with `--fast --checkers 1` (several fast-mode checkers vary run to run with either binary). The `tsrs_checker`
tests and warnings-denied Clippy on the crate pass. Gate: `g191-1ce7a284a`, or the next gated entry's; results in the
batch 6 gate table at the end of this file.

### 192. `58fb153dbe` — Cache homomorphic mapped type constituent instantiations under their re-instantiation key

Upstream `58fb153dbeedfd93a7f0b26b71dbd351931a9352` (#65562) stops a homomorphic mapped type distributed over a union
(`Partial<T>` with `T` a union, or applied to an element of `(Partial<X> | string)[]`) from creating a new, structurally
identical type for a constituent each time it is instantiated again: `either(options[0], options.map(value =>
value)[0])` was typed `string | Partial<{ verbose: boolean; }> | Partial<{ verbose: boolean; }>` and is now `string |
Partial<{ verbose: boolean; }>` (#65560), and the duplicates made a 4,000-key case
(`homomorphicMappedTypeReinstantiationLargeUnion`) slow enough to time out. `instantiateMappedType` now gets the outer
type parameters from `getObjectTypeInstantiation`, and its constituent closure calls the new
`getMappedTypeConstituentInstantiation`, which builds the merged mapper (type variable to constituent, then the outer
mapper) and, unless that mapper maps the type variable to something other than the constituent (the constituent is
itself a type parameter the outer mapper maps), looks the result up in the mapped type's own `instantiations` under the
key `getObjectTypeInstantiation` would compute for the result: the type parameters mapped through the merged mapper and
the mapped type's alias instantiated through it, never the enclosing instantiation's alias. Upstream adds
`homomorphicMappedTypeReinstantiation` (types, symbols), `homomorphicMappedTypeReinstantiationOverlappingParameters`
(types, symbols) and the large-union fixture (errors only), and `declarationEmitUnserializableTypes.types` prints `any`
where the duplicate used to print an expanded conditional type.

tsrs follows in `crates/tsrs_checker/src/checker_11.rs`: `instantiate_mapped_type` and
`instantiate_mapped_type_constituent` take the type parameters and the new `get_mapped_type_constituent_instantiation`
is Go's, with the same calls in the same order (the merged mapper's lookup of the type variable, the alias's type
arguments, then the type parameters). It reads and writes the same table as `get_object_type_instantiation`
(`object_type_instantiations`, its own entries first and then the seed's, as there), builds the alias as a pending
alias that is allocated only when a type is created, as the other instantiation caches do, and, like them, does not
store a result whose instantiation reported TS2590 outside Go's checker history (`too_complex_since`,
notes/open-history-dependence.md section 4); with Go's history it stores every result, as Go does. No other
deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit, before (entry 191) and after the change: the three new
fixtures and `declarationEmitUnserializableTypes` pass their types and symbols baselines in Go history and in fast
mode (before, two types baselines differed and the large-union fixture timed out);
`declarationEmitUnserializableTypes` still differs in its errors and JavaScript output from entry 177, which this lane
does not carry. On 3,231 variants matching mapped, homomorphic, `Partial`, readonly, keyof, record, generic,
instantiation, inference, conditional, union, intersection, tuple, array, spread, declaration emit, alias, indexed
access, template, variance and recursion fixtures, all baselines, in both modes, those are the only changes; every
other result and output is byte-identical (the failures in both runs come from entries 158, 166, 170, 175 and 177,
plus debug-build timeouts of entry 190's check order fixtures and of two others). `--extendedDiagnostics` on two vite
configurations and vitest, built Go compilers at entries 191 and 192 against tsrs before and after: single-threaded
and at four checkers, tsrs's Types, Instantiations and Symbols change by exactly Go's amounts (vitest single-threaded:
Types -19, Instantiations -104, Symbols -80 in both), so no gap widens; diagnostics are unchanged (vitest's extra
TS7031 on an object binding default, in both, is entry 166's). The 98 regression fixtures pass before and after,
the `tsrs_checker` tests, warnings-denied Clippy on the crate and the source lint pass. Gate: `g192-58fb153db`, or
the next gated entry's; results in the batch 6 gate table at the end of this file.

### 193. `6d76d1307c` — Checker node builder APIs

Upstream `6d76d1307ce1ab76e25af5c2e6295cfb3f225148` (#65585) gives JavaScript API clients nine more checker requests:
`symbolToString`, `signatureToString` and `typePredicateToString` format a symbol, a signature or a type predicate as
text, and `symbolToEntityName`, `symbolToExpression`, `symbolToParameterDeclaration`,
`symbolToTypeParameterDeclarations`, `typeParameterToDeclaration` and `indexInfoToIndexSignatureDeclaration` return
node builder output as encoded nodes (the five single-node requests join `isSourceFileResponseMethod`, so a batch
sends them as base64; the type parameter list is an array of `{ data }` objects). Go adds the `proto.go` constants,
unmarshalers and params structs, the `session.go` cases with `handleSignatureToString` and `handleSymbolToString`, a
new `checker_serialization.go` with the other handlers and their client errors (a predicate kind out of range, an
identifier predicate without a parameter name, a non-assertion predicate without a type, a declaration that is not
an index signature with one parameter, a type that is not a type parameter), the exported checker entry points in
`printer.go` (`TypePredicateToStringEx` and six node builder wrappers) and `NewTypePredicate` / `NewIndexInfo` in
`types.go`; the SDK gains the methods (sync, async and generator forms), the `SymbolFormatFlags` enum and 18 sync and
async API tests plus generator parity cases.

tsrs follows it. `tsrs_checker` gets `type_predicate_to_string_ex_exported`, `symbol_to_entity_name`,
`symbol_to_expression`, `symbol_to_parameter_declaration`, `symbol_to_type_parameter_declarations`,
`type_parameter_to_declaration` and `index_info_to_index_signature_declaration` on `Checker` (`printer.rs`; the
`NodeBuilder` method for type parameter lists becomes crate-visible) and the free functions `new_type_predicate` and
`new_index_info` (`types.rs`). These are new entry points only: nothing in a compile calls them, so type creation,
caching and order are unchanged. In `tsrs_api`, the `checker_serialization.go` handlers are in the new
`checker/handlers_serialization.rs`, one function per Go handler in Go's order, and `signature_to_string` /
`symbol_to_string` sit after `type_to_string` in `handlers_types.rs`, as in `session.go`; `dispatch.rs`, `batch.rs`'s
source-file response list, `methods.rs` (199 methods, the nine checker-owned and `Partial`), `PARAMS_TYPES`,
`paramfields.rs` (by hand, Go's field order and pointer fields) and the coverage table (the rows `Tested`) follow
`proto.go` at this commit. As for entries 97 and 188, `tools/port/generated.mjs` refuses to run while ts-ref is ahead
of the pin, so the inventory step was done by hand and the generated header keeps naming the Cargo pin. One
representation difference: Go's `TypePredicate` keeps the client's `parameterIndex` as an int32, tsrs stores Go's -1
as `None`, so a negative index becomes `None`; printing never reads it. The SDK copy is synced (212 files; new
`enums/symbolFormatFlags.{js,d.ts}`, whose values match `tsrs_checker::SymbolFormatFlags`; no tsrs patch touched).
Upstream's `generate-enums.ts` and `enum_values_generated.go` have no tsrs counterpart. `docs/NODE_API.md`'s matrix has
the nine rows (199 methods, checker 140) and `docs/COMPATIBILITY.md`'s Node API row names the methods.
`npm/sdk/METHODS.md` and the recorded-run counts are redone at the pin move. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: upstream adds no Go test. The new
`crates/tsrs_api/tests/integration/checker_serialization_test.rs` runs upstream's nine sync API tests through a real
MessagePack session (nodes decoded with `tsrs_api_codec` for their kind and printed with `printNode`, as the client
does) plus Go's client errors, and passes with the other 166 `tsrs_api` integration tests; the `tsrs_checker` tests
(25), warnings-denied Clippy on both crates, `tools/gen-check.sh` (9 generators up to date), the source lint and
`sync-upstream.mjs --check` pass. Upstream's Node API suites at this commit (`run-upstream.mjs --suite all
--source-commit`, no trace) pass 1,081 of 1,084 tests with 3 todo on both the source-built Go oracle and a dev build
of tsrs, including the 18 new ones. A scratch probe through the pinned sync client sent 347 requests to both servers
(the symbol requests over nine symbols with five node builder flag sets, with and without a location, signatures of four
kinds under seven format flag sets, 17 built predicates, index infos with and without a declaration, and bad
handles, kinds and declarations): every answer is the same, node encodings byte for byte, and Go panics on none of
them. No compiler fixture or baseline changes, so the gate should show no conformance pass-list change, and with
`--node-api` the 18 new tests passing on both binaries. Gate: `g193-6d76d1307`, or the next gated entry's; results in
the batch 6 gate table at the end of this file.

### 194. `89aecc903e` — Diagnostic utility APIs

Upstream `89aecc903e0532e44a51c5c876d29e1843da9e66` (#65587) adds two diagnostic helpers to the JavaScript API, both
in the client: `sortAndDeduplicateDiagnostics` (new `packages/typescript/src/api/diagnosticUtils.ts`) returns a sorted
copy of diagnostics without exact duplicates (file name, range, code, category, source, text, then message chain shape
and contents and related information), and `flattenDiagnosticMessage` (`diagnosticFormatter.ts`) becomes exported;
the sync and async entry points re-export both. Upstream adds four tests to `test/diagnosticFormatter.test.ts`. No Go
code changes.

The SDK copy is synced with `sync-upstream.mjs` (213 files; new `src/api/diagnosticUtils.ts`; no tsrs patch touched).
The new module is reached through the existing `sync` and `async` exports, so `npm/tsrs/package.json` needs no
change. Nothing in tsrs's API server takes part: both helpers work on diagnostics the client already has, and the
server's diagnostics requests are unchanged. No Rust code changes; no deviation from Go. The published pin is
unchanged.

Validation, on the dev box with `ts-ref` at this commit (`tsc/` is unchanged from entry 193, so the Go oracle built
there is this commit's): `test/diagnosticFormatter.test.ts` is not in the Node API runner's suites (it runs the
`test/sync`, `test/async` and parity directories), so it was run directly in the runner's work trees, where it passes 7
of 7 tests against both the Go oracle and a dev build of tsrs (the three that spawn a server included). The runner's
suites (`run-upstream.mjs --suite all --source-commit`, no trace) still pass 1,081 of 1,084 tests with 3 todo on both,
and `sync-upstream.mjs --check` (213 files) passes. No compiler fixture or baseline changes, so the gate should show no
conformance pass-list change, and with `--node-api` the SDK copy at this commit. Gate: `g194-89aecc903`, or the next
gated entry's; results in the batch 6 gate table at the end of this file.

### 195. `c8a00cbd28` — Export existing JSDoc helpers

Upstream `c8a00cbd28fa791dd0bc3d2dc96d837fb049a756` (#65588) exports three JSDoc helpers the JavaScript API's AST
package already had: `isJSDocLinkLike` (`packages/typescript/src/ast/is.ts`, now a type guard for the three link
kinds), and `getJSDocParameterTags` and `getJSDocTypeParameterTags` (`ast/jsdoc.ts`, now returning readonly arrays).
Upstream adds four `test/sync/ast.test.ts` cases. No Go code changes.

The SDK copy is synced with `sync-upstream.mjs` (213 files; no tsrs patch touched). These helpers walk trees the client
has already decoded, and the files they change are hand-written (tsrs's AST and codec generators read only
`tools/scripts/tsc/ast.json`, which this commit does not touch), so tsrs's server and generators need nothing. No Rust
code changes; no deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit (`tsc/` is unchanged from entry 193, so the Go oracle built
there is this commit's): upstream's Node API suites (`run-upstream.mjs --suite all --source-commit`, no trace) pass
1,085 of 1,088 tests with 3 todo on both the Go oracle and a dev build of tsrs, the four new JSDoc helper tests
included. `tools/gen-check.sh` (9 generators up to date) and `sync-upstream.mjs --check` (213 files) pass. No compiler
fixture or baseline changes, so the gate should show no conformance pass-list change, and with `--node-api` (entries
193-195) the 22 new tests passing on both binaries. Gate: `g195-c8a00cbd2`; results in the batch 6 gate table at the
end of this file.

### 196. `f5a247c0ca` — Checker query APIs

Upstream `f5a247c0ca4e85f1f6ed304c71f149c9f6b3290e` (#65589) gives JavaScript API clients six more checker queries:
`getRootSymbols` (the declared symbols behind a union, intersection or mapped property), `getTypeArgumentsForResolvedSignature`
(the type arguments a resolved signature was instantiated with, `[]` for one that was not, also as
`Signature.getTypeArguments()`), `getTypeOfAssignmentPattern` (the source type of an object or array literal that is a
destructuring assignment target), `getSymbolsOfParameterPropertyDeclaration` (a constructor parameter property's
parameter and property symbols), `isValidPropertyAccess` and `isOptionalParameter`. Go adds the `proto.go` constants,
unmarshalers, `IsValidPropertyAccessParams` and `ParameterPropertySymbolsResponse`, the `session.go` handlers with
`isSupportedAssignmentPattern` (a pattern must be the left side of an `=` assignment or a for-of initializer, directly
or nested in such a pattern), invalid-request errors for a node of the wrong kind, and in `services.go`
`IsOptionalParameter`, `GetTypeArgumentsForResolvedSignature` (the signature's mapper applied to its target's type
parameters) and an exported `GetTypeOfAssignmentPattern`. The SDK gains the methods and 16 sync and async API tests plus
generator parity cases.

tsrs follows it. `tsrs_checker`'s `services.rs` gets `is_optional_parameter_exported`,
`get_type_arguments_for_resolved_signature` and `get_type_of_assignment_pattern_exported`; the internal
`get_type_of_assignment_pattern`, which an earlier tsrs change had made public for the API's
`getPropertySymbolOfDestructuringAssignment` handler, is crate-visible again and that handler calls the new wrapper.
These are new entry points only (the type argument instantiation happens only for an API request), so type creation,
caching and order in compiles are unchanged. In `tsrs_api`, the six handlers and `is_supported_assignment_pattern`
follow Go's order in `handlers_types.rs` after `signature_parameter_at` (Go's `handleGetTypeParameterAtPosition`);
`dispatch.rs`, `methods.rs` (205 methods, the six checker-owned and `Partial`), `PARAMS_TYPES`, `paramfields.rs` and
the coverage table (the rows `Tested`) follow `proto.go` at this commit, as for entry 193. Go's new errors are
`ErrInvalidRequest`s that handlers return after the params decoded; core's dispatch used to report every checker
invalid request except one (`invalid number literal value`) as a params unmarshal error (`failed to unmarshal
*api.<Type>: json: ...`), so `checker/json.rs` now lists these handler errors (`is_handler_invalid_request`) and
`session.rs` reports them as Go does. No deviation from Go. The SDK copy is synced (213 files; no tsrs patch touched).
`docs/NODE_API.md`'s matrix has the six rows (205 methods, checker 146) and `docs/COMPATIBILITY.md`'s Node API row
names the queries. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: upstream adds no Go test. The new
`crates/tsrs_api/tests/integration/checker_query_test.rs` runs upstream's eight sync API tests through a real session
(nodes named by request handles from the codec's node index table) plus Go's invalid-request answers, and passes with
the other 175 `tsrs_api` integration tests; the `tsrs_checker` tests (25), warnings-denied Clippy on both crates,
`tools/gen-check.sh` (9 generators up to date), the source lint and `sync-upstream.mjs --check` pass. Upstream's Node
API suites at this commit (`run-upstream.mjs --suite all --source-commit`, no trace) pass 1,101 of 1,104 tests with 3
todo on both the Go oracle built at this commit and a dev build of tsrs, including the 16 new ones. A scratch probe
through the pinned sync client ran 6,367 cases on both servers: the six queries on every node of a 40-line file
(isValidPropertyAccess with 11 names; root symbols of every node's symbol; type arguments of every call's resolved
signature and of unresolved signatures), plus bad handles; every answer is the same, and Go panics on none of them.
Nothing the language service runs changes, so the gate's Fourslash run should match the previous one; no compiler
fixture or baseline changes, so no conformance pass-list change; with `--node-api`, the 16 new tests passing on both
binaries. Gate: `g196-f5a247c0c`; results in the batch 6 gate table at the end of this file.

### Pin move — `typescript@7.1.0-dev.20261120.1`

The batch ends on the published nightly `typescript@7.1.0-dev.20261120.1`, whose `gitHead` is
`f5a247c0ca4e85f1f6ed304c71f149c9f6b3290e` (entry 196), and moves the published pin to it, as batch 5's pin move did.
Cargo's `[workspace.metadata.typescript]` (version, commit and nightly), the root and `npm/` TypeScript dev
dependencies, `bench/projects.json`'s `tsgo` and `reference` (no recipe changed) and the two files
`tools/gen-release-version.mjs` writes from Cargo (the release stamp in `crates/tsrs_execute/src/release_generated.rs`
and the `.tsbuildinfo` build identity in `crates/tsrs_incremental/src/release_generated.rs`) now name it;
`tools/gen-check.sh` (9 generators) changes nothing else. The lockfile resolves the nightly with its seven native
packages; their integrities match the npm registry's, and a frozen install succeeds. No workspace manifest changes. The
SDK copy was last synced by entry 196 itself, at the pin, so `npm/tsrs/UPSTREAM.json` already names it. The sync
script's test list is curated, but each new upstream SDK test that runs the client against an `--api` server joined it
in the port that brought it (batch 1's two transport tests, source 109's `timingDump.test.ts`). What stays out is the
benchmarks other than `ast.bench.ts` and the WebAssembly test, for the reasons the script and batch 1's notes give,
and `version.test.ts`, which checks the package's version module against the compiler's `--version`. Entry 183's
`test/sync/timing.test.ts` is such a test (a nested request from a file system callback during `createSnapshot`), so
this commit adds it to the list: `sync-upstream.mjs --source-commit` at the pin copies it with the usual package-name
edit and records it in `UPSTREAM.json`, and `sync-upstream.mjs --check` matches its 214 files. It passes on both
servers in the SDK run below. `tools/port/generated.mjs --write` changes only the API inventory header; at the pin
the tool writes the option declarations and tsconfig fixtures that are committed, and its inventory check passes:
`proto.go` has 205 methods, and the 15 this batch adds (entries 193 and 196) are already classified (`Tested`, checker
lane). The root package version stays `7.1.0-beta.tsrs9`. Documents that name the current pin follow it
(COMPATIBILITY, DEFAULTS, EMIT, LSP, NODE_API, NODE_API_VALIDATION and the codec and transport Node test oracles); the
README files that name it (npm, codec and checker lane) are updated in a separate commit. COMPATIBILITY's Node API
row, NODE_API and NODE_API_VALIDATION now cite the SDK run below (1,137 tests, 198 of 205 methods), NODE_API's coverage
matrix calls its 205 methods the pinned protocol, and NODE_API_VALIDATION's inventory reads 205 constants.
COMPATIBILITY's content-mapper counts stay: all 61 content-mapper Fourslash groups pass at the pin, and no
content-mapper fixture changes in this batch.

Version string: Go's source default is still `7.1.0-dev` at the pin (`tsc/internal/core/version.go` does not change in
this batch), so `crates/tsrs_core/src/version.rs` keeps it. The handcrafted module resolver oracle
(`tools/oracle/module/main.go`) was built at the pin and rerun on its 18 scenarios: its output equals the committed
`crates/tsrs_module/testdata/oracle/expected.jsonl` byte for byte, and the 53 `tsrs_module` tests pass. Entry 184's
Windows path change is in `nativepath/realpath_windows.go`, which a Linux oracle build does not compile. The LSP
protocol and its JSON-RPC errors change in this batch (entries 157 and 178), so the protocol codec oracle
(`tools/oracle/lsproto`) was rebuilt at the pin. It compiles unchanged, and its type registry regenerates unchanged
(569 types). At the pin Go gives the committed answers for all 6,872 `oracle.txt` inputs, apart from json/v2's
per-process choice between "cannot unmarshal" and "unable to unmarshal" (3,131 lines), which the test already ignores;
`filename.txt` is unchanged; and a fresh recording at the pin (6,829 lines, not committed, since a new recording
reshuffles its random cases) passes the three `tsrs_lsproto` oracle tests. Entry 189's content mapper types come from
`tools/gen-contentmapper`, one of gen-check's generators, which is up to date at the pin. The test runner oracle
(`tools/oracle/testrunner/main.go`) does not build at the pin (`tsoptions.CommandLineOption` no longer has its
`Affects*` fields, and `tspath.GetNormalizedAbsolutePath` takes a rooted directory path); it fails the same way at
batch 5's pin, so it was already broken before this batch, and it is left as it is. Entry 174 changes a standard
library file (`lib.esnext.temporal.d.ts`); tsrs's libraries hash the same as the new nightly's.
`build-published.mjs` builds a `noembed` CLI that reports `Version 7.1.0-dev.20261120.1 (tsrs 7.1.0-beta.tsrs9,
microsoft/TypeScript@f5a247c0ca4e)`, and `version-check.mjs` passes against the published compiler (tsbuildinfo
`version`, `typesVersions` selection, version and source stamps, library hash).

Benchmark oracle snapshots: `tsrs_determinism snapshot` rewrote all 22 from the published nightly's Go compiler
(`@typescript/typescript-linux-arm64@7.1.0-dev.20261120.1`, on a Linux arm64 machine with all 22 catalog projects
already prepared), in CI's work directory (`/home/runner/work/_temp/determinism-work`) for the reasons batch 1's pin
move gives. The prepared catalog was linked there file by file (no file in it changed during the runs), and the 32
absolute symlinks xstate's install makes were pointed at the copy. All 22 cases passed. Every snapshot changes
`typescript_commit` and the reference provenance (version, native version, binary hash), and 19 change nothing else.
Three lose diagnostics, each to one of this batch's two upstream reverts; every other diagnostic and their order stay
the same. mikro-orm loses its nine TS5088 errors ("references a type with a cyclic structure which cannot be trivially
serialized") and keeps its two TS2883 errors and exit status 2: entry 177 reverts the change that reported them.
next-packages-next loses two TS7031 errors (`Binding element 'scroll' implicitly has an 'any' type.` in
`packages/next/src/shared/lib/router/adapters.tsx`) and keeps its TS2578 and exit status 2, and supabase-studio loses
all nine of its TS7031 errors (`Binding element 'className' implicitly has an 'any' type.`), so its exit status goes
from 2 to 0: entry 166 reverts "Align object binding defaults with arrays". Go's `tsc` built at each side of the two
reverts confirms it: built at entry 165's commit it reports the TS7031 errors on both projects, and built at entry
166's it does not; built at entry 176's commit it reports the nine TS5088 errors on mikro-orm, and built at entry 177's
(and at the pin) it does not. On the same machine a `ci`-profile build of this commit passes `tsrs_determinism check`
against the new snapshots in all 528 cases (all 22 projects, every assignment, checker count and repetition), so tsrs
matches Go on all three projects after the reverts.

Node API: the published oracle was installed with `tools/lib/typescript-reference.mjs --install-oracle`, the step
`setup.sh --published-reference` runs once ts-ref is ready (as at the earlier pins, setup.sh itself does not handle this
linked-worktree checkout); the upstream client's dependencies were already installed from upstream's lockfile, which
this batch does not change. On Linux the upstream and parity suites, 1,104 tests in 22 files (1,044 at batch 5's pin;
this batch's entries add 60), give 1,101 passes and 3 todos on both the published Go compiler and the nightly-stamped
tsrs, with no failures and no skips. The soft mismatches are those of batch 5's pin: on tsrs, the unported profiling
requests and the two oversized-payload transport cases, and on both servers the buildinfo `version` batch 1's pin
move explains (the golden keeps the source-built server's `7.1.0-dev`). No golden changed or was re-recorded.
`method-coverage.mjs --require-pass` against the published Go compiler and the nightly-stamped tsrs (given by its
resolved path, as before) passes 1,137 of 1,137 SDK tests on both (1,072 at batch 5's pin; this batch's SDK tests and
the newly copied timing test add 65), with responses for 198 of 205 methods on both: all 15 new methods get successful
responses, the same 7 methods as before get none, and every method's response counts are the same on both servers.
`npm/sdk/METHODS.md` is regenerated (its header, the counts and the 15 new rows change).

Known Node API differences, unchanged: a fresh recording of the checker lane's Go probe at the pin (`regen.sh` with a
clean TypeScript checkout at `f5a247c0c`, kept out of the tree) was put in place of the committed goldens, with the
override files emptied, and the `tsrs_api` tests run against it. The probe and flags tests pass, and the shape test
differs in exactly the same 15 of 84 responses as before (14 wrong-kind requests answered with `panic: Invalid type
cast`, and `getSymbolAtPosition` without `file` with `panic: path must not be empty`), which keep tsrs's earlier
answers as `docs/NODE_API.md` lists. So the committed goldens, including their override files, still match Go at the
pin everywhere else.

Fourslash: `tools/go-fourslash/run.mjs` extracts its Go tests at the Cargo pin, so this commit is where tsrs's
Fourslash runs pick up the batch's new Go tests. The full suite at the pin, run once against the `dev`-profile
Fourslash server built from this commit, has 4,610 groups: 4,201 pass, 409 are skipped and none fail (4,199 passed and
409 were skipped at batch 5's pin). Compared group by group with the pass list of batch 5's pin gate, nothing is lost,
and the two new passes are the batch's two new Go tests, entry 172's
`TestCompletionForStringLiteralUrlQueryOrFragmentNoCrash` and entry 179's
`TestCodeFixMissingTypeAnnotationOnQualifiedObjectSpread` (entry 179 also edits `TestQuickInfoForGenericPrototypeMember`,
which still passes). No Go fourslash test is renamed or deleted in this batch. The gates of those entries had already
run them with the Go tests taken from ts-ref (`g196` gives the same 4,201 and 409 and the same pass list). All 61
`ContentMapper` groups pass.

Checked on a Linux arm64 machine (this commit, ts-ref at `f5a247c0c`): `tools/gen-check.sh` (9 generators),
`generated.mjs --check` and `sync-upstream.mjs --check` report no stale output; the dev CLI, test runner, determinism
task, Fourslash server and `noembed` nightly-stamped CLI build; `cargo check -p tsrs_wasm -p tsrs_lint --lib --target
wasm32-wasip1` with the nightly version stamp passes; the `tsrs_core` (164), `tsrs_execute` (40), `tsrs_api_transport`
(38, including the pinned Node client round trip), `tsrs_module` (53), `tsrs_tsoptions` (86), `tsrs_api` (183,
including the method inventory and the pinned Go differential), `tsrs_incremental` (32) and `tsrs_lsproto` (42) tests
pass, as do `tsrs_cli`'s two build-identity tests; and the nightly's JavaScript client decodes tsrs's codec encodings
like the Go server's (19 encodings, 2,687 lines, no mismatch). Checked locally on macOS: the source lint, the script
check, a frozen install and `git diff --check`. Not run: the packed-package consumer smoke test, for the reason batch
1's pin move gives. Gate: `g197-prefinal` and `g197-fastbase`; results below.

`g197-prefinal` gated this commit together with the README commit and the review fixes below, before they were
squashed into their entries (the same tree), and passed every stage except the known items in the gate table:
14,060 passes in Go history with no failure in any baseline, 14,042 with `--fast`, no pass lost apart from the 26
fixtures entry 190 renamed, regressions, source lint, generated code (9 generators), Clippy, workspace 1,777, scenarios
737 of 767 with none lost, Fourslash 4,201 with none lost and none failing, the SDK copy at `f5a247c0c`, and the Node
API suites 1,101 of 1,104 on Go (built from ts-ref) and on tsrs. `g197-fastbase` then gated the branch with entry
190's fast-mode baselines (`testdata/fast-baselines`) and passed every stage: 14,049 passes with `--fast` and no
failure, Go history unchanged, 16 baselines gained and none lost.

### Batch 6 gate table

From this batch on, the full gate runs every few entries and on entries that touch type creation, caching or
instantiation, instead of on every entry. To save time the batch was ported in up to three branches at once: the main
one, a second one for entries that touch no Go file the main one touches (153, 157, 162, 172, 176, 178, 180, 184, 185,
186, 187, 190, 191, 192), and a third for entry 189. The branches were then replayed onto one branch in upstream order
(only this notes file and the SDK manifest needed merging), and later gates ran on the joined branch. Gate labels name
the commits as they were gated. Porters built and tested on a Linux arm64 machine; the gates ran on a second one. Its
first run, `b6-base-8c696b9a` (batch 5's last commit, the same tree as `main`), reproduced batch 5's results: 13,790
passes in both histories, workspace 1,719, scenarios 737 of 767, Fourslash 4,199, and Node API 1,041 of 1,044 on Go and
tsrs. Each gate builds the commit with the `ci` profile, runs the full conformance suite in Go history and fast mode with
ts-ref at the gated entry's upstream commit, and compares all twelve pass lists with an earlier passing gate; then
regressions, source lint, generated code, Clippy, workspace tests, Go's tsc/tsbuild/watch scenarios, and Fourslash and
the Node API suites where flagged. The second branch's gates ran with ts-ref at batch 5's upstream commit, the upstream
state its code matched; its entries' own new upstream tests were run by the porters and again by the joined gates.

| Gate | Entries | Passes (Go / fast) | Pass lists | Other stages |
| --- | --- | ---: | --- | --- |
| `g161-aacfe8541` | 152, 154-161 (main) | 13,792 / 13,792 | +12 | workspace 1,720; Fourslash 4,199; Node API 1,043/1,046 |
| `g165-0f7a53788` | 163-165 | 13,794 / 13,794 | +16 | workspace 1,721; Fourslash 4,199; Node API 1,043/1,046 |
| `g166-e1ae04d26` | 166 | 13,794 / 13,794 | unchanged | |
| `g167-e086ad3b8` | 167 | 13,798 / 13,798 | +16 | |
| `g168-19b6a60f6` | 168 | 13,798 / 13,798 | unchanged | |
| `g174-01f410827` | 169-171, 173, 174 | 13,802 / 13,802 | +32 | Fourslash 4,199, plus entry 172's new test failing (not on this branch yet); Node API 1,043/1,046 |
| `g175-a2fcfdeb2` | 175 | 13,804 / 13,804 | +16 | |
| `g177-f52bfa70b` | 177 | 13,804 / 13,804 | unchanged | |
| `g179-f47609967` | 179 | 13,805 / 13,805 | +8 | Fourslash 4,200 (+1), plus entry 172's test as above; Node API 1,043/1,046 |
| `g183-c30d3f9ff` | 181-183 | 13,805 / 13,805 | unchanged since `g179` | workspace 1,722; Node API 1,047/1,050 |
| `g188-5440a4cc3` | 188 | 13,805 / 13,805 | unchanged | workspace 1,732; Node API 1,063/1,066; the 5 new fixtures of entries 186-187 crash here because those fixes were on the second branch |
| `g162-3898ae100-r2` | 153, 157, 162 (second) | 13,790 / 13,790 | unchanged | workspace 1,734; Fourslash 4,199 |
| `g184-f142b34d6-r2` | 172-184 (second) | 13,790 / 13,790 | unchanged | workspace 1,737; Fourslash 4,199 |
| `g192-join` | 152-192, joined | 14,060 / 14,042 | 208 renamed, +2,182 | workspace 1,754; Fourslash 4,201; Node API 1,063/1,066 |
| `g195-c8a00cbd2` | 193-195 | 14,060 / 14,042 | as `g192-join` | workspace 1,763; Node API 1,085/1,088 |
| `g196-f5a247c0c` | 196 | 14,060 / 14,042 | as `g192-join` | workspace 1,771; Fourslash 4,201; Node API 1,101/1,104 |
| `g197-prefinal` | pin, review fixes | 14,060 / 14,042 | as `g192-join`, +2 | workspace 1,777; Fourslash 4,201; Node API 1,101/1,104 |
| `g197-fastbase` | 190's fast-mode baselines | 14,060 / 14,049 | +16 | workspace 1,777 |

Node API counts are the same on Go (built from ts-ref) and tsrs at every gate that ran them (3 upstream `todo` tests).
From `g192-join` on, the 208 entries missing from the earlier pass lists are the 26 fixtures that entry 190's upstream
commit gave `@checkOrder` variants; every one of their variants passes in the same list. The fast history passes 18
fewer than Go history up to `g197-prefinal`: 11 check-order variants that Go also skips when files are checked in
parallel, and the 7 fast-mode failures entry 190 describes, which `g197-fastbase` compares with fast mode's recorded
output, leaving the 11 skips. `g192-join` to `g196` also failed `checkOrderSpreadCycle(checkorder=isolated)`
in `.types` and `.symbols`, which entry 190's review fix (declaration diagnostics in Go's file order) resolves.

### Batch 6 catalog check

Release builds on one AWS m8g.8xlarge, all 22 benchmark catalog projects (`-p <project> --noEmit --incremental false
--pretty false`). The gated code (entry 196 with the review fixes; the pin commit changes only metadata) prints
byte-identical diagnostics and exit codes to the published Go compiler `typescript@7.1.0-dev.20261120.1` on all 22
projects, both in default mode and with `--fast`; the same held at entry 192, right after the branches were joined,
and at entry 196 before the review fixes, with identical counts at all three. Compared with batch 5's last check, no
project's Types or Instantiations gap to Go widens. Every Types gap narrows: webpack from -1.84% to -0.42%
single-threaded and from -2.62% to -0.46% with four checkers, playwright, vscode and Compiler by 0.3 to 0.45 points,
the others by up to 0.2. Instantiations gaps don't move. Symbols equal Go's on 21 projects; lobehub has 2 fewer
single-threaded and 5 fewer with four checkers, as at batch 5.

Three projects' output changes against `main`, each now matching Go: supabase-studio loses 9 TS7031 errors and exits
0, and next-packages-next loses 2 (entry 166's revert); mikro-orm loses 9 TS5088 errors (entry 177's revert). Against
`main`, entry 196 runs -0.20% instructions (geometric mean; mui-docs -0.80% to next-root +0.08%) and -0.06% peak RSS in
default mode, and -0.20% instructions and -0.01% peak RSS with `--fast`; no project is slower by more than 0.09%. The
review fixes change watch, the language server, API printing, content mappers and declaration diagnostics, none of
which a `--noEmit` check reaches.

### Batch 6 review

An independent review compared each commit with its Go commit. It found both reverts (166, 177) and the checker
ports (168, 175, 191, 192) faithful, and reported 1 high, 4 medium and 8 low findings. Fixed in their entries: `--watch`
no longer drops an update whose file kept its modification time, and treats a new directory the way Go does (162);
the content mapper's integer fields reject `1.0` and `1e0` like Go (189); the stale-completion fallback echoes the
client's numbers exactly (178); the printer no longer copies synthetic comments to test for a newline (188); and the
output map is pruned in place (162). Entry 190's notes also record that tsrs collected declaration diagnostics in
program order where Go goes last file first, which `checkOrderSpreadCycle(checkorder=isolated)` exposed; that is fixed
too. Left as a follow-up change: fast mode can move a file to another checker after type queries or emit ran on its
own checker (the test runner keeps check-order tests on their checkers meanwhile), check-order fuzzing keeps every
trial's program alive, `--checkers 1` skips three fixtures, and the noCheck diff can split an unanchored gap
differently from Go. Not changed: Czech messages stay unused because tsrs ignores `--locale`, as documented before
this batch (185); a decoded API node keeps one synthetic position, so -3 re-encodes as -1 (181); and kqueue's removal
pass stays quadratic in the number of affected watches (153).

## Batch 7: `7.1.0-dev.20261120.1` → `7.1.0-dev.20261202.1`

### 197. `779cf755f7` — Use the built-in Actions token for three workflows

Upstream `779cf755f75a43e4ad4916fea56cb474e1f46db6` (#65604) drops the Azure sign-in and the GitHub App token minted
through Key Vault from three GitHub Actions workflows (`close-issues.yml`, the comment-posting job of `pr-build.yml`
and `tag-vscode-typescript.yml`) and gives each the built-in `github.token` with the job permissions it needs instead
(`issues: write`; `issues: write` and `pull-requests: write`; `contents: write`). Only those three workflow files
change. tsrs has no copy of these workflows (its own workflows mint no Azure or Key Vault tokens), so nothing
applies. The upstream `tsc/` tree (`2044bb5c90ac`) and `packages/typescript/` tree (`f23bbf9c6b15`) are identical
before and after the commit, so no compiler, SDK, fixture or generated input changes. This is an evidence-only entry
and the commit gets no gate of its own; the next gate covers this commit's upstream tree. The published pin is
unchanged.

### 198. `d0f15bd676` — Preserve this binding in wrapped private member calls

Upstream `d0f15bd67685e40f584a84311dabf649f664b864` (#65602) keeps `this` bound when a private member call or tagged
template is wrapped in parentheses, a non-null assertion, a type assertion or `satisfies`, as in `(this.#method)()`
or ``this.#method!`x` ``. When private names are downleveled, `visitCallExpression` and
`visitTaggedTemplateExpression` (`transformers/estransforms/classfields.go`) only recognized a bare property access,
so such a call lost its receiver and ran with `this` undefined. Both now look through the outer expressions
(`SkipOuterExpressions` with `OEKAll`) to find the private property access, build the call binding from it, and put
the parentheses back around the visited target with `RestoreOuterExpressions`, which emits
`(__classPrivateFieldGet(this, ...)).call(this)`. Upstream extends four fixtures (`privateNameAccessorsCallExpression`,
`privateNameFieldCallExpression`, `privateNameMethodCallExpression`, `privateNameStaticMethodCallExpression`) with
the wrapped forms; their JavaScript, types and symbols baselines change.

tsrs follows in `visit_call_expression` and `visit_tagged_template_expression`
(`crates/tsrs_transformers/src/estransforms/classfields_1.rs`). No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the four changed fixtures pass all their baselines in Go
history and in fast mode (source-map baselines are skipped, as they have no source maps); before the change their
JavaScript baselines failed. On 1,192 variants matching private name, class field, decorator, static block, optional
chain, tagged template and `super` fixtures, run before and after the change in both modes with all baselines, the
only difference is those four JavaScript baselines moving from fail to pass, with no failure in either run. The
`tsrs_transformers` tests, warnings-denied Clippy on the crate and `cargo fmt --check` pass. Gate: `g198-d0f15bd67`,
or the next gated entry's; results in the batch 7 gate table at the end of this file.

### 199. `1d0c7e9702` — Fix enum crash when namespace and enum share a name

Upstream `1d0c7e9702df8e32b52aa1df135165f268cf4085` (#64743) fixes a crash on an enum member initializer that reads an
element of its own merged enum, `namespace E { export class C {} } enum E { D = E["C"] }`: the export `C` is a class,
not an enum member, and `evaluateEntity` (`checker/checker.go`) evaluated it as one, so reading the enum member value
of a class declaration panicked. The element-access branch now evaluates the export only when it has
`SymbolFlagsEnumMember`, so `E["C"]` is a computed, non-constant member and the check reports TS18033 ("Type 'typeof
C' is not assignable to type 'number' as required for computed enum member values."). Upstream adds the compiler
fixture `enumMemberListModuleBlock.ts`.

tsrs follows in `evaluate_entity` (`crates/tsrs_checker/src/checker_12.rs`) with the same flag test. No deviation from
Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: `enumMemberListModuleBlock` passes its errors, `.types`,
`.symbols` and `.js` baselines in Go history and in fast mode, and crashes in both without the change. The 323 test
variants matching `enum` (case-insensitive) pass every baseline they have in both modes, and the 25 `tsrs_checker`
integration tests and warnings-denied Clippy on `tsrs_checker` pass. The gate should gain `enumMemberListModuleBlock`
in the errors, types, symbols and JS pass lists of both histories and lose nothing. Gate: `g199-1d0c7e970`, or the
next gated entry's; results in the batch 7 gate table at the end of this file.

### 200. `eb745b1f69` — Fix flaky fanotify cross-watcher test

Upstream `eb745b1f69cb2561bcba7784da5e4ef37c04a715` (#65609) makes one Go test less flaky:
`TestFanotifyCrossWatcherSameFs` (`fswatch/fanotify_linux_test.go`) now waits until watcher A reports the update of
the file it wrote (`expectContains`) instead of requiring exactly that one event within a fixed window. Only that test
file changes; no compiler, watcher or `packages/typescript/` code does.

tsrs has no fanotify backend (`crates/tsrs_fswatch` documents `fanotify_linux.go` as not ported; Linux always uses
inotify, see entry 105), so the test has no tsrs home and nothing is ported: this is an evidence-only entry. The
published pin is unchanged.

Validation, on the dev box (Linux): the 42 `tsrs_fswatch` integration tests pass. The commit gets no gate of its own.

### 201. `f4eb8d73f0` — Fix various LS text insertion and quoting bugs

Upstream `f4eb8d73f005e77c6a8898ca051c86fb992b50ac` (#65608) fixes completion text that came out wrong or invalid
inside string literals, JSX attributes and import names. String-literal completions from types and properties now
escape the value for the literal's quote (taken from its `TokenFlagsSingleQuote` flag; the old code looked at the
value's first character), and path completions escape a file name containing the quote. A string completion inside a
JSX attribute string, which has no escape sequences, keeps the raw value, or is replaced by an expression container
(`{"a\"b"}`) when the value holds the quote, a possible character reference or a lone surrogate; literal completions
after `<Foo value=` insert a quoted value or `{1}`. `quote` writes each lone surrogate as a `\uXXXX` escape
(`mapLoneSurrogates`), `quotePropertyName` leaves a name unquoted only when it is a canonical number (`1e3` and `0x1`
get quoted), a non-identifier name in an import or export list is always quoted, module-name completions measure the
replaced fragment in the literal's source text when escapes make it differ from the value
(`getDirectoryFragmentRangeOfLiteral` with the new `scanner.GetStringLiteralSourceOffset`), string completions of
import and export specifiers resolve the module specifier instead of the declaration, and triple-slash reference
completions drop names containing the directive's quote. The checker's `isNumericLiteralName` moves unchanged to
`jsnum.IsNumericLiteralName`, and the node builder uses it where it spelled out the same test. Upstream adds 12
fourslash tests and un-skips `TestCompletionsJsxAttributeInitializer2`.

tsrs follows in `crates/tsrs_ls/src/string_completions.rs` (`convert_string_literal_completions`,
`convert_path_completions` with its new context token parameter, `jsx_attribute_string_can_contain`,
`jsx_expression_container_text`, `jsx_attribute_initializer_text`, `string_completion_quote_char`,
`get_directory_fragment_range_of_literal`, the specifier and triple-slash changes), `completions.rs` (the
`is_initializer` flag for `<Foo x=f`), `completions_2.rs` (`create_completion_item_for_literal`, the escaping at the
top of `create_completion_item`, `quote` for import and export names), `completions_3.rs` (`quote_property_name`;
its non-ASCII digit stand-in goes away with Go's `unicode.IsDigit`), `utilities.rs` (`quote`, `map_lone_surrogates`),
`tsrs_scanner`'s `get_string_literal_source_offset` (Go's -1 is `None`), and `tsrs_core`'s
`jsnum::is_numeric_literal_name`, which every checker caller now uses; `stringutil::is_surrogate` becomes public as
Go's `IsSurrogate` is. Lone surrogates are the WTF-8 sentinels tsrs already decodes with `decode_js_string_rune`, so
byte lengths and offsets match Go's. No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit and the Go fourslash tests taken from it: the 12 new tests and
`TestCompletionsJsxAttributeInitializer2` pass, and all 13 fail without the change; the whole Go fourslash suite
completes 4,622 groups with 4,214 passing, none failing and 408 skipped. The `tsrs_ls`, `tsrs_scanner` and
`tsrs_core` tests and warnings-denied Clippy on those crates and `tsrs_checker` pass. The checker change is a rename,
so conformance pass lists should not move; the next gate needs `--fourslash`. Gate: `g201-f4eb8d73f`, or the next
gated entry's; results in the batch 7 gate table at the end of this file.

### 202. `6417c48cdb` — AST predicate APIs

Upstream `6417c48cdb5b2bce30da73e03b5bf489d7a6b71f` (#65590) adds 31 node predicates to the JavaScript API's AST
package, all in the client: optional chains (`isOptionalChain`, `isCallChain`, `isPropertyAccessChain`,
`isElementAccessChain`, `isNonNullChain`, `isNullishCoalesce`), declaration and member groups (`isClassElement`,
`isTypeElement`, `isClassOrTypeElement`, `isObjectLiteralElement`, `isDeclarationStatement`, `isFunctionLike`,
`isIterationStatement`, `isParameterPropertyDeclaration`, `isAutoAccessorPropertyDeclaration`, `isRestParameter`),
binding patterns (`isEmptyBindingElement`, `isEmptyBindingPattern`), type-only imports and exports
(`isTypeOnlyImportDeclaration`, `isTypeOnlyExportDeclaration`, `isTypeOnlyImportOrExportDeclaration`,
`isPartOfTypeOnlyImportOrExportDeclaration`), `isPartOfTypeNode`, `isExternalModuleNameRelative` and a few more, with
the branded types they narrow to in `ast.ts`. Upstream adds `test/astPredicates.test.ts` (34 tests, three of which
parse files through an API server). No Go code changes.

The SDK copy is synced with `sync-upstream.mjs` (no tsrs patch touched). The predicates walk trees the client has
already decoded, and tsrs's AST and codec generators read only `tools/scripts/tsc/ast.json`, which this commit does not
touch, so tsrs's server and generators need nothing. As batch 6's pin move recorded, a new upstream SDK test that runs
the client against an `--api` server joins the sync script's copied-test list in the port that brings it, so
`test/astPredicates.test.ts` joins it here, with the edit `test/sync/ast.test.ts` already gets (its two
`tsserverPath` lines naming upstream's repo build are dropped, so the package's own binary resolution applies); the
copy now has 215 files. No Rust code changes; no deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit (Go oracle built from it): the Node API runner's suites
(`run-upstream.mjs --suite all --source-commit`, no trace) pass 1,101 of 1,104 tests with 3 todo on both the Go oracle
and a dev build of tsrs. The new test lives beside `test/sync` rather than in it, so the runner does not pick it up; run
directly in the runner's work trees it passes 34 of 34 on both servers, and the synced copy
(`npm/tsrs/test/astPredicates.test.ts` with `TSRS_BINARY`) passes 34 of 34 on both too. `sync-upstream.mjs --check`
(215 files) and the source lint pass. No compiler fixture or baseline changes, so the gate should show no conformance
pass-list change. Gate: `g202-6417c48cd`, or the next gated entry's; results in the batch 7 gate table at the end of
this file.

### 203. `01f1a759d9` — Remove vestigial `immediate` keyword

Upstream `01f1a759d92b19ea7024776da02358995d56a7ff` (#65612) drops `ImmediateKeyword` from the AST schema
(`tools/scripts/tsc/ast.json`) and the scanner's keyword table, so `immediate` scans as a plain identifier and every
syntax kind after `GetKeyword` (old 139 onwards) moves down by one. Nothing parsed it as a keyword (it sat among the
contextual keywords, which completions never offer), so no compiler or language service output changes, but the kind
numbers on the API wire do: Go's generated `kind_generated.go`, `ast_generated.go`, `decoder_generated.go` and
`enum_values_generated.go` and the SDK's `enums/syntaxKind.{js,d.ts}` and `ast.generated.ts` follow.

tsrs follows it. `tsrs_scanner`'s keyword table loses `"immediate"` (Go's perfect-hash multiplier stays valid, since
removing an entry cannot add a collision, and Go keeps it too). The generators regenerate the rest from `ts-ref`:
`tools/gen-ast/gen-flags.ts` rewrites `crates/tsrs_ast/src/kind.rs` (the variant, its name and the numbering from 139
on) and `crates/tsrs_api_codec/gen/gen-codec.ts` drops the kind from the codec's token arm and its coverage table (380
kinds); `gen-ast.ts` changes nothing else. The SDK copy is synced (no tsrs patch touched). As lesson (10) asks, tsrs's
encodings now use upstream's numbering, and the goldens that hold kind numbers are re-recorded from Go at this commit
(dev box): the `tsrs_api_codec` goldens (`oracle.mjs` with the SDK client built at this commit, and `goprobe.sh`) change
every server and client encoding and Go re-encoding, while Go's `printNode` text and `get_index.txt` stay the same; the
Node API parity goldens `ast.json`, `async-export-symbol.json` and `async-gaps.json` (`run-upstream.mjs --record` with
the Go oracle, filtered to those three files) change only kind numbers, each down by one. Node handles carry their
node's kind, so 9 of the 84 Go API session shape responses change: recorded with `regen.sh` from clean Go sources at
this commit and at its parent, they differ only in those handles, and the 9 responses at this commit are the new
override `go_shapes_01f1a759_kinds.jsonl`, read last in `session_tests.rs` (the 71 probe and 15 flags responses do not
change). `crates/tsrs_api/src/checker/README.md` does not list the new override file. No deviation from Go. The
published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: before the re-recordings, the old goldens failed seven codec
tests and the session shape test, and three parity tests on both the Go oracle and tsrs, identically; after them the
`tsrs_ast`, `tsrs_scanner`, `tsrs_parser`, `tsrs_api_codec` (19, one ignored) and `tsrs_api` (183) tests pass, as do
warnings-denied Clippy on the four touched crates, `tools/gen-check.sh` (9 generators up to date) and the one compiler
fixture that uses `immediate` as a name (`underscoreTest1`). Upstream's Node API suites (`run-upstream.mjs --suite all
--source-commit`, no trace) pass 1,101 of 1,104 tests with 3 todo on both the Go oracle built at this commit and a dev
build of tsrs. No baseline changes upstream, so the gate should show no conformance or Fourslash pass-list change.
Gate: `g203-01f1a759d`, or the next gated entry's; results in the batch 7 gate table at the end of this file.

### 204. `b96365b4ed` — Produce union types when instantiating generic contextual types

Upstream `b96365b4ed74a765dd2d4b6ccb810424acce1aef` (#65617) fixes return-type inference against a union contextual
type, as in `function f(): Ok<string[]> | Err<string> { return ok([]); }` with `declare function ok<const T>(value:
T): Ok<T>` (issue #64690): `inferTypeArguments` (`checker/checker.go`) now infers from the instantiated contextual
return type with `InferencePriorityReturnType` instead of `InferencePriorityNone`, so the candidates from each union
member combine into a union rather than failing to find a common supertype, and `instantiateContextualType` no longer
returns a return-mapper instantiation that came out `never`, keeping the uninstantiated contextual type instead (as
it already did for `any` and `unknown`). The `checkorder=typesfirst` variants of `contextualReturnArrayPatternCallback`
(which loses its TS2322 on `const text: string = value`, the callback parameter now `string` instead of `unknown`) and
`returnTypeInferenceNotTooBroad` (the `$ExpectType` literal types are kept) now match their default-order variants.
Upstream adds the compiler fixture `contextualReturnTypeInferenceUnions.ts`.

tsrs follows in `infer_type_arguments` (`crates/tsrs_checker/src/checker_05.rs`) and `instantiate_contextual_type`
(`checker_15.rs`) with the same priority and flag test. No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the 5 variants of `contextualReturnTypeInferenceUnions`,
`contextualReturnArrayPatternCallback` and `returnTypeInferenceNotTooBroad` pass every baseline they have in Go
history and in fast mode; without the change 2 fail their errors baseline and 3 their `.types` baseline in both
modes. The 1,777 variants matching `infer`, `contextual`, `generic`, `return`, `literal` or `widen`
(case-insensitive) pass every baseline they have in both modes, and the 25 `tsrs_checker` integration tests and
warnings-denied Clippy on `tsrs_checker` pass. The gate should gain `contextualReturnTypeInferenceUnions` and the
two changed `checkorder=typesfirst` variants in both histories and lose nothing. Gate: `g204-b96365b4e`, or the next
gated entry's; results in the batch 7 gate table at the end of this file.

### 205. `6a35a39b31` — Fix synthesized comment emission with comment flags

Upstream `6a35a39b31dd827ddea42db09dbedefbb45d81d4` (#64488) makes the comment emit flags (`NoLeadingComments`,
`NoTrailingComments`, `NoComments`) suppress only a node's source comments: synthesized comments attached through the
emit context are printed even when the flags are set. In `printer.go`, `emitLeadingSyntheticCommentsOfNode` and
`emitTrailingSyntheticCommentsOfNode` no longer return early on the flags (their `emitFlags` parameter stays, unused),
and `hasSyntheticLeadingCommentIntroducingNewLine` no longer ignores a `NoLeadingComments` node, so an operand whose
synthesized comment starts a new line is still parenthesized after `return`. No compiler baseline changes upstream.
Upstream adds two `printNode` tests each to the sync and async `test/{sync,async}/api.test.ts`.

tsrs follows it in `crates/tsrs_printer`: `emit_leading_synthetic_comments_of_node` and
`emit_trailing_synthetic_comments_of_node` (`printer_3.rs`) drop the flag checks and keep Go's parameter as
`_emit_flags`, and `has_synthetic_leading_comment_introducing_new_line` (`printer_2.rs`) asks only whether a synthetic
leading comment will emit a new line. The SDK copy is synced (no tsrs patch touched). No deviation from Go. The
published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the Node API suites (`run-upstream.mjs --suite all
--source-commit`, no trace) pass 1,105 of 1,108 tests with 3 todo on both the Go oracle built at this commit and a dev
build of tsrs, the four new tests included; tsrs built without the printer change fails both new sync tests. The 250
compiler and conformance fixtures whose names contain `comment` pass every baseline they have, the `tsrs_printer`
and `tsrs_api` tests pass, and warnings-denied Clippy on `tsrs_printer` passes. Upstream changes no baseline, so the gate
should show no conformance pass-list change. Gate: `g205-6a35a39b3`, or the next gated entry's; results in the batch
7 gate table at the end of this file.

### 206. `131c3d30c8` — Update localization files

Upstream `131c3d30c822ae044cfb5cc2dfe4cdb15fc5d6a4` (#65599) is an automated translation handback: each of the 13
locales' `<locale>.generated.json` gets its first translation of TS2884 "Interface '{0}' cannot extend type parameter
'{1}'" (added by entry 152), and the runtime `<locale>.json.gz` archives are regenerated with it, so Go's `--locale`
prints that message translated instead of in English. No compiler input, fixture or baseline changes.

tsrs keeps these files only as validated data (the compiler ignores `--locale`, and no Rust code reads them), and has
no generator for them. As in entries 41, 74, 89, 147 and 185 it copies the 26 changed files from upstream byte for
byte, and every file in `crates/tsrs_diagnostics/loc/` again matches upstream's `tsc/internal/diagnostics/loc/` blob
at this commit (`git hash-object`; upstream's `README.md` there is not copied, as before). The `--locale` row of
`docs/COMPATIBILITY.md` now names this commit as the source of the catalogs and archives;
`tools/gen-diagnostics/README.md` still names an older commit (README edits wait for a maintainer). No Rust code
changes. The translation stays unused, as the earlier handbacks' did: with `--locale de-DE`, Go prints TS2884 in
German and tsrs in English (the documented `--locale` difference). The published pin is unchanged.

Validation, with `ts-ref` at this commit: the locale check (`tools/gen-diagnostics/check_localizations.mjs`) validates
the 13 pairs against the 2,247 Rust diagnostics, the two importer unit tests pass, and on the dev box the 7
`tsrs_diagnostics` tests pass. Upstream changes no compiler input, fixture or baseline, so the gate should show
identical pass lists and a clean generated-code stage. Gate: `g206-131c3d30c`, or the next gated entry's; results in
the batch 7 gate table at the end of this file.

### 207. `8e8b07711a` — Resolution utility APIs

Upstream `8e8b07711ad3896eac4b717239a20834363c34c5` (#65591) gives JavaScript API clients three resolution requests:
`resolveTypeReferenceDirective` (a module resolver resolves a `/// <reference types>` name from a containing file, with
the same snapshot, in-progress snapshot, callback and static-entry layering as `resolveModuleName`; callbacks and static
entries only answer module names, so type references fall through to the resolver), `getEffectiveTypeRoots` and
`getTsBuildInfoEmitOutputFilePath` (both take `compilerOptions` and answer from `CompilerOptions.GetEffectiveTypeRoots`
and `outputpaths.GetBuildInfoFileName`, the latter `null` when there is no build info file). In `api/module_resolution.go`
the resolver lookup moves out of `handleResolveModuleName` into `moduleResolverForRequest` and the mode check into
`parseResolutionMode`, which both handlers call (the mode is now checked before the resolver is looked up), and
`handleResolveTypeReferenceDirective` rejects an empty name or containing file. In `module/resolver.go`,
`tryAddingExtensions` resolves a fully specified import of a content-mapper extension directly only when TypeScript
files are being looked up, so type reference directives and declaration-only lookups fall back to a `.d.<ext>.ts`
shim instead of returning the mapped source. Upstream adds Go tests `TestResolveTypeReferenceDirectiveRejectsInvalidRequests`,
`TestExtraExtensionTypeReferenceDirectives` and `TestExtraExtensionModuleFromTypeRoots`, and the SDK gains the methods
with 12 sync and async API tests and generator parity cases.

tsrs follows it. `tsrs_module`'s `try_adding_extensions` (`resolver.rs`) checks `self.extensions` for TypeScript before
treating the extension as extra. In `tsrs_api`, `module_resolution.rs` gets `with_module_resolver_for_request` (Go's
`moduleResolverForRequest`; the resolver is handed to a closure because the standalone and snapshot resolvers borrow a
host on that frame), `parse_resolution_mode`, `module_resolution_trace_to_strings` and
`handle_resolve_type_reference_directive`, reusing `resolution.rs`'s `type_ref_response`; `config.rs` gets
`handle_get_effective_type_roots` and `handle_get_ts_build_info_emit_output_file_path`. Go decodes their
`compilerOptions` straight into `core.CompilerOptions`, with no `Finalize` step, so `GetEffectiveTypeRoots` and
`GetBuildInfoFileName` see the paths exactly as the client sent them: a relative, `${configDir}` or trailing-slash
`typeRoots` entry or `tsBuildInfoFile` comes back unchanged, and where a result must be a rooted path (a type root
below a relative config file's directory, a build info file below a relative `outDir`) Go's `tspath` assertions
panic. The handlers decode the same way (`raw_options::compiler_options_from_json`, without the resolution against
the session directory that `compiler_options_from_raw` adds for raw options) and answer through ports of those two
functions and of the `Rooted*Path` methods they call, which work on the text as Go does and return Go's panic value,
sent as `panic: <value>`; `tspath::get_normalized_absolute_path_from_normalized_slashes` is split out of
`get_normalized_absolute_path` for them. `session.rs` dispatches the three (the type reference request runs in a scratch region
like `resolveModuleName`), and `methods.rs` (208 methods, the three core and `Supported`), `PARAMS_TYPES`,
`paramfields.rs` and the coverage table follow `proto.go` at this commit (the table's generated header keeps naming
the pin, as for entry 193). Two differences from Go that the new code paths reach are fixed: tsrs's invalid
`resolutionMode` message named the raw number (`request has invalid resolutionMode 2`) where Go names the kind
(`invalid resolutionMode AMD`), and a `compilerOptions` member of the wrong JSON kind was reported in an older
wording (`json: cannot unmarshal string into field "module" of type int`) where Go's decoder names the field's Go
type and JSON pointer (`cannot unmarshal JSON string into Go core.ModuleKind within "/compilerOptions/module"`), which
upstream's new `getEffectiveTypeRoots` test checks. `predecode.rs` now checks a typed `core.CompilerOptions`
(`createModuleResolver`, `createBuildOrchestrator`, the two new requests) as Go does, member by member in document
order: `COMPILER_OPTIONS_FIELDS` lists the non-Tristate fields of `options_generated.go` with their Go types, integer
fields report Go's type in the syntax and range errors, and `paths` and `plugins` follow their own decoders; `gojson`
now decodes a `null` plugin as an empty one, as Go does. `paramfields.rs` had typed the raw `compilerOptions` of
`createPrograms`, `reconfigurePrograms` and transpile options as `core.CompilerOptions`; they are
`*tsoptions.RawCompilerOptions` in `proto.go`, now named so, and keep their previous integer checks (Go accepts any
JSON there and panics or ignores later, a difference this entry leaves as it was). Upstream's Go tests are mirrored in `tsrs_module`'s `resolver_test.rs` and `tsrs_api`'s
`module_resolution_test.rs`, which also checks a type root resolution with its trace; `config_test.rs` checks the
two option requests against 41 answers recorded from the Go server (relative, trailing-slash, `${configDir}`,
backslash and URL paths, and Go's panics) and `predecode_test.rs` the field table against the pinned `options_generated.go` and 19 decode
errors and three accepted inputs recorded from the Go server. The SDK copy is synced (no tsrs patch touched).
`docs/NODE_API.md`'s matrix has the three rows (208 methods, core 62) and `docs/COMPATIBILITY.md`'s Node API row names
the requests. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the `tsrs_api` (188), `tsrs_module` (86) and `tsrs_tsoptions`
tests pass, and the two mirrored resolver tests fail without the resolver change; warnings-denied Clippy on the three
crates, the source lint and `sync-upstream.mjs --check` pass, as do the content mapper end-to-end cases
(`tools/contentmapper-e2e.sh`) and the one `allowArbitraryExtensions` fixture. Upstream's Node API suites at this
commit (`run-upstream.mjs --suite all --source-commit`, no trace) pass 1,117 of 1,120 tests with 3 todo on both the Go
oracle built at this commit and a dev build of tsrs, including the 12 new ones (before the decode error fix, tsrs failed
the two `getEffectiveTypeRoots` tests). Probes through the sync client sent 116 `compilerOptions` (malformed and
edge-case) to both servers' typed requests, and every answer now agrees. The two option requests were checked again
at the `7.1.0-dev.20261202.1` pin: 89 path cases get identical answers from the published Go package and tsrs (before
this, tsrs resolved relative and `${configDir}` paths against the session directory and dropped trailing slashes). No compiler fixture or baseline changes upstream, so the gate should show no
conformance pass-list change. Gate: `g207-8e8b07711`, or the next gated entry's; results in the batch 7 gate table at
the end of this file.

### 208. `61cec26cec` — Update deps

Upstream `61cec26cecb219188dab509a8ea80560e83018a4` (#65618) bumps upstream's npm and Go dependencies. dprint's
TypeScript plugin 0.96 → 0.101 reformats a few SDK files (`src/ast/scanner.ts` and seven test files: line joins and an
import moved, no code change) and `tools/scripts/tsc/generate-options.ts` (indentation only; its Go output does not
change). `klauspost/compress` 1.20.3 → 1.20.5 recompresses the 13 runtime locale archives `tsc/internal/diagnostics/loc/*.json.gz`
(same JSON inside; tsc uses that package only in the diagnostic generator, not to read them). Of the other Go modules
tsc imports, `golang.org/x/text` 0.43 → 0.44 changes only `language/parse.go`'s 1000-subtag guard of
`ParseAcceptLanguage`, which counts `_` as well as `-` (tsc calls `language.Parse`, and tsrs ignores `--locale`);
`x/sync`'s errgroup is unchanged, and `x/sys` and `x/term` are OS plumbing. The rest (dprint, tar, playwright,
tinybench, vsce, `tools/go.mod`, the lint and pipeline configs) has no tsrs counterpart. No compiler input changes.

tsrs syncs the SDK with `sync-upstream.mjs` (eight files change, formatting only; no tsrs patch touched) and, as in
entry 206, copies the 13 recompressed archives byte for byte, so `crates/tsrs_diagnostics/loc/` again matches
upstream's blobs at this commit. tsrs's own `npm/package.json` keeps tinybench 6.2.2 for the copied `ast.bench.ts`
(upstream's package now asks for 6.2.3, a patch release the copied tests do not depend on), like the other
tooling versions it pins. No Rust code changes; no deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit (its npm dependencies reinstalled from upstream's new
lockfile): the locale check validates the 13 pairs against the 2,247 Rust diagnostics, `sync-upstream.mjs --check`
(215 files) passes, and upstream's Node API suites pass 1,117 of 1,120 tests with 3 todo on both the Go oracle built
at this commit and a dev build of tsrs. No fixture or baseline changes, so the gate should show identical pass lists.
Gate: `g208-61cec26ce`, or the next gated entry's; results in the batch 7 gate table at the end of this file.

### 209. `88071f4e84` — AST utility APIs

Upstream `88071f4e84b1517c58429b4e10908275824c225c` (#65586) adds AST helpers to the JavaScript API client
(`Node.getModifiers()` on parsed and synthesized nodes, `canHaveModifiers`, `canHaveDecorators`, `hasRestParameter`,
`getCombinedNodeFlags`, `findAncestor`, `identifierToKeywordKind`, `symbolName` for private names, and more; the node
and factory classes come from upstream's `generate-encoder.ts` and `generate-ts-ast.ts`) and one server request,
`getDefaultFormatCodeSettings` (`noParams`, after `initialize` in `proto.go`), which answers
`lsutil.GetDefaultFormatCodeSettings()` marshalled as JSON. To make that answer readable, `lsutil.IndentStyle` becomes a
string type (`"none"`, `"block"`, `"smart"`) instead of an int: the `indentStyle` preference no longer accepts numbers
(anything but those strings, in any case, is smart), it is written back as its string, and the type's zero value is
`""`, which the formatter treats like smart rather than none. `tools/userPreferences.schema.json` and the generated
`userpreferences_generated.go` follow, `TestUserPreferencesParsingEdgeCases` moves its `indentStyle` case from a number
to `"BLOCK"`, and the `codeLensAcrossProjects` state baseline prints `"indentStyle": "smart"`. Upstream adds 15 SDK
tests (sync and async API, AST and scanner) and a generator parity case.

tsrs follows it. `tsrs_ls`'s `IndentStyle` (`lsutil/formatcodeoptions.rs`) becomes an enum with Go's zero value
(`Unset`, `""`) and the three named styles, with `as_str`; `parse_indent_style` reads only strings (Go
`parsePreferenceIndentStyle`), `userpreferences.rs` serializes it as a string, and `format/indent.rs` compares against
the variants. `tsrs_ls`'s `userpreferences_test.rs` follows Go's test changes. `tsrs_api` answers
`getDefaultFormatCodeSettings` in `session.rs` beside `initialize` (payload ignored, as `noParams`) with
`format_code_settings_response`, which writes Go's field order and `omitempty` rules (zero ints kept, unknown
Tristates and empty strings dropped); `methods.rs` (209 methods), `PARAMS_TYPES` and the coverage table follow
`proto.go`, and `config_test.rs` checks the answer against the Go server's, byte for byte. Upstream's generator
changes (`tools/gen-proto`, `generate-encoder.ts`, `generate-ts-ast.ts`) only write SDK TypeScript, which is synced;
tsrs has no generator that reads `userPreferences.schema.json`. The SDK copy is synced (no tsrs patch touched).
`docs/NODE_API.md`'s matrix has the row (209 methods, core 63) and `docs/COMPATIBILITY.md`'s Node API row names it.
No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the `tsrs_ls` (85) and `tsrs_api` (189) tests and
warnings-denied Clippy on both crates pass. Upstream's Node API suites (`run-upstream.mjs --suite all
--source-commit`, no trace) pass 1,130 of 1,133 tests with 3 todo on both the Go oracle built at this commit and a dev
build of tsrs, and the root-level `scanner.test.ts` and `astPredicates.test.ts` pass 37 of 37 on both. Go Fourslash:
`TestCodeLensAcrossProjects` and `TestCodeLensOnFunctionAcrossProjects1` pass with the Go tests at this commit and at
the pin (the state baseline's `Config::` block is written by the Go harness), and the 345 formatting, indentation,
file-rename and organize-imports groups pass at the pin. No compiler fixture or baseline changes, so the gate should
show no conformance or Fourslash pass-list change. Gate: `g209-88071f4e8`, or the next gated entry's; results in the
batch 7 gate table at the end of this file.

### 210. `f15678d4a4` — Allow getSymbol on any Node, overload for Declaration

Upstream `f15678d4a4384bd616c37a840d99c46edf2e5f4c` (#65647) lets the JavaScript API's `getSymbol` take any remote
node, not only a declaration: the overloads keep `Symbol` for a `Declaration` and return `Symbol | undefined` for any
other `Node`, the source-file cache remembers nodes without a symbol (`undefined`) as well as resolved ones, and
`isExternalModule` narrows a source file to `SourceFile & Declaration`. On the server, `handleGetSymbolOfDeclaration`
(`session.go`, now `@gen-proto-nullable`, so `proto.generated.ts` types its result `SymbolResponse | null`) drops the
`ast.IsDeclaration` check: a missing node is still a client error ("node index N is not a node") and an out-of-range
index still is, but a node without a binder symbol answers `null` instead of a client error.
`TestCreateSourceFile` checks a function body's index answers `nil`, and upstream adds a sync and an async SDK test.

tsrs follows it. `tsrs_api`'s `handle_get_symbol_of_declaration` (`sourcefiles.rs`) no longer filters by
`is_declaration`, answers `null` when the node has no symbol, and uses Go's new message for an empty table slot;
`sourcefile_test.rs` adds Go's function-body case. tsrs has no generator that reads `@gen-proto-nullable`; the
generated SDK file is synced. The SDK copy is synced (no tsrs patch touched). `docs/NODE_API.md`'s `getSymbol`
paragraph and `docs/COMPATIBILITY.md`'s Node API row describe the new behaviour. No deviation from Go. The published
pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the `tsrs_api` source-file tests (5) and warnings-denied
Clippy on `tsrs_api` pass. Upstream's Node API suites (`run-upstream.mjs --suite all --source-commit`, no trace) pass
1,132 of 1,135 tests with 3 todo on both the Go oracle built at this commit and a dev build of tsrs, including the two
new `getSymbol accepts arbitrary nodes` tests. No compiler fixture or baseline changes, so the gate should show no
conformance or Fourslash pass-list change. Gate: `g210-f15678d4a`, or the next gated entry's; results in the batch 7
gate table at the end of this file.

### 211. `46074db1a8` — Normalize distributed type parameters in conditional type relationships

Upstream `46074db1a830da0555a2defff17c2f12b0a7861b` (#64307) fixes relations and inferences between conditional types
whose branches refer to the check type parameter (issue #64892). Inside a distributive conditional type `T extends U
? X : Y`, references to `T` resolve to a distributed form of `T`, and instantiation maps it back, so an
uninstantiated conditional type and its identity instantiation were different types that compared differently: a
callback typed `T extends string ? (item: T) => void : (item: T) => void` rejected `callback(item)`, and some unrelated
conditional types were assignable. `checker/checker.go` adds `isInDistributiveContext` (the walk
`getDistributedTypeParameter` did, now also for any type parameter) and `getNonDistributedConditionalType`, the
identity instantiation of a conditional type with a distributed check type, cached under the new
`CachedTypeKindNonDistributedConditionalType`. `getObjectTypeInstantiation` and `getTypeFromConditionalTypeNode` no
longer seed their instantiation caches with the declared type as its own identity instantiation when it is declared
in a distributive context. `inferToConditionalType` (`inference.go`) and both conditional-to-conditional branches of
`structuredTypeRelatedToWorker` (`relater.go`, identity and assignability) compare the non-distributed forms of both
sides. `conditionalTypes1.ts` and `inferTypes1.ts` gain cases (new TS2322 errors among them) and upstream adds the
compiler fixture `distributiveConditionalCallback.ts`; the `generateTrace-creates-types-in-a-stable-order` scenario's
types file changes with the new type creation order.

tsrs follows in `crates/tsrs_checker/src/checker_11.rs` (`is_in_distributive_context`,
`get_distributed_type_parameter`, `get_non_distributed_conditional_type`, `get_object_type_instantiation`),
`checker_12.rs` (`get_type_from_conditional_type_node`), `inference.rs`, `relater_2.rs` and the new
`CachedTypeKind` variant (same position as Go's), with the same cache keys and order of type creation. In
`get_object_type_instantiation` the context check runs only when the target's instantiation table is first created
in this checker, as Go's runs when `data.instantiations` is first made; a fast-mode fork that creates its own table for
a target of the shared program runs it again, and skips the identity entry the same way. No deviation from Go. The
published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: `distributiveConditionalCallback`, `conditionalTypes1` and
`inferTypes1` pass every baseline they have in Go history and in fast mode; without the change all three fail their
errors baseline and one its `.types` baseline in both modes. The 1,081 variants matching `conditional`, `infer`,
`distribut`, `extract`, `exclude`, `mapped` or `generic` (case-insensitive) pass every baseline they have in both
modes, and the 25 `tsrs_checker` integration tests and warnings-denied Clippy on `tsrs_checker` pass. The five Go
`generateTrace` scenarios, dumped at this commit and replayed by the tsctests harness, fail before and after the
change because tsrs does not write `--generateTrace` output (they are among the harness's known failures), so the
scenario's new type order is not checked here. The gate should gain `distributiveConditionalCallback`,
`conditionalTypes1` and `inferTypes1` in both histories and lose nothing. Gate: `g211-46074db1a`, or the next gated
entry's; results in the batch 7 gate table at the end of this file.

### 212. `31afaaef3f` — Use regular (non-widening) literal types for computed property names

Upstream `31afaaef3f90e563e4f5466026682e942928e8c4` (#65659) makes `checkComputedPropertyName` (`checker/checker.go`)
store the regular form of the name expression's literal type instead of the fresh one (issue #64437). The fresh
literal type of a computed key like `[K1]` (with `const K1 = 'a'`) was carried into `keyof typeof Computed`, where it
widened to `string` when returned from a function, so `{key: computedKey()}` no longer matched `{key: 'a' | 'b'}`;
now computed keys behave like literal keys. In `enumComputedPropertyDeclarationEmit` the `keyof` of an object with
the key `[NamespaceEnum.A]` now prints as `NamespaceEnum`, as it already did for other enum keys. Upstream adds the
compiler fixture `computedMemberNamesNonWidening.ts`.

tsrs follows in `check_computed_property_name` (`crates/tsrs_checker/src/checker_13.rs`). No new types are created:
every fresh literal type already has its regular type. No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: `computedMemberNamesNonWidening` and
`enumComputedPropertyDeclarationEmit` pass every baseline they have in Go history and in fast mode; without the change
the first fails its errors and `.types` baselines and the second its `.types` baseline in both modes. The 1,889
variants matching `computed`, `propertyname`, `literal`, `widen`, `enum`, `symbol` or `declarationEmit`
(case-insensitive) pass every baseline they have in both modes, and the 25 `tsrs_checker` integration tests and
warnings-denied Clippy on `tsrs_checker` pass. The gate should gain `computedMemberNamesNonWidening` and
`enumComputedPropertyDeclarationEmit`'s types baseline in both histories and lose nothing. Gate:
`g212-31afaaef3`, or the next gated entry's; results in the batch 7 gate table at the end of this file.

### 213. `7fae6649ca` — Enable ESLint on packages/typescript

Upstream `7fae6649ca4f0db4dcb082cf717ac8ad1b823ef3` (#65648) turns on ESLint for the JavaScript API package
(`eslint.config.mjs`, eight local rules under `packages/typescript/eslint/rules`, Hereby and npm scripts, and the
package's version `0.0.0` → `7.1.0`) and fixes what it reports across the package's sources and tests: argument-name
comments (`/*littleEndian*/ true`), `== undefined` in place of `null` checks (with disable comments where the
protocol sends `null`), unneeded casts and non-null assertions removed, `in` checks replaced by property reads, unused
imports and locals dropped, sorts no longer chained, and tests reformatted. Some client helpers read differently
(`hasExpression` and its siblings test the property's value rather than its presence, and an abstract parent is
found from its modifier list) but the server sees no different request. No Go code changes.

tsrs follows it by syncing the SDK copy (32 source and 18 test files; no tsrs patch touched); the lint setup itself is
upstream's repository tooling, which the copy does not include. One sync edit had to follow: the astnav tests'
`repoRoot` line lost its `!`, so `npm/sdk/sync-upstream.mjs` now matches the line with or without it and keeps
upstream's form. No server change, no deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the synced copy builds and type-checks (`npm/build.mjs
--sdk-only`), and the source lint passes. Upstream's Node API suites (`run-upstream.mjs --suite all --source-commit`,
no trace) pass 1,134 of 1,137 tests with 3 todo on both the Go oracle built at this commit and a dev build of tsrs, and
the nine copied root-level test files (`astPredicates`, `timingDump`, `diagnosticFormatter`, `encoder`, `path`,
`proto`, `scanner`, `spanMap`, `wtf8`) pass 127 of 127 on both. No compiler fixture or baseline changes, so the gate
should show no conformance or Fourslash pass-list change. Gate: `g213-7fae6649c`, or the next gated entry's; results
in the batch 7 gate table at the end of this file.

### 214. `502a981024` — Move release maintenance workflows to Azure Pipelines

Upstream `502a981024b79219b447ed5f376a529df50118e3` (#65663) replaces five GitHub Actions workflows
(`bump-vscode-typescript.yml`, `create-cherry-pick-pr.yml`, `new-release-branch.yaml`, `set-version.yaml` and
`sync-branch.yaml`) with two Azure Pipelines definitions (`tools/pipelines/release-maintenance.yml` and
`tools/pipelines/bump-vscode-typescript.yml`) and a Node script, `tools/scripts/release-maintenance.mjs`, that
cherry-picks PRs, creates release branches, sets the version in `Herebyfile.mjs` and `tsc/internal/core/version.go`
and syncs branches as the automation bot. tsrs has none of these workflows, pipelines or scripts; its own release
process (`docs/RELEASING_CRATES.md`, `.github/workflows/release.yml`) is separate, so nothing applies. The upstream
`tsc/` tree (`a5170edf3920`) and `packages/typescript/` tree (`5d3d1faffb1e`) are identical before and after the
commit, so no compiler, SDK, fixture or generated input changes. This is an evidence-only entry and the commit gets
no gate of its own; the next gate covers this commit's upstream tree. The published pin is unchanged.

### 215. `b9f8778ca0` — Preserve text ranges on updated and cloned API nodes

Upstream `b9f8778ca044b5cd5c97e047ce11e5dc695ce987` (#65649) lets JavaScript API clients print updated and cloned
nodes with their source text and comments. In the client, the generated factory's `update*` functions and the deep
clones keep the original node's `pos`/`end`, and `EmitContext` gains `suppressLeadingAndTrailingComments`. When
printing, `encodePrintNode` sends `originalFiles` (descriptors of the cached source files involved) and
`originalNodes` (encoded node index to `{ file, index }` of the parsed node it came from) with `printNode`. On the
server, `PrintNodeParams` gains those two fields and `PrintOriginalNode` (`proto.go`); `handlePrintNode` first runs
the new `resolvePrintOriginals`, which leases each referenced cached file once, skips files that are no longer
cached and indices that name no node, and fails with a client error ("original node N references file F outside of
originalFiles") before decoding anything; `decodePrintNode` then sets each decoded node's original in the emit
context when the kinds match, except a source file, which stays its own original so client emit flags on it still
apply. The binary decoder (`decoder.go`) now maps positions from UTF-16 to UTF-8 offsets through the root source
file's text (`rootPositionMap`; no map for a non-source-file root or ASCII text). In the printer, mixed `??`/`||`
operands are parenthesized when the operand is flagged synthesized even with a source position
(`isSynthesizedForEmit`), and a list ending in an array hole (an omitted expression, or a binding element without a
name) always gets its trailing comma (`TestEmitTrailingArrayHoles`). Go's printNode tests pass `nil` originals, and
upstream adds 29 SDK tests (12 each in the sync and async API suites, 5 AST tests).

tsrs follows it. `tsrs_api_codec`: the decoder computes the root text's position map (`root_position_map`, reading
the text index as Go's `readLE32` does) and maps every non-negative position through the new
`PositionMap::utf16_to_utf8`; strings are borrowed by `string_at` and copied by `get_string` as before. `tsrs_api`
(`printing.rs`): `PrintOriginalNode`, `resolve_print_originals` (leases released after printing) and an `originals`
argument to `decode_print_node`, with the same kind and source-file rules; `paramfields.rs` lists the two new fields
and `PrintOriginalNode` for Go-order decoding, and its `SourceFileDescriptor` now names Go's `tspath.RootedFilePath`
and `tspath.PathKey` field types (Go changed them in microsoft/TypeScript#64159; until now tsrs's decode errors said
`string` and `tspath.Path`). `tsrs_printer`: `is_synthesized_for_emit` in `utilities.rs`, used by
`emit_binary_expression`, and `is_array_hole` in the trailing-comma rule of `emit_list_items`; `printer_test.rs`
ports `TestEmitTrailingArrayHoles`. `printing_test.rs` passes empty originals where Go passes `nil`, checks the
original rules on `decode_print_node`, and checks printNode's handling of `originalFiles`/`originalNodes` against
answers probed from the Go server at this commit (the uint32 and slice decode errors keep the documented wording
difference of the `emitNodes` checks). The codec goldens are re-recorded from Go at this commit: Go now prints the
JSDoc comment of the non-ASCII print inputs (`/** été */`), its decode-and-re-encode of non-ASCII files maps back to
the original encoding, and the client encodings of synthesized trees follow the new factory. The codec's own
round-trip check re-encodes a decoded file with `encode_source_file`, as the Go probe does, and a new check pins the
UTF-8 mapping for source files and its absence for subtrees. The generator change (`generate-ts-ast.ts`) only
writes SDK TypeScript, which is synced. The SDK copy is synced (no tsrs patch touched). `docs/NODE_API.md` (decoder
notes, `printNode` row) and `docs/COMPATIBILITY.md`'s Node API row describe the change. One difference from Go:
when several originals name files outside `originalFiles`, Go's error names whichever its map iteration reaches
first, and tsrs names the first in request order. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the `tsrs_api_codec` (20), `tsrs_printer` (20) and
`tsrs_api` (191) tests and warnings-denied Clippy on the three crates pass. Upstream's Node API suites
(`run-upstream.mjs --suite all --source-commit`, no trace) pass 1,163 of 1,166 tests with 3 todo on both the Go
oracle built at this commit and a dev build of tsrs. A probe of 22 `printNode` requests with valid, missing,
uncached and malformed originals gives the same answers on both servers apart from that wording. The printer changes
also reach compiler emit, so filtered conformance runs (`nullishCoalescing`, `destructuring`, `arrayLiteral`,
`emptyArrayBindingPattern`, `spread`, `optionalChaining`, `logicalAssignment`, `es2020`, `for-of`,
`declarationEmit`: 723 test variants) show no failures in any baseline, and 22 Go Fourslash refactor and code-fix
groups (`TestConvert`, `TestExtract`, `TestInline`, `TestCodeFixAddMissing`, `TestDestructur`, `TestNullish`) pass
at the pin. Upstream changed no compiler baseline, so the gate should show no conformance or Fourslash pass-list
change. Gate: `g215-b9f8778ca`, or the next gated entry's; results in the batch 7 gate table at the end of this file.

### 216. `3713de033d` — Avoid rebuilding later LSP project references

Upstream `3713de033d9edeee4890db036d0488945367bd98` (#64936) changes how the language server picks the default
project of an open file in a solution whose references are searched breadth first
(`findOrCreateDefaultConfiguredProjectWorker`, `project/projectcollectionbuilder.go`). Go visits a level's
candidates in parallel and keeps the lowest-index match, so opening each file of a solution rebuilt every later
reference at that level. Before a level runs, `pruneAfterCachedMatch` now drops every candidate after the first one
whose already-built, clean project (same parsed config, no pending reload) contains the file directly, keeping the
earlier candidates so they can still win. And `removeRedundantFindRequests` keeps a `Find` request for a project that
already has a program even when the same level also asks to create it: both requests share one refresh of the project
(a `sync.OnceValues` visit with load kind `Create`), so an already-loaded project can match at its earlier `Find`
position, where before the later candidates' order decided. The visit is split into `configMayContainFile`,
`fileInclusion` and `visit` closures to share them with the cached-match check, which logs nothing. Upstream also
passes keys to `BreadthFirstSearchLevel.Range` (`core/bfs.go`) and lets `OrderedMap.Delete` drop the last key without
a scan (`collections/ordered_map.go`), with new Go tests for both and six new session tests.

tsrs follows in `crates/tsrs_project/src/projectcollectionbuilder.rs` (the worker, and the new
`remove_redundant_find_requests` and `prune_after_cached_match`) and `crates/tsrs_core/src/bfs.rs` (`range` passes the
key). The cached-match check reads the config registry builder's `configs`, now `pub(crate)`. Go's shared
`sync.OnceValues` becomes a `OnceCell` stored with the node it visits. tsrs's breadth-first search runs a level's
candidates in order and stops at the first match, so it already never built the later references Go built in
parallel; the pruning and the kept `Find` requests still decide which project wins exactly as in Go. tsrs's
`OrderedMap` is an `IndexMap`, whose `shift_remove` already removes the last entry without shifting, so the Go
fast path has no counterpart; Go's new `TestOrderedMapDeleteSuffix` is ported (`ordered_map_test.rs`), its benchmark
is not. Go's six new `TestProjectCollectionBuilder` cases are ported in `projectcollectionbuilder_test.rs` (whose Go
line references move with the inserted tests); they read `Project::has_file` and `is_source_from_project_reference`,
now `pub` like Go's exported methods, and the test helper's `logs`. Go's new
`projectcollectionbuilder_internal_test.go` calls the two unexported helpers directly and has no integration home;
the session tests cover both. No deviation from Go's behavior. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the `tsrs_project` (182) and `tsrs_core` (167) tests pass;
run against the old worker, only the new mixed find/create case fails (it picked `c.json` instead of the
already-loaded `b.json`), as tsrs's in-order search already passed the others. Warnings-denied Clippy on both crates
and `cargo fmt --check` pass, and the Go Fourslash tests matching project, solution, reference, rename, find all
references, declaration map, go to definition and implementation (921: 908 pass, 13 upstream skips) pass. The gate
should run Fourslash. Gate: `g216-3713de033`, or the next gated entry's; results in the batch 7 gate table at the end
of this file.

### 217. `298282deda` — Reduce an enum member intersected with its plain literal to the member

Upstream `298282dedae70ac94c5b9c769bd4dde0089f4349` (#65658) makes `Enum.A & "a"` (with `A = "a"`) the enum member
`Enum.A` instead of `never`, since an enum member is a subtype of the plain literal with the same value: `A.One & 1`,
`A & 1`, `"2" & A.Two` and `A & (0 | "2")` keep the matching member, while `A & (0 | "2")` still rejects `A.One`.
`addTypeToIntersection` (`checker/checker.go`), on meeting a second unit type, replaces a plain literal already in
the set by an enum member of the same value, or drops a plain literal whose enum member is already there, before
falling back to the empty intersection; `eachUnionContains`, which intersects unions of primitive types, also
accepts a union that contains the member's plain literal. The new `getMatchingNonEnumLiteral` looks the plain literal
up in the literal type tables without creating one, and `orderedSet` gains an order-preserving `replace`. Upstream
adds the compiler fixture `enumLiteralIntersections.ts`.

tsrs follows in `add_type_to_intersection` and `each_union_contains` (`crates/tsrs_checker/src/checker_13.rs`),
`get_matching_non_enum_literal` (`checker_12.rs`) and `CheckerOrderedSet::replace` (`utilities.rs`).
`add_type_to_intersection` keeps its single `insert` when the new type and the set are not both units, and runs Go's
`contains`/`add` sequence otherwise. Two tsrs-only shortcuts that reproduce Go's results without building type sets
now reproduce the new rule as well: `intersect_literal_types`, used for cross-product intersections of literals,
reduces a member and its plain literal to the member (new helper `intersect_regular_literal_types`), and
`intersect_primitive_unions_by_membership` also accepts a member whose plain literal is in every remaining union.
Without the second, `A & (0 | "2")` still came out `never`. No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: `enumLiteralIntersections` passes its errors, `.types` and
`.symbols` baselines in Go history and in fast mode, and fails its errors and `.types` baselines in both modes
without the change. The 1,586 variants matching `enum`, `intersection`, `literal`, `narrow`, `discriminant`, `union`,
`keyof` or `template` (case-insensitive) pass every baseline they have in both modes (in one parallel run
`crossProductUnionIntersectionRepeatedPropDeclarationsNoOOM1` hit the 60-second limit in fast mode; alone it passes
in both modes and takes as long at the previous commit), and the 25 `tsrs_checker` integration tests and
warnings-denied Clippy on `tsrs_checker` pass. The gate should gain `enumLiteralIntersections` in both histories and
lose nothing. Gate: `g217-298282ded`, or the next gated entry's; results in the batch 7 gate table at the end of this
file.

### 218. `5a757e98d3` — Cache the constraint of generic indexed access types

Upstream `5a757e98d3c7ca56ab2f520daf237d4892da0271` (#65664) caches the constraint of a generic indexed access type
`T[K]` on the type (issue #65654): `getConstraintFromIndexedAccess` (`checker/checker.go`) now stores the result of
the old computation, renamed `computeConstraintFromIndexedAccess`, in the new `IndexedAccessType.resolvedConstraint`
(`types.go`), with `noConstraintType` standing for "none", so a relation that asks for it once per constituent of a
large target union computes it once. Repeated requests no longer redo their instantiations, so the Instantiations
and Types counts fall wherever a constraint was requested more than once. No diagnostic changes. Upstream adds the
compiler fixture `indexedAccessConstraintRelatedToLargeUnion.ts` (no baselines; it checks that the program has no
errors).

This is the upstream speed-up that https://github.com/oxc-project/tsrs/pull/1229 deliberately did not port
(`notes/typescript-post-beta-speedups.md`: it lowered Instantiations on 15 of the 22 catalog projects, which drive the
TS2589 budget, so it had to land with a pin that has it). tsrs ports it in full: `get_constraint_from_indexed_access`
and `compute_constraint_from_indexed_access` (`crates/tsrs_checker/src/checker_09.rs`) and the new
`IndexedAccessType::resolved_constraint` (`types.rs`), an `OvCell` as for the other lazily filled type fields, so a
fast-mode fork writing it on a type of the shared program uses its overlay. Under `--fast`, the computation still goes
through tsrs's indexed-access memo (`get_indexed_access_type_by_union_memoized`, `checker_13.rs`) for a union index
constraint, so the first request is answered as before; storing the constraint counts as filling a cache that only
grows, like the base constraint caches, so it does not stop the memo from storing the call around it. The memo is
emptied when members are reset (`get_base_types`, and under `--fast` `canonicalize_base_type_cycles`). A constraint
cached while `--fast` resolves base types can also have read a cycle entered at the wrong member, so
`canonicalize_base_type_cycles` now clears the constraints cached during the call it resets (`log_window_constraint`,
`checker_09.rs`): `IndexedAccessType::resolved_constraint`, and for the same reason the resolved base constraint, which
was already kept there before this entry. Without that, `interface C extends Box<Dict[B[K]]>` checked before the
`A`/`B` cycle cached `B[K]`'s constraint without `A`'s members, and `--fast` printed a TS2536 and a TS2344 that it does
not print when the cycle is checked first (and the older base constraint cache a TS2339); see
`testdata/regressions/base-type-cycle-reset-constraints` and `base-type-cycle-reset-constraints-cycle-first`. Go
history never resets, so it is unchanged. No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: `indexedAccessConstraintRelatedToLargeUnion` passes in Go
history and fast mode (its run takes 1.9 s in Go history with the cache and 4.6 s without it, on a debug build; fast
mode takes 1.9 s either way). The 1,604 variants matching `indexed`, `keyof`, `mapped`, `constraint`, `generic`,
`conditional` or `access` (case-insensitive) pass every baseline they have in both modes, except the `.js` baseline of
`privateNameAccessorsCallExpression`, which is lane b's entry 198 (this branch has not ported it). For `--fast`: all
94 regression cases (`tools/regressions.sh`, 98 checks with the `expected.fast.txt` ones, among them
`base-type-cycle-reset-indexed-access`) pass, and 1,791 variants also matching `cycle` or `base` run with
`TSRS_IA_MEMO=shadow` in fast mode without a panic. The 25 `tsrs_checker` integration tests and warnings-denied Clippy
on `tsrs_checker` pass. The gate should gain `indexedAccessConstraintRelatedToLargeUnion` in both histories and lose
nothing; the batch-end catalog check compares the moved Instantiations and Types counts with Go's. Gate:
`g218-5a757e98d`, or the next gated entry's; results in the batch 7 gate table at the end of this file.

The reset fix was checked on the batch 7 head (`ts-ref` at `23091b541b`): both new regression cases print
Go's output in Go history and the cycle-first output under `--fast` (at 1, 2, 4 and 8 checkers), and before the fix
the first one printed all three errors under `--fast`. All 96 regression cases (101 checks) pass; the 1,795 variants
matching the patterns above or `cycle` or `base` pass every baseline they have in Go history, under `--fast`, and
under `--fast` with `TSRS_IA_MEMO=shadow`; the 25 `tsrs_checker` integration tests and warnings-denied Clippy pass.

### 219. `e0fce98eec` — Ask for more AI information in autonomous PRs

Upstream `e0fce98eec043375c0d9cf5906542e7922570237` (#65671) changes the pull request template that upstream's
`AGENTS.md` gives coding agents: the description now names the agent, model and reasoning level and has a "Motivation &
Guidance" section on how the agent came to open the PR and what guidance its user gave, and the "Copilot Checklist" of
`hereby validate` runs is removed. Only `AGENTS.md` changes. These are rules for working in upstream's repository;
tsrs has its own `AGENTS.md` and `CONTRIBUTING.md`, which do not follow upstream's (as for entries 07 and 154). The
upstream `tsc/` tree (`6d5cb6e9cc69`) and `packages/typescript/` tree (`35028a2f8e7d`) are identical before and after
the commit, so no compiler, SDK, fixture or generated input changes. This is an evidence-only entry and the commit gets
no gate of its own; the next gate covers this commit's upstream tree. The published pin is unchanged.

### 220. `eebb8dc407` — Treat mapped types over substituted `keyof T` constraints as homomorphic

Upstream `eebb8dc407b2301905a3c12a84a244beb4ba6898` (#63905) fixes mapped types like `{ [K in keyof T]: ... }` that
sit in the true branch of a conditional type which already tested `keyof T` (`keyof T extends infer CommonKeys ?
...`, or `keyof T extends PropertyKey ? ...`; issue #63132). There the constraint `keyof T` is a substitution type,
so `getHomomorphicTypeVariable` (`checker/checker.go`) did not see the `keyof` and the mapped type was not homomorphic:
it did not distribute over a union `T` and mapped primitives such as `number` instead of returning them.
`getHomomorphicTypeVariable` now takes the actual type variable of the constraint first. Upstream adds the compiler
fixtures `mappedTypeHomomorphismWithPriorKeyofTChecks1.ts` and `mappedTypeNotMistakenlyHomomorphic2.ts`.

tsrs follows in `get_homomorphic_type_variable` (`crates/tsrs_checker/src/checker_11.rs`), which all six callers use,
as in Go. No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: both new fixtures pass every baseline they have in Go history
and in fast mode, and both fail their `.types` baselines in both modes without the change. The 636 variants matching
`mapped`, `homomorph`, `keyof`, `substitution`, `conditional` or `infer` (case-insensitive) pass every baseline they
have in both modes, and the 25 `tsrs_checker` integration tests and warnings-denied Clippy on `tsrs_checker` pass. The
gate should gain both fixtures in both histories and lose nothing. Gate: `g220-eebb8dc40`, or the next gated entry's;
results in the batch 7 gate table at the end of this file.

### 221. `c696807428` — Rewrite references in CommonJS catch bindings

Upstream `c69680742875d8d33c0de4551c183b3b6fe3a238` (#65702) fixes CommonJS output for a `catch` clause whose binding
is a destructuring pattern whose default or computed key names an import or an exported variable, as in
`catch ({ a = x }: any)` in a module: the name stayed bare, so it threw a `ReferenceError` at run time. The module transformer's `visitTopLevelNestedCatchClause`
(`transformers/moduletransforms/commonjsmodule.go`) now visits the catch variable declaration with the main visitor,
which rewrites the reference to `a_1.x`, `exports.z` or `a_1.default`, instead of keeping it unchanged. Upstream adds the
fixture `commonjsCatchBinding` (JavaScript baseline only).

tsrs follows in `visit_top_level_nested_catch_clause` (`crates/tsrs_transformers/src/moduletransforms/commonjsmodule_3.rs`).
No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the new fixture passes all its baselines in Go history and in
fast mode; before the change its JavaScript baseline failed. On 3,714 variants matching CommonJS, catch, module,
export, import, destructuring, binding and try fixtures, run before and after the change in both modes with all
baselines, the only difference is that JavaScript baseline moving from fail to pass; the one crash in both runs,
`enumMemberListModuleBlock`, is entry 199's new upstream fixture, which another branch ports. The `tsrs_transformers`
tests, warnings-denied Clippy on the crate and `cargo fmt --check` pass. Gate: `g221-c69680742`, or the next gated
entry's; results in the batch 7 gate table at the end of this file.

### 222. `6327ae1667` — Preserve export bindings in CommonJS postfix updates

Upstream `6327ae16673fe527482c24c37814a5b55162395d` (#65701) fixes CommonJS output for a postfix `++` or `--` on an
exported variable that also has other export names, such as `export let x1 = 0; export { x1 as y1 }; x1++;`.
`visitPostfixUnaryExpression` (`transformers/moduletransforms/commonjsmodule.go`) re-reads the variable after the
update to assign the other export names, and that re-read used a clone of the bare operand, which CommonJS output
does not declare: `exports.y1 = (exports.x1++, x1)` threw a `ReferenceError`. The clone is now visited like the
operand, giving `exports.y1 = (exports.x1++, exports.x1)`. Upstream extends the fixture
`moduleExportsUnaryExpression` with these cases (JavaScript, types and symbols baselines change).

tsrs follows in `visit_postfix_unary_expression`
(`crates/tsrs_transformers/src/moduletransforms/commonjsmodule_4.rs`). No deviation from Go. The published pin is
unchanged.

Validation, on the dev box with `ts-ref` at this commit: the changed fixture passes all its baselines in Go history
and in fast mode; before the change its JavaScript baseline failed. On 3,322 variants matching CommonJS, unary,
increment, decrement, postfix, prefix, module, export and import fixtures, run before and after the change in both
modes with all baselines, the only difference is that JavaScript baseline moving from fail to pass; the one crash in
both runs is entry 199's `enumMemberListModuleBlock` (see entry 221). The `tsrs_transformers` tests,
warnings-denied Clippy on the crate and `cargo fmt --check` pass. Gate: `g222-6327ae166`, or the next gated entry's;
results in the batch 7 gate table at the end of this file.

### 223. `ff58cae186` — Check public API for export completeness, fix missing exports

Upstream `ff58cae186b22de659bdf530156509475f73531a` (#65676) adds a lint step (`scripts/checkPublicApi.ts` with its
test, wired into Hereby) that checks every type reachable from the JavaScript API package's entry points is
exported, and fixes what it finds: the sync and async API modules export more types (path brands, compiler option
enums, transport options, generator helper types, completion detail types and the snapshot operation helper types),
and the classes clients receive but never construct (`Snapshot`, `Project`, `Program`, `Checker`, `LanguageService`,
`Symbol`, `Signature`, `NodeHandle`, `ModuleResolver`, `BuildOrchestrator`, `RetainedSourceFile`, `DebugHandlers`,
`Printer`) get private constructors behind `@internal` static `create` methods. A few helper types in `ast/is.ts`,
`spanMap.ts`, `proto.ts` and the WebAssembly transport are exported too, and `generate-ts-ast.ts` follows for
`is.generated.ts`. No Go code and no request changes.

tsrs follows it by syncing the SDK copy (14 files; no tsrs patch touched). The check script and its test live under
upstream's `scripts/` and are repository tooling, which the copy does not include. No tsrs-owned script or test
constructs the classes that became private. No server change, no deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the synced copy builds and its stripped declarations
type-check (`npm/build.mjs --sdk-only`). Upstream's Node API suites (`run-upstream.mjs --suite all --source-commit`,
no trace) pass 1,163 of 1,166 tests with 3 todo on both the Go oracle built at this commit and a dev build of tsrs.
No compiler fixture or baseline changes, so the gate should show no conformance or Fourslash pass-list change. Gate:
`g223-ff58cae18`, or the next gated entry's; results in the batch 7 gate table at the end of this file.

### 224. `cfca676d8a` — Fix enum exponentiation folding at the int64 boundary

Upstream `cfca676d8ab7f58f610fd8364dd52a95f57ea147` (#65716) fixes constant folding of `**` when the base or exponent
is 2^63, as in the enum member `A = (2 ** 63) ** 3`. `Number.Exponentiate` (`jsnum/jsnum.go`) takes its exact
big-integer path for integers in int64 range, and its upper bounds compared with `math.MaxInt64`, which rounds to 2^63
as a float64, so 2^63 passed and `int64(b)` overflowed (to MinInt64 on amd64, folding that member to a negative
value). The bounds are now exclusive at 2^63 (`0x1p63`), so 2^63 takes the ordinary `math.Pow` path. Upstream adds
seven cases to `TestExponentiate` and the fixture `enumExponentiationInt64Boundary` (declarations, types and symbols
baselines).

tsrs follows in `Number::exponentiate` (`crates/tsrs_core/src/jsnum/jsnum.rs`), writing `0x1p63` as a decimal literal
and the exponent's range as `contains`, as Clippy asks. tsrs already gave Go's new results: Rust's float-to-integer
cast saturates at `i64::MAX` instead of overflowing, and the exact power of 2^63 - 1 rounds to the same float64. With
the new bounds both implementations now send these inputs through the same path. Go's seven new test cases are added
to `test_exponentiate` (`crates/tsrs_core/tests/integration/jsnum/jsnum_test.rs`, as bit patterns). No deviation from
Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the new fixture passes all its baselines in Go history and in
fast mode, before and after the change; the new and old `jsnum` tests pass before and after too. On 953 variants
matching enum, exponent, constant, numeric and literal fixtures, run before and after the change in both modes with all
baselines, nothing changes; the failures in both runs are other branches' new upstream fixtures
(`enumLiteralIntersections`, entry 217; `enumComputedPropertyDeclarationEmit`, entry 212; the crash of
`enumMemberListModuleBlock`, entry 199). The `tsrs_core` tests, warnings-denied Clippy on the crate and `cargo fmt
--check` pass. Gate: `g224-cfca676d8`, or the next gated entry's; results in the batch 7 gate table at the end of this
file.

### 225. `6d32887ee8` — Fix module resolution fallback to declaration files of content mapper extensions outside their `include` patterns so `allowArbitraryExtensions` can still work

Upstream `6d32887ee8d84f63a56add589555e1ff494abad5` (#65737) changes how an import of a content-mapped extension
resolves when no mapper's `include` claims the file. Before, resolution returned the unclaimed file, the include
processor reported TS18140 and the file was not loaded, so a sibling declaration file (`x.d.svelte.ts` with
`allowArbitraryExtensions`) was never tried. Now the resolver itself skips it: `ResolverOptions` and
`ResolutionData` carry the config's `ContentMapperFileMatcher` (copied by `Clone`), and `tryFileLookup` treats an
existing file whose extension a mapper registers but whose loaded path (the realpath when resolution resolves
symlinks, through the new `shouldResolveSymlink`, which `createResolvedModuleHandlingSymlink` now uses too) no
include claims as absent, tracing TS18140 and remembering the first such file. A failed node-like resolution returns
it as `ResolvedModule.UnclaimedContentMapperFile`, and the checker's `resolveExternalModule` reports TS18140 for it
in place of "cannot find module". `contentmapper.FileMatcher` gains `HasRegisteredExtension`, on which `IsUnclaimed`
now builds. The file loader, the language service's source-definition resolver and the API's snapshot resolvers
(`moduleResolverForRequest`, when the request names a config) pass the matcher. Tests: `TestExtraExtensionIncludeModuleSuffixes`
in the module package, a new symlink case, two `sole ...` mapper cases and reversed expectations for
`TestContentMapperExcludedResolution` in the compiler, two config cases in the API resolver test, the new
`contentMapperIncludeDeclarationFallback` fixture (four variants) and the two `contentMapperInclusion` tsc scenarios,
which lose their TS18140 and TS2305 errors and list the declaration file in load order.

tsrs follows it. `tsrs_module` adds the `ContentMapperFileMatcher` trait (`has_registered_extension`,
`is_unclaimed`, and `resolution_inputs_key`), since the matcher lives in `tsrs_tsoptions`, which depends on
`tsrs_module`; `ResolverOptions`, `ResolutionData` (and `clone_data`) hold it as `Option<&'static dyn ...>`, like
the arena-held compiler options. The resolution state gains `unclaimed_candidate`, `try_file_lookup` calls the new
`unclaimed_content_mapper_file`, `should_resolve_symlink` is split out of `create_resolved_module_handling_symlink`,
and `ResolvedModule` gains `unclaimed_content_mapper_file`. One tsrs-only addition: the cache shared by programs of
one lint request (`SharedModuleResolutionCache`) copies the new field, and `module_resolution_inputs_key` now
includes the matcher's key (base directory, case sensitivity and each mapper's extensions and include, empty when it
has no mappers), so programs whose includes differ no longer share resolutions. `tsrs_tsoptions`' `FileMatcher` gains
`has_registered_extension`, builds `is_unclaimed` on it as Go does, and implements the trait. `tsrs_compiler`'s
`fileloader.rs`, `tsrs_ls`'s `sourcedefinition.rs` and `tsrs_api`'s `module_resolution.rs` (the snapshot path, and the
in-progress-program template, which copies the program's resolver options as Go's `resolverFor` does) pass the
matcher; `tsrs_checker`'s `checker_08.rs` reports TS18140. Go's tests are ported: the compiler cases in
`contentmapper_test.rs`, the API cases in `module_resolution_test.rs`, and `TestExtraExtensionIncludeModuleSuffixes`
in `tsrs_tsoptions`' `contentmappers_test.rs` (the matcher's crate; `tsrs_module`'s tests cannot build one). The SDK
copy is unchanged apart from its manifest's source commit. `docs/COMPATIBILITY.md`'s content-mapper row and the crate
layout in `notes/contentmappers.md` describe the change. No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the integration tests of `tsrs_module` (55, 1 ignored),
`tsrs_tsoptions` (87, 1 ignored), `tsrs_compiler` (62), `tsrs_project` (176), `tsrs_ls` (85), `tsrs_lint` (141),
`tsrs_checker` (25) and `tsrs_api` (191), and warnings-denied Clippy on the six touched crates pass. Go's tsc
scenarios dumped at this commit replay all 11 content-mapper scenarios, including the two changed
`contentMapperInclusion` ones. The conformance runner skips `runExternalCode` fixtures, so the new fixture was run
through the `tsrs` CLI with `--runExternalCode` and the end-to-end header mapper as its `mapper` package: all four
variants give upstream's errors at upstream's positions (TS18140 for `NoDeclaration.svelte`, plus TS6263 for
`Baz.svelte` without `allowArbitraryExtensions`), and the mapped and declaration-file imports type-check. The other
three fixtures with mapper includes (`contentMapperFilteredDynamicImport`,
`contentMapperOutputExtensionsImportHelpersFiltered`, `contentMapperOutputExtensionsResolutionDependentRewrite`)
still give upstream's diagnostics. Filtered conformance runs (`moduleResolution`, `nodeModules`, `symlink`,
`packageJson`: 432 test variants) show no failures, the 152 Fourslash `ContentMapper`, `SourceDefinition` and
`GoToSource` groups pass at the pin, and upstream's Node API suites pass 1,163 of 1,166 with 3 todo on both the Go
oracle and a dev build of tsrs. Marked risky because it changes the module resolution cache key. The gate should
show no conformance pass-list change (the new fixture is a skipped `runExternalCode` fixture) and the two changed
`contentMapperInclusion` scenarios passing. Gate: `g225-6d32887ee`, or the next gated entry's; results in the batch 7
gate table at the end of this file.

### 226. `6cefc2e818` — [API] Union origin and unique symbols

Upstream `6cefc2e81833a015fd209ae28cda1a0d55894068` (#65740) exposes two more pieces of type data through the
API. `TypeResponse` gains `escapedName` (a unique symbol type's internal name, through
`ast.EscapeAllInternalSymbolNames`, for example `__@__key@<symbol id>`) and `origin` (the id of the denormalized
union, intersection or index type a union was built from, when the checker kept one), placed after `value` in the
struct. A new checker method, `getOriginOfType` (`GetTypePropertyParams`, after `getRegularTypeOfType` in
`proto.go`; `@gen-proto-nullable`), answers that origin type or null; on a type that is not a union, Go's
`AsUnionType` cast panics ("Invalid type cast"). `checker/types.go` gains the exported `UniqueESSymbolType.Name()`
and `UnionType.Origin()`. In the client, `Type.getOrigin()`, `isUniqueESSymbolType` and a `UniqueESSymbolType`
interface with `escapedName`, and four new SDK tests (sync and async, one each for origins and unique symbols).

tsrs follows it. `tsrs_checker` makes `UnionType::origin` public and adds `UniqueESSymbolType::name`.
`tsrs_api`'s `type_response_base` (`checker/setup.rs`) writes `escapedName` and `origin`, which also join the
response field order list in Go's position; `TypeProperty::Origin` in `handlers_types.rs` answers
`getOriginOfType`, with Go's "Invalid type cast" panic text for a non-union (the existing wrong-kind methods keep
their documented older wording; this one is new, so it takes Go's current text). `dispatch.rs`, `methods.rs` (210
methods; the header names this commit), `PARAMS_TYPES`, `paramfields.rs`, the coverage table and the pinned-method
count follow `proto.go`. A new `checker_test.rs` case checks an origin, its absence, the escaped name, the response's
key order and the cast error against answers probed from the Go server at this commit. The SDK copy is synced (no
tsrs patch touched). `docs/NODE_API.md`'s matrix has the row (210 methods, checker 147) and `docs/COMPATIBILITY.md`'s
Node API row names it. No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the `tsrs_api` tests (192) and warnings-denied Clippy on
`tsrs_checker` and `tsrs_api` pass. Upstream's Node API suites (`run-upstream.mjs --suite all --source-commit`, no
trace) pass 1,167 of 1,170 tests with 3 todo on both the Go oracle built at this commit and a dev build of tsrs,
including the four new ones, and a probe of origins, unique symbol names and the error cases gives the same answers on
both servers. The checker change only reads existing type data. No compiler fixture or baseline changes, so the gate
should show no conformance or Fourslash pass-list change. Gate: `g226-6cefc2e81`, or the next gated entry's; results
in the batch 7 gate table at the end of this file.

### 227. `bf17285655` — Preserve nested CommonJS bindings in declaration emit

Upstream `bf1728565597ac399934bd0c8f205dd06c7ef6f2` (#65720) fixes declaration emit for a CommonJS JavaScript file that
destructures `require` with nested or rest bindings but no dynamic key, such as
`const { plain, object: { value }, array: [head] } = require("./data")`. `canTransformCjsRequireToImport`
(`transformers/declarations/transform.go`) only refused bindings with dynamic property names, so the whole
declaration became one named import, which can only carry identifier bindings: `value` and `head` were dropped and the
declaration file exported names it never declared. It now refuses any binding that `isCjsRequireImportableBinding`
rejects, so such a declaration takes the path entry 187 added: `import { plain } from "./data"` plus
`declare const value: string, head: boolean;`. A comment in `transformVariableDeclaration` is reworded to match.
Upstream adds the fixture `declarationEmitCommonjsRequireNestedBinding` (declaration-only emit; types, symbols and
JavaScript baselines).

tsrs follows in `can_transform_cjs_require_to_import` and the comment in `transform_variable_declaration`
(`crates/tsrs_declarations/src/transform_1.rs`). No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the new fixture passes all its baselines in Go history and in
fast mode; before the change its JavaScript (declaration) baseline failed. On 2,355 variants matching CommonJS,
`require`, declaration emit, JS declaration, binding, destructuring and export fixtures, run before and after the
change in both modes with all baselines, the only difference is that baseline moving from fail to pass; the one
failure in both runs is entry 212's new upstream fixture `enumComputedPropertyDeclarationEmit` (types), which another
branch ports. Warnings-denied Clippy on `tsrs_declarations` (which has no integration tests) and `cargo fmt --check`
pass. Gate: `g227-bf1728565`, or the next gated entry's; results in the batch 7 gate table at the end of this file.

### 228. `4306a02488` — Limit --generateTrace display text to anonymous and literal types

Upstream `4306a0248870761f5be72820b836696ed9ba458c` (#65685) makes Go's `--generateTrace` types file print display
text only for anonymous object types and literal types, as TypeScript does, instead of also for unions,
intersections and template literal types: printing a type resolves parts of it that checking never needed and creates
new types, which on real code built from deferred conditional types exhausted memory. Only the `Display` method of
the traced type adapter (`checker/tracer.go`) changes; the five existing `generateTrace` scenario baselines lose
those display texts, and `TestGenerateTrace` gains the scenario "generateTrace computes display text only for
anonymous and literal types". tsrs does not port tracing (`--generateTrace` warns "Failed to start tracing" and
type-checks as without the flag; `docs/COMPATIBILITY.md`, `crates/tsrs_cli/tests/integration/generate_trace.rs`), so
nothing applies, and no tsrs test records Go's trace output. No Rust, test or generated code changes. The published
pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: Go's six `generateTrace` scenarios, dumped at this commit and
replayed by the tsctests harness, all fail as before because tsrs writes no trace; in the new one the compiler output
matches Go's apart from that warning line and the missing trace files. The gate's scenario replay should list the new
scenario among the failures and lose no pass. Gate: `g228-4306a0248`, or the next gated entry's; results in the batch
7 gate table at the end of this file.

### 229. `9382f4f26d` — Match document highlights by file path

Upstream `9382f4f26dfe397f7b93c68c937971729b021e4a` (#65681) makes `textDocument/documentHighlight` return highlights
when the client's URI for the file is spelled differently from the one the server builds, such as
`file:///C:/Project/main.ts` (drive letter case) or `file:///Project/%6Dain.ts` (an escaped character).
`ProvideDocumentHighlights` (`ls/documenthighlights.go`) keeps the highlights of the requested file out of the
multi-document result, and compared URIs as strings, so such a request returned an empty list. It now compares the
URIs' path keys under the language service's case sensitivity. Upstream adds the Go test
`TestDocumentHighlightsWithEquivalentFileURIs` (`lsp/server_documenthighlight_test.go`).

tsrs follows in `provide_document_highlights` (`crates/tsrs_ls/src/documenthighlights.rs`), comparing
`DocumentUri::path` with the language service's `use_case_sensitive_file_names`, tsrs's form of Go's
`DocumentUri.PathKey`. The Go test is ported as `server_documenthighlight_test.rs` in `tsrs_lsp`'s integration tests.
No deviation from Go. The published pin is unchanged.

Validation, on the dev box: the new test passes, and fails without the change. The `tsrs_lsp` (77) and `tsrs_ls` (85)
tests, warnings-denied Clippy on both crates and `cargo fmt --check` pass, as do the 156 Go Fourslash tests matching
highlight and occurrence. The gate should run Fourslash. Gate: `g229-9382f4f26`, or the next gated entry's; results in
the batch 7 gate table at the end of this file.

### 230. `7355d6de17` — Fix declaration emit crash on inaccessible heritage types

Upstream `7355d6de17ef34cce8a42deb2efc3ea426baa1c3` (#64952) stops declaration emit from crashing ("Diagnostic emitted
without context") when a class's `implements` or an interface's `extends` clause names a type that cannot be named in
the declaration file, such as an interface declared under a label. A type reference directly inside a heritage clause
of a class declaration or interface now opens a diagnostic context, as an `ExpressionWithTypeArguments` already did:
`canProduceDiagnostics` (`transformers/declarations/util.go`) accepts it and `createGetSymbolAccessibilityDiagnosticForNode`
(`diagnostics.go`) gives it the heritage clause's selector, while class expressions keep their enclosing context. That
selector also reports TS4082 ("Default export of the module has or is using private name") instead of TS4019, whose
message names the class, for the `implements` clause of an unnamed class. Upstream adds the fixture
`declarationEmitInaccessibleHeritageType` (errors, types, symbols and JavaScript baselines).

tsrs follows in `can_produce_diagnostics` (`crates/tsrs_declarations/src/util.rs`) and
`create_get_symbol_accessibility_diagnostic_for_node` (`crates/tsrs_declarations/src/diagnostics_.rs`). No deviation
from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the new fixture passes all its baselines in Go history and in
fast mode; before the change it crashed like Go. On 1,149 variants matching declaration emit, heritage, `implements`,
`extends`, private name, inaccessible, visibility, label, declaration file, isolated declarations and default export
fixtures, run before and after the change in both modes with all baselines, the only difference is the new fixture
moving from crash to pass; the one failure in both runs is entry 212's `enumComputedPropertyDeclarationEmit` (see
entry 227). Warnings-denied Clippy on `tsrs_declarations` and `cargo fmt --check` pass. Gate: `g230-7355d6de1`, or the
next gated entry's; results in the batch 7 gate table at the end of this file.

### 231. `1d7796ad18` — Report tsconfig errors and exit non-zero for `tsc --showConfig`

Upstream `1d7796ad18fffcce74b21a18fbc8e365fcb04e77` (#65732) makes `tsc --showConfig` report the errors of the
config it would print, such as an unknown or mistyped compiler option or a missing `extends` target, and exit with
status 1 (`DiagnosticsPresent_OutputsSkipped`) without printing the config. Before, `tscCompilation`
(`execute/tsc.go`) printed the config and exited 0 whatever the parsed config's `Errors` held. Upstream adds four
scenarios to `TestShowConfig` (`execute/tsctests/showconfig_test.go`) with their baselines.

tsrs follows in `tsc_compilation` (`crates/tsrs_execute/src/execute.rs`), and the four scenarios are added to
`crates/tsrs_execute/tests/integration/tsctests/showconfig_test.rs`, which compares every `tsc/showConfig` baseline
byte for byte. `tsrs_cli`'s `show_config` test of a config with an unknown option expected the printed config; it now
expects what Go's `tsc` built at this commit prints, the TS5023 error on stdout with exit status 1, and is renamed
`show_config_reports_unknown_options`. `docs/COMPATIBILITY.md` now counts 25 `showConfig` scenarios and mentions the
errors. No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the 25 `showConfig` scenarios match their baselines, and the
four new ones differ without the change. The `tsrs_execute` (42), `tsrs_cli` (127) and `tsrs_tsoptions` (86) tests,
warnings-denied Clippy on the two changed crates and `cargo fmt --check` pass. The scenario test lists the upstream
baselines, so with `ts-ref` at batch 6's commit, as this branch's gates run, it fails for the four baselines that do
not exist there yet (as in `g231-1d7796ad1`); the joined gates run it at this commit. Gate:
`g231-1d7796ad1`, or the next gated entry's; results in the batch 7 gate table at the end of this file.

### 232. `f4955a8b6e` — Update PGO file

Upstream `f4955a8b6e1202e109ab781e2c7cb04708a7026f` (#65736) replaces `tsc/cmd/tsc/default.pgo`, the Go CPU profile
that entry 27 recorded, with a newer one (1,188,716 to 1,390,737 bytes). Go's `-pgo=auto` applies it to every build
of the `cmd/tsc` main package, so it changes only how upstream's compiler is optimized, not what it prints. As for
entry 27, a Go profile cannot apply to Rust (tsrs release builds have their own PGO, notes/perf-pgo.md); the Go
oracles that tsrs builds from `ts-ref` (`go build ./cmd/tsc` for the Node API stage, the API codec recordings and the
conformance workflows) pick up the new profile, which changes their speed and executable hash but not their output.
Only that file changes: the rest of the upstream `tsc/` tree and the `packages/typescript/` tree (`7615ea18b4ad`) are
identical before and after the commit, so no compiler, SDK, fixture or generated input changes. This is an
evidence-only entry and the commit gets no gate of its own; the next gate covers this commit's upstream tree. The
published pin is unchanged.

### 233. `c4c1873e1f` — Add ConditionalTypeRoot to API

Upstream `c4c1873e1fcf41948c52e0b16090b815d065dbcd` (#65739) exposes a conditional type's root, the data shared by
every instantiation of one conditional type node. `TypeResponse` gains `conditionalRootNode` (`omitempty`, after
`extendsType` in the struct): the handle of the conditional type node, which `newTypeResponse` sets for every type
with the `Conditional` flag. A new checker method, `getRootOfConditionalType` (`GetTypePropertyParams`, after
`getTemplateTypeOfMappedType` in `proto.go`), answers a `ConditionalTypeRootResponse`: `checkType` and `extendsType`
(full type responses), `isDistributive`, and the omitempty `inferTypeParameters`, `outerTypeParameters` and `alias`
(`TypeAliasResponse`: a full symbol response and omitempty `typeArguments`). A type without the `Conditional` flag
is a client error, "type N is not conditional", checked after the type handle resolves. The session factors the
type-list conversion into `checkerSetup.newTypeResponses` (nil for an empty list), and `checker/types.go` gains the
exported `ConditionalRoot` accessors and `ConditionalType.Root()`. In the client, `ConditionalType.getRoot()` (with
a generator form), the `ConditionalTypeRoot` and `TypeAlias` interfaces (the root's `node` is the type's
`conditionalRootNode`), the protocol types, and new SDK tests (one sync, one async and a generator parity case).

tsrs follows it. `tsrs_checker` adds the `ConditionalRoot` accessors and `ConditionalType::root`. `tsrs_api`'s
`type_response` (`checker/setup.rs`) writes `conditionalRootNode`, which joins the response field order list in
Go's position; `get_root_of_conditional_type` in `handlers_types.rs` builds the root response in Go's field order,
omitting empty lists and a missing alias, with Go's client error. `dispatch.rs`, `methods.rs` (211 methods; the
header names this commit), `PARAMS_TYPES`, `paramfields.rs`, the coverage table and the pinned-method count follow
`proto.go`. A new `checker_test.rs` case checks the node handle, the type response's key order, the root of a plain,
an `infer` and a non-distributive conditional type, and the error for a literal type against answers probed from the
Go server at this commit. The recorded Go session shapes gain `conditionalRootNode` on the conditional type: a Go
recording at this commit (`regen.sh`) differs from one at its parent in that line only, which is now
`go_shapes_c4c1873e_cond.jsonl`, read last by `session_responses_match_go_with_overrides`; that test's header comment
also now names the kind-number file entry 203 added. The SDK copy is synced (no tsrs patch touched).
`docs/NODE_API.md`'s matrix has the row (211 methods, checker 148) and `docs/COMPATIBILITY.md`'s Node API row names
it. No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the `tsrs_api` tests (193) and warnings-denied Clippy on
`tsrs_checker` and `tsrs_api` pass. Upstream's Node API suites (`run-upstream.mjs --suite all --source-commit`, no
trace) pass 1,169 of 1,172 tests with 3 todo on both the Go oracle built at this commit and a dev build of tsrs,
including the new ones, and a probe of three conditional roots, a type response and the two error cases (a
non-conditional type, an unknown handle) gives byte-identical answers on both servers. The checker change only reads
existing type data. No compiler fixture or baseline changes, so the gate should show no conformance or Fourslash
pass-list change. Gate: `g233-c4c1873e1`, or the next gated entry's; results in the batch 7 gate table at the end of
this file.

### 234. `0fe802e560` — Fast-reject string and template literals against template literal targets

Upstream `0fe802e5606c297c031c92a3f20b4f4499a84b48` (#65734) speeds up relating a string literal or template literal
type to a template literal type that it cannot match. `isRelatedToEx` (`checker/relater.go`) now asks the new
`isDefinitelyNotRelatedToTemplateLiteral` first, for every relation but identity, and fails at once, reporting the
error with the normalized source, when the text spans already rule a match out: a string literal that is shorter than
the target's first and last spans together, lacks them as prefix and suffix, or lacks the non-empty middle spans in
order; or, outside the comparable relation, a template literal whose first and last spans do not start and end with
the target's and whose placeholders are all concrete primitives (under the comparable relation it uses the existing
`templateLiteralTypesDefinitelyUnrelated`). Such sources previously went through normalization, the relation cache
and template literal inference before failing, so diagnostics are unchanged and the Types and Instantiations counts
fall where those paths created types. Upstream adds the compiler fixture `templateLiteralFastReject.ts`.

tsrs follows in `is_related_to_ex` (`crates/tsrs_checker/src/relater_2.rs`) and the new
`is_definitely_not_related_to_template_literal` (`relater_1.rs`). Go's byte-wise `strings` functions become `str`
prefix, suffix and substring searches, which also work on byte offsets; the slices fall on the boundaries of the
matched spans. No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: `templateLiteralFastReject` passes every baseline in Go
history and in fast mode, as it did without the change (the fast path changes no output). The 1,167 variants matching
`template`, `literal`, `string`, `relat`, `assignab` or `comparab` (case-insensitive) pass every baseline they have in
both modes, and the 25 `tsrs_checker` integration tests and warnings-denied Clippy on `tsrs_checker` pass. The gate
should gain `templateLiteralFastReject` in both histories and lose nothing. Gate: `g234-0fe802e56`, or the next gated
entry's; results in the batch 7 gate table at the end of this file.

### 235. `02712d1675` — Inline the common fast-fail of isSimpleTypeRelatedTo

Upstream `02712d1675987d443f48b28e97003861cf2c6be1` (#65038) splits `isSimpleTypeRelatedTo` (`checker/relater.go`)
so that Go inlines it: the small wrapper returns false at once when the source is a structured or instantiable type
and the target is one that is not a union, the most common call, and otherwise calls `isSimpleTypeRelatedToWorker`,
which first answers two enum members of the same literal kind (equal values and related enums) and two structured or
instantiable types (only a target union of `undefined`, `null` and `{}` under the assignable or comparable relation)
before its chain of flag tests. The commit notes that both shortcuts give the results of the full chain; only
`relater.go` changes, with no fixture or baseline.

This is an evidence-only entry: tsrs already has these shortcuts, in its own form. `is_simple_type_related_to`
(`crates/tsrs_checker/src/relater_1.rs`, `#[inline(always)]`) answers the same enum-member pair inline (tsrs PRs
https://github.com/oxc-project/tsrs/pull/680 and https://github.com/oxc-project/tsrs/pull/1136) and then, when the
source and target flags both lie in `StructuredOrInstantiable` (its `STRUCTURED` set has the same ten flags), returns
the same unknown-like union check, which is false for every target that is not a union, so Go's new wrapper test
gives the same answer; https://github.com/oxc-project/tsrs/pull/1246 also sends a plain union target with a source that
is neither `any` nor `never` there, a case the full chain answers the same way. Only then does it call the
`#[inline(never)]` worker, whose flag tests match the rest of Go's worker at this commit. The answers are the same as
Go's in every case and the enum-member test stays inline as tsrs measured, so nothing changes. No Rust, test or
generated code changes, so this commit gets no gate of its own; the next gate covers this commit's upstream tree.
The published pin is unchanged.

### 236. `648048e913` — Fix an `instanceof` narrowing of unconstrained type parameters in `getNarrowedTypeWorker`

Upstream `648048e913380d5a4f3f3cb34c09f36617c72b3e` (#65745) fixes the last step of `getNarrowedTypeWorker`
(`checker/flow.go`), which intersects a generic constituent with the candidate when the candidate is related to the
constituent's constraint: a constituent without a base constraint was always intersected, so `x instanceof C` on
`x: T | I` (unconstrained `T`) narrowed `x` to `T & C`, which was assignable to `T` (issue #65735). An absent
constraint now stands for `unknown`, so the candidate must be related to `unknown` (derived from it, for
`instanceof`); here it is not, `x` narrows to `C` and `return x` reports TS2322. Upstream adds the compiler fixture
`unionInstanceofClass.ts`.

tsrs follows in `get_narrowed_type_worker` (`crates/tsrs_checker/src/flow.rs`). No deviation from Go. The published
pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: `unionInstanceofClass` passes its errors, `.types` and
`.symbols` baselines in Go history and in fast mode, and fails its errors and `.types` baselines in both modes without
the change. The 401 variants matching `instanceof`, `narrow`, `guard`, `predicate`, `control` or `flow`
(case-insensitive) pass every baseline they have in both modes, and the 25 `tsrs_checker` integration tests and
warnings-denied Clippy on `tsrs_checker` pass. The gate should gain `unionInstanceofClass` in both histories and lose
nothing. Gate: `g236-648048e91`, or the next gated entry's; results in the batch 7 gate table at the end of this file.

### 237. `a2287367ff` — Fix language service crash on super type arguments before a template literal

Upstream `a2287367ffd18bd8931e94d4d2be06414da73cc8` (#65699) stops the language service from crashing on invalid code
such as ``super<number, string, T> `hello world`;`` (document highlights and find all references on `T` panicked
with "did not expect PropertyAccessExpression to have Identifier in its trivia"). `parseSuperExpression`
(`parser/parser.go`) parsed the type arguments, reported TS2754 and then dropped them, so the parsed `T` lived
outside the tree, inside the range of the recovered `super.` access. When a template follows `super<...>`, the
parser now reports only TS1034 at the template, ends the recovered property access at `super` with a missing
identifier at the `<` (the new `createMissingIdentifierAt`, which `createMissingIdentifier` now calls), and parses a
tagged template that carries the type arguments (`parseTaggedTemplateRest`), so every node is in the tree with
non-overlapping ranges. Without a template, `super<...>` still reports TS2754 as before. Upstream extends the fixture
`taggedTemplatesWithTypeArguments2` (errors, types, symbols and JavaScript baselines change) and adds the Go Fourslash
test `TestSuperTaggedTemplateTypeArgumentsNoCrash` with two baselines.

tsrs follows in `parse_super_expression` (`crates/tsrs_parser/src/parser_3.rs`) and `create_missing_identifier` with
the new `create_missing_identifier_at` (`parser_2.rs`). No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the changed fixture passes all its baselines in Go history and
in fast mode; before the change its errors, types and symbols baselines failed. On 1,564 variants matching super,
template, tagged, type argument and parser fixtures, run before and after the change in both modes with all baselines,
the only difference is that fixture moving from fail to pass, with no failure in either run. The new Fourslash test,
run with the box copy's Cargo pin moved to this commit, passes, and fails without the change with Go's crash; the 392
pinned Fourslash tests matching template, super, tagged, parse, highlight and find all references pass (22 upstream
skips). The `tsrs_parser` tests, warnings-denied Clippy on the crate and `cargo fmt --check` pass. The gate should run
Fourslash. Gate: `g237-a2287367f`, or the next gated entry's; results in the batch 7 gate table at the end of this
file.

### 238. `4b2efbfc27` — Build a set instead of binary searching for denormalized origins

Upstream `4b2efbfc27503ef369659acc4290a85701d53d16` (#65619) speeds up `getUnionTypeWorker` (`checker/checker.go`)
when a union is built from named unions (unions with an alias or an origin): to find the constituents that no named
union contains, it now collects the named unions' constituents in a set once and looks each constituent up there,
instead of a binary search into every named union per constituent, on the grounds that `CompareTypes` returns 0 only
for identical types. Only `checker.go` changes, with no fixture or baseline.

tsrs already did this, as a tsrs-only shortcut from https://github.com/oxc-project/tsrs/pull/299, when there are
several named unions or more than 8 constituents, and only under a total order of types
(`Program::source_files_complete`, false for the auto-import alias resolver, which loads files on demand and where
`compare_types` can return 0 for two distinct types); otherwise it kept Go's binary searches. tsrs now follows Go's
pointer membership in every case: the set is also used without a total order. The binary searches remain only for one
named union with at most 8 constituents under a total order, where `contains_type` finds exactly the identical type
and the answers are the set's (`crates/tsrs_checker/src/checker_13.rs`). Results change only for the alias resolver's
checker, where they now match Go's. No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the 1,312 variants matching `union`, `alias`, `origin`,
`enum`, `literal` or `discriminat` (case-insensitive) pass every baseline they have in both modes (in fast mode
`crossProductUnionIntersectionRepeatedPropDeclarationsNoOOM1` again hit the 60-second limit in the parallel run; see
entry 217), the 25 `tsrs_checker` integration tests and warnings-denied Clippy on `tsrs_checker` pass, and the Go
fourslash tests matching `autoimport`, `import` or `completion`, taken from this commit, run 216 groups with no
failure. The gate should show no pass-list change. Gate: `g238-4b2efbfc2`, or the next gated entry's; results in the
batch 7 gate table at the end of this file.

### 239. `265968360d` — Append decoded AST children into reserved list storage

Upstream `265968360de01b8a3d3a9789f7c9edd0d9cc628b` (#65750) fixes the API decoder for raw node lists, the two node
kinds whose children are a plain node slice rather than a `NodeList` (`SyntaxList.Children` and
`JSDocTypeLiteral.JSDocPropertyTags`). `allocNodeSlice` returns a zero-length slice with the capacity reserved, but
the generated `createChildrenNode` assigned the children by index, so decoding any non-empty raw list panicked with
"index out of range [0] with length 0" (the server recovered it as a `panic:` error): `printNode` of a file whose
JSDoc has an `@typedef {Object}` with `@property` tags failed. The decoder now appends each child, the generator
(`generate-encoder.ts`) emits the same, and a new Go test, `TestDecodeNodes_RawNodeLists`, round-trips a
`SyntaxList` and a `JSDocTypeLiteral` with zero, one and two children.

tsrs follows it. Its decoder reproduced the old panic on purpose (`DecodeError::GoDecoderPanic`, which `tsrs_api`
turned into Go's `panic:` error). `gen-codec.ts` now emits a call to a new `Decoder::raw_node_list`, which collects
the child nodes in order; where Go would append a nil child, it is `DecodeError::MissingChild`, as for every other
required child. Nothing else produced `GoDecoderPanic`, so the variant and its mapping in `tsrs_api`'s `printing.rs`
are gone. A new `decode_nodes_raw_node_lists` test ports Go's. The codec goldens are re-recorded from Go at this
commit (`oracle.mjs`, `goprobe.sh`): besides the server stamp in `manifest.json`, `jsdoc_tags.js` now decodes in Go,
its re-encoding is a `.bin` (was `.err`) that tsrs matches byte for byte, and printing it fails later in Go's printer
("unhandled statement: KindJSImportDeclaration", as its client-encoded twin already did; tsrs's printer stops at the
same statement). Upstream changes nothing under `packages/typescript`, so the SDK copy stays at `c4c1873e1`.
`crates/tsrs_api_codec/README.md` still describes the old panic. No deviation from Go beyond the missing-child error.
The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the `tsrs_api_codec` tests (21, the one ignored as before)
and `tsrs_api` tests (193) and warnings-denied Clippy on both crates pass. Upstream's Node API suites
(`run-upstream.mjs --suite all --source-commit`, no trace) pass 1,169 of 1,172 tests with 3 todo on both the Go oracle
built at this commit and a dev build of tsrs. A probe of `printNode` on three JS files with JSDoc type literals (an
`@typedef {Object}` with `@property` tags, nested `@param` tags, an empty `@typedef`) and on client-built
`SyntaxList` and `JSDocTypeLiteral` nodes with zero to two children gives the same answers on both servers: the
files print, and the bare lists fail in both printers with the same panic text. Compilation, conformance and
Fourslash do not use the API decoder, so the gate should show no pass-list change. Gate: `g239-265968360`, or the
next gated entry's; results in the batch 7 gate table at the end of this file.

### 240. `091247c9f5` — Also track increasing type IDs for base constraint walks

Upstream `091247c9f5f35a82a02699f2725d6b469c0ab1bf` (#65555) fixes base constraints of long chains of indexed
accesses such as `T["a"]["a"]...["a"]` (ten levels, `T extends Box` with `interface Box { a: Box; b: string }`).
`getResolvedBaseConstraint` (`checker/checker.go`) stops descending, after ten levels, at a type whose recursion
identity is already on its stack; every link of such a chain shares `T`'s identity, so a walk that started deep
enough gave up before reaching `Box`, and `x.b` and `y.b` reported TS2339 depending on what the checker had resolved
before. Each stack frame (`baseConstraintFrame`) now also records the type's ID, and `repeatsInBaseConstraintWalk`
counts a repeat only when the identity matches and the new type's ID is not lower: type IDs follow creation order, so
an expanding instantiation (`Foo<T>` to `Foo<Foo<T>>`) has a higher ID and still stops, while a walk into a component
type of the same identity moves to lower IDs and ends by itself. Upstream adds the compiler fixture
`deepIndexedAccessChainConstraint.ts`; the four check-order variants of `deepIndexedAccessChainConstraintCheckOrder`
lose their TS2339 errors and their `.types` and `.symbols` baselines change to match.

tsrs follows in `get_resolved_base_constraint` (`crates/tsrs_checker/src/checker_13.rs`): its stack of frames, kept as
a list through the callers' frames (`BaseConstraintStack`), now holds `BaseConstraintFrame { identity, id }`, and the
new `repeats_in_base_constraint_walk` replaces the identity-only `contains`. Type IDs follow creation order in tsrs
too, within each checker; a fast-mode fork numbers its types after those of the program it shares, so the comparison
means the same there. No deviation from Go. The published pin is unchanged.

Validation, on the dev box with `ts-ref` at this commit: the 5 variants of `deepIndexedAccessChainConstraint` and
`deepIndexedAccessChainConstraintCheckOrder` pass every baseline they have in Go history and in fast mode; without
the change all five fail their errors baseline and four their `.types` and `.symbols` baselines in both modes. The
1,117 variants matching `constraint`, `indexed`, `recurs`, `deep`, `circular`, `generic` or `conditional`
(case-insensitive) pass every baseline they have in both modes, and the 25 `tsrs_checker` integration tests and
warnings-denied Clippy on `tsrs_checker` pass. The gate should gain the new fixture and the changed check-order
variants in both histories and lose nothing. Gate: `g240-091247c9f`, or the next gated entry's; results in the batch
7 gate table at the end of this file.

### 241. `23091b541b` — Parse readonly.Something and keyof.Other

Upstream `23091b541b898c22c9695f72b417bdb631261c37` (#65669) lets a type name a namespace called `keyof`, `unique`,
`readonly` or `infer`, as in `type A = keyof.Option` or `readonly readonly.Option[]`. `parseTypeOperatorOrHigher`
(`parser/parser.go`) took such a keyword as a type operator (or `infer`) even when a dot followed it, so these types
failed to parse. It now checks the new `isContextualTypePrefixKeyword` and, when the next token is a dot, parses a
postfix type (a qualified type reference) as it does for any other name. Upstream adds the fixture
`typeOperatorNamespaceReferences` (types, symbols and JavaScript baselines).

tsrs follows in `parse_type_operator_or_higher` and the new `is_contextual_type_prefix_keyword`
(`crates/tsrs_parser/src/parser_2.rs`); `next_token_is_dot` (`parser_3.rs`) becomes `pub(crate)` for it. The
keyword test comes first, as in Go, so other types pay only that check. No deviation from Go. The published pin is
unchanged.

Validation, on the dev box with `ts-ref` at this commit: the new fixture passes all its baselines in Go history and in
fast mode; before the change its errors, types, symbols and JavaScript baselines failed. On 522 variants matching
keyof, readonly, unique, infer, type operator, qualified name, parser type and conditional type fixtures, run before
and after the change in both modes with all baselines, the only difference is the new fixture moving from fail to
pass; the failures in both runs are other branches' upstream changes (`contextualReturnTypeInferenceUnions` and
`returnTypeInferenceNotTooBroad(checkorder=typesfirst)`, entry 204; `conditionalTypes1` and `inferTypes1`, entry
211; `mappedTypeHomomorphismWithPriorKeyofTChecks1`, entry 220). The `tsrs_parser`, `tsrs_ls` and `tsrs_lsp` tests,
warnings-denied Clippy on the parser and `cargo fmt --check` pass. Gate: `g241-23091b541`, or the next gated entry's;
results in the batch 7 gate table at the end of this file.

### Pin move — `typescript@7.1.0-dev.20261202.1`

The batch ends on the published nightly `typescript@7.1.0-dev.20261202.1`, whose `gitHead` is
`23091b541b898c22c9695f72b417bdb631261c37` (entry 241), and moves the published pin to it, as batch 6's pin move did.
Cargo's `[workspace.metadata.typescript]` (version, commit and nightly), the root and `npm/` TypeScript dev
dependencies, `bench/projects.json`'s `tsgo` and `reference` (no recipe changed) and the two files
`tools/gen-release-version.mjs` writes from Cargo (the release stamp in `crates/tsrs_execute/src/release_generated.rs`
and the `.tsbuildinfo` build identity in `crates/tsrs_incremental/src/release_generated.rs`) now name it;
`tools/gen-check.sh` (9 generators) changes nothing else. The lockfile resolves the nightly with its seven native
packages; their integrities match the npm registry's, and a frozen install succeeds. No workspace manifest changes. The
SDK copy was last synced at `c4c1873e1` by entry 233, and no `packages/typescript/` file changes in
`c4c1873e1..23091b541` (entries 234 to 241; entry 239's decoder fix is Go only), so `sync-upstream.mjs --source-commit`
at the pin rewrites only the commit in `npm/tsrs/UPSTREAM.json`; `sync-upstream.mjs --check` matches its 215 files.
The batch's one new upstream SDK test that runs the client against a server, entry 202's `test/astPredicates.test.ts`,
already joined the copied-test list in that entry. `tools/port/generated.mjs --write` changes only the API inventory
header; at the pin its inventory check passes: `proto.go` has 211 methods, and the six this batch adds are already
classified (entries 226 and 233's two checker queries `Tested` in the checker lane, entries 207 and 209's four
resolution and formatting methods with core). The root package version stays `7.1.0-beta.tsrs9`. Documents that name
the current pin follow it (COMPATIBILITY, DEFAULTS, EMIT, LSP, NODE_API, NODE_API_VALIDATION and the codec and
transport Node test oracles); the README files that name it (npm, codec and checker lane) are updated in a separate
commit. COMPATIBILITY's Node API row, NODE_API and NODE_API_VALIDATION now cite the SDK run below (1,246 tests, 204 of
211 methods), NODE_API's coverage matrix calls its 211 methods the pinned protocol, and NODE_API_VALIDATION's inventory
reads 211 constants. COMPATIBILITY's content-mapper count stays: all 61 content-mapper Fourslash groups pass at the pin.

Version string: Go's source default is still `7.1.0-dev` at the pin (`tsc/internal/core/version.go` does not change in
this batch), so `crates/tsrs_core/src/version.rs` keeps it. The handcrafted module resolver oracle
(`tools/oracle/module/main.go`) was built at the pin, where entry 225 changes `module/resolver.go` and `types.go`, and
rerun on its 18 scenarios: its output equals the committed `crates/tsrs_module/testdata/oracle/expected.jsonl` byte for
byte, and the 55 `tsrs_module` tests pass. Upstream's LSP protocol and JSON-RPC packages do not change in this batch;
the protocol codec oracle (`tools/oracle/lsproto`) was rebuilt at the pin anyway. Its type registry regenerates
unchanged (569 types). At the pin Go gives the committed answers for all 6,872 `oracle.txt` inputs, apart from json/v2's
per-process choice between "cannot unmarshal" and "unable to unmarshal" (3,131 lines), which the test already ignores;
`filename.txt` is unchanged; and a fresh recording at the pin (6,829 lines, not committed) passes the three
`tsrs_lsproto` oracle tests. Entries 216 and 229 (default-project search, document highlights) change language-server
behavior, not protocol types, so this oracle does not cover them. The test runner oracle
(`tools/oracle/testrunner/main.go`) still does not build at the pin (`tsoptions.CommandLineOption` has no `Affects*`
fields); it was already broken before batch 6, and it is left as it is. No standard library file changes in this
batch; tsrs's libraries hash the same as the new nightly's. `build-published.mjs` builds a `noembed` CLI that reports
`Version 7.1.0-dev.20261202.1 (tsrs 7.1.0-beta.tsrs9, microsoft/TypeScript@23091b541b89)`, and `version-check.mjs`
passes against the published compiler (tsbuildinfo `version`, `typesVersions` selection, version and source stamps,
library hash).

Benchmark oracle snapshots: `tsrs_determinism snapshot` rewrote all 22 from the published nightly's Go compiler
(`@typescript/typescript-linux-arm64@7.1.0-dev.20261202.1`, on a Linux arm64 machine with all 22 catalog projects
already prepared), in CI's work directory (`/home/runner/work/_temp/determinism-work`) for the reasons batch 1's pin
move gives. The prepared catalog was linked there file by file, and the 32 absolute symlinks xstate's install makes
were pointed at the copy. All 22 cases passed. Every snapshot changes `typescript_commit` and the reference provenance
(version, native version, binary hash), and 18 change nothing else. Four change their diagnostics, each to one of this
batch's checker changes; their exit status stays 2 and every other diagnostic and their order stay the same.
drizzle-orm loses 22 of its 32 errors: a TS2430 and TS2416 pair in each of 11 query builders (insert in all five
dialect cores, delete and update in gel, pg and sqlite), where the builder's `execute` did not relate to that of the
`QueryPromise<TReturning extends undefined ? … : TReturning[]>` it extends. vscode loses 12 of its 371
(9 TS2345, 2 TS2322 and 1 TS2416), all `resolveAsync` mismatches that ended in "'T' is only assignable to the
non-distributed 'T', but 'T' has been distributed here.". Both come from entry 211, which normalizes distributed type
parameters in conditional type relations. mikro-orm loses its two TS2883 errors (`mockLogger` and `mock` in
`tests/helpers.ts`) and gains `tests/features/non-pk-relation-target/target-key-edge-cases.sqlite.test.ts(123,56):
error TS2589: Type instantiation is excessively deep and possibly infinite.`: entry 204, which produces union types
when instantiating generic contextual types. nuxt keeps its TS2307 and gains two TS2578 errors ("Unused
'@ts-expect-error' directive.") in `packages/schema/src/config/webpack.ts`, on the directives above
`get('build.cssSourceMap')` and `get('build.extractCSS')`, whose calls now type-check: entry 220, which treats mapped
types with substitution constraints as homomorphic. In the same work directory the previous nightly
(`7.1.0-dev.20261120.1`) reproduces the four old snapshots exactly and the new nightly the four new ones, and Go's
`tsc` built at the entries' commits places each change: built at entry 203's commit it gives all four old outputs; at
entry 204's, mikro-orm's new output and the other three old; at entry 210's, the same; at entry 211's, drizzle-orm's
and vscode's new outputs too; at entries 212, 217 and 218, nuxt's old output; and at entry 220's (also 233's and
236's), nuxt's new one (entry 219 changes only upstream's `AGENTS.md`). On the same machine a `ci`-profile build of
this commit passes `tsrs_determinism check` against the new snapshots in all 528 cases (all 22 projects, every
assignment, checker count and repetition), so tsrs matches Go on all four projects after these changes.

Node API: the published oracle was installed with `tools/lib/typescript-reference.mjs --install-oracle`, the step
`setup.sh --published-reference` runs once ts-ref is ready (as at the earlier pins, setup.sh itself does not handle this
linked-worktree checkout), after the upstream client's dependencies were installed from upstream's lockfile at the pin
the way setup.sh does. On Linux the upstream and parity suites, 1,172 tests in 22 files (1,104 at batch 6's pin; this
batch's entries add 68), give 1,169 passes and 3 todos on both the published Go compiler and the nightly-stamped tsrs,
with no failures and no skips. The soft mismatches are those of batch 6's pin: on tsrs, the unported profiling
requests and the two oversized-payload transport cases, and on both servers the buildinfo `version` batch 1's pin
move explains (the golden keeps the source-built server's `7.1.0-dev`). No golden changed or was re-recorded.
`method-coverage.mjs --require-pass` against the published Go compiler and the nightly-stamped tsrs (given by its
resolved path, as before) passes 1,246 of 1,246 SDK tests on both (1,137 at batch 6's pin; this batch's SDK tests add
109), with responses for 204 of 211 methods on both: all six new methods get successful responses, the same 7 methods
as before get none, and every method's response counts are the same on both servers. `npm/sdk/METHODS.md` is
regenerated (its header, the counts, 24 changed rows and the six new rows).

Known Node API differences, unchanged: a fresh recording of the checker lane's Go probe at the pin (`regen.sh` with a
clean TypeScript checkout at `23091b541`, kept out of the tree) was put in place of the committed goldens, with the six
override files (now including entry 203's renumbered kinds and entry 233's conditional roots) emptied, and the
`tsrs_api` tests run against it. The probe and flags tests pass, and the shape test differs in exactly the same 15 of
84 responses as before (14 wrong-kind requests answered with `panic: Invalid type cast`, and `getSymbolAtPosition`
without `file` with `panic: path must not be empty`), which keep tsrs's earlier answers as `docs/NODE_API.md` lists.
So the committed goldens, including their override files, still match Go at the pin everywhere else.

Fourslash: `tools/go-fourslash/run.mjs` extracts its Go tests at the Cargo pin, so this commit is where tsrs's
Fourslash runs pick up the batch's new Go tests. The full suite at the pin, run once against the `dev`-profile
Fourslash server built from this commit, has 4,623 groups: 4,215 pass, 408 are skipped and none fail (4,201 passed and
409 were skipped at batch 6's pin). Compared group by group with the pass list of batch 6's pin gate, nothing is lost,
and the 14 new passes are this batch's Go test changes: the twelve tests entry 201 adds for completion text escaping
and quoting (`TestPathCompletionEscaping`, `TestStringCompletionEscaping`, `TestLiteralCompletionLoneSurrogate` and
nine more), `TestCompletionsJsxAttributeInitializer2`, which entry 201 stops skipping (so one skip fewer), and entry
237's `TestSuperTaggedTemplateTypeArgumentsNoCrash`. No Go fourslash test is renamed or deleted in this batch. The
joined branch's gate had already run them with the Go tests taken from ts-ref (`g241-join` gives the same 4,215 and
408 and the same pass list). All 61 `ContentMapper` groups pass.

Checked on a Linux arm64 machine (this commit, ts-ref at `23091b541`): `tools/gen-check.sh` (9 generators),
`generated.mjs --check` and `sync-upstream.mjs --check` report no stale output; the dev CLI, test runner, determinism
task, Fourslash server, `ci`-profile CLI and `noembed` nightly-stamped CLI build; `cargo check -p tsrs_wasm -p tsrs_lint
--lib --target wasm32-wasip1` with the nightly version stamp passes; the `tsrs_core` (167), `tsrs_execute` (42),
`tsrs_api_transport` (38, including the pinned Node client round trip), `tsrs_module` (55), `tsrs_tsoptions` (87),
`tsrs_api` (193, including the method inventory and the pinned Go differential), `tsrs_incremental` (32) and
`tsrs_lsproto` (42) tests pass, as do `tsrs_cli`'s two build-identity tests; and the nightly's JavaScript client
decodes tsrs's codec encodings like the Go server's (19 encodings, 2,687 lines, no mismatch). Checked locally on macOS:
the source lint, the script check, a frozen install and `git diff --check`. Not run: the packed-package consumer smoke
test, for the reason batch 1's pin move gives. Gate: `g242-pin-23091b541`; results below.

`g242-pin-23091b541` gated this commit together with the README commit and passed every stage: 14,076 passes in Go
history and 14,065 with `--fast` with no failure in any baseline, no pass list changed from the joined branch's gate,
regressions, source lint, generated code (9 generators), Clippy, workspace 1,806, scenarios 741 of 772 with none lost,
Fourslash 4,215 with none lost and none failing, the SDK copy at `23091b541`, and the Node API suites 1,169 of 1,172
on Go (built from ts-ref) and on tsrs. Afterwards this commit also corrected the `--locale` row of
`docs/COMPATIBILITY.md` (the gzip archives come from entry 208's `61cec26ce`); nothing else changed.

### Batch 7 gate table

As in batch 6, the full gate ran every few entries and on entries that touch type creation, caching or instantiation.
The batch was ported in three branches at once, from batch 6's last commit, on files no other branch's entries
touched (apart from separate additions to `scanner.rs` and the checker's `types.rs`): the first with the checker and
language service entries and those that only touch upstream's CI, tools or PGO file (197, 199, 201, 204, 211, 212,
214, 217-220, 228, 232, 234-236, 238, 240), the second with transformer, watch, LSP, CommonJS, declaration emit,
showConfig and parser entries (198, 200, 216, 221, 222, 224, 227, 229-231, 237, 241), and the third with the SDK copy,
the API, the AST generator, localization and dependencies (202, 203, 205-210, 213, 215, 223, 225, 226, 233, 239). The
branches were then replayed onto one branch in upstream order (this notes file and one table row in
`docs/COMPATIBILITY.md` needed merging) and rebased onto `main`, which by then had batch 6 and its fast-mode stealing
follow-up. The gates ran on two Linux arm64 machines, as in batch 6. The first and third branches' gates had `ts-ref`
at the gated entry's upstream commit, so they also ran the other branches' new upstream fixtures and generated
sources without those branches' code; the second branch's gates had `ts-ref` at batch 6's upstream commit, so they
ran upstream's older baselines for the fixtures its own entries change. Every failure below is one of those, named
in the row; the joined gate has none. `g241-join-ab` gated the first two branches joined, as an early check.

| Gate | Entries | Passes (Go / fast) | Pass lists | Other stages |
| --- | --- | ---: | --- | --- |
| `g204-b96365b4e` | 197, 199, 201, 204 (first) | 14,062 / 14,051 | +16; 4 `.js` baselines lost in each mode: the `privateName*CallExpression` fixtures entry 198 changes | Fourslash 4,214; generated code and two workspace tests read entry 203's AST and API from `ts-ref` |
| `g211-46074db1a` | 211 | 14,063 / 14,052 | +24, as above | workspace 1,775 and those two |
| `g217-298282ded` | 212, 214, 217 | 14,065 / 14,054 | +40, as above | as above |
| `g218-5a757e98d` | 218 | 14,066 / 14,055 | +44, as above | as above |
| `g220-eebb8dc40` | 219, 220 | 14,068 / 14,057 | +60, as above | as above |
| `g234-0fe802e56` | 228, 232, 234 | 14,072 / 14,061 | +84, as above, and `moduleExportsUnaryExpression` (222) | entry 230's fixture crashes without 230; showConfig (231) and content mapper (225) scenarios |
| `g236-648048e91` | 235, 236 | 14,073 / 14,062 | +92, as `g234` | as `g234` |
| `g240-091247c9f` | 238, 240 | 14,073 / 14,062 | +100, as `g234`, and `taggedTemplatesWithTypeArguments2` (237) | Fourslash 4,214, entry 237's new test failing |
| `g222-6327ae166` | 198, 200, 216, 221, 222 (second) | 14,060 / 14,049 | unchanged | workspace 1,784; Fourslash 4,201 |
| `g231-1d7796ad1` | 224, 227, 229-231 | 14,060 / 14,049 | unchanged | workspace 1,783; a `tsrs_cli` test still expected the old `--showConfig` output (fixed in entry 231); the showConfig scenario list needs 231's upstream baselines |
| `g241-23091b541` | 237, 241 | 14,059 / 14,048 | `taggedTemplatesWithTypeArguments2`, whose baselines entry 237 rewrites | Fourslash 4,201 |
| `g207-8e8b07711` | 202, 203, 205-207 (third) | 14,059 / 14,048 | the first branch's fixtures (198, 199, 204) | workspace 1,784; Node API 1,117/1,120; entry 201's 13 new Fourslash tests failing |
| `g215-b9f8778ca` | 208-210, 213, 215 | 14,057 / 14,046 | as above, and 211's and 212's fixtures | Node API 1,163/1,166 |
| `g225-6d32887ee` | 223, 225 | 14,062 / 14,051 | as above | workspace 1,791; Node API 1,163/1,166 |
| `g239-265968360` | 226, 233, 239 | 14,063 / 14,052 | as above | workspace 1,793; Node API 1,169/1,172 |
| `g241-join-ab` | first and second, joined on `main` | 14,076 / 14,065 | +120, none lost | workspace 1,787; Fourslash 4,215; the third branch's items only |
| `g241-join` | 197-241, joined on `main` | 14,076 / 14,065 | +120, none lost | workspace 1,806; scenarios 741 of 772; Fourslash 4,215; Node API 1,169/1,172 |
| `g242-pin-23091b541` | pin, README commit | 14,076 / 14,065 | unchanged since `g241-join` | workspace 1,806; Fourslash 4,215; Node API 1,169/1,172 |
| `g242-final` | review fixes (below) | 14,076 / 14,065 | unchanged | workspace 1,806; scenarios 741 of 772; Fourslash 4,215; Node API 1,169/1,172 |

Node API counts are the same on Go (built from ts-ref) and tsrs at every gate that ran them (3 upstream `todo` tests).
The fast history passes 11 fewer than Go history at every gate: the check-order variants that Go also skips when
files are checked in parallel.

### Batch 7 catalog check

Release builds on one AWS m8g.8xlarge, all 22 benchmark catalog projects (`-p <project> --noEmit --incremental false
--pretty false`). The final code (with the review fixes below; the pin commit changes only metadata) prints
byte-identical diagnostics and exit codes to the published Go compiler `typescript@7.1.0-dev.20261202.1` on all 22
projects, both in default mode and with `--fast`; so did the joined code before the review fixes, and the first two
branches joined, with the same counts. Compared with batch 6's last check, no project's Types
or Instantiations gap to Go moves by more than 0.02 points, and Symbols equal Go's on 21 projects; lobehub has 2 fewer
single-threaded and 5 fewer with four checkers, as before.

Four projects' output changes against `main`, each now matching Go (attributed with Go builds at each checker entry):
vscode loses 12 errors (2 TS2322, 9 TS2345, 1 TS2416) and drizzle-orm 22 (11 TS2430, 11 TS2416) with entry 211;
mikro-orm's 2 TS2883 become 1 TS2589 with entry 204; nuxt gains 2 TS2578 (an unused `@ts-expect-error`) with entry
220. Against `main`, the final code runs +0.85% instructions (geometric mean) and +0.78% peak RSS in default mode,
and +1.07% and +0.70% with `--fast`, all from mikro-orm: +32.5% instructions, +18% peak RSS and +21% wall time in
default mode, +37.0%, +19% and +22.5% with `--fast`. Entry 204 causes it in Go too: Go's mikro-orm check goes from
16,859,231 to 37,159,231 instantiations (132,628 more symbols, 156,334 more types) and its single-threaded check time
from 13.7 s to 16.6 s (+21%) at that commit, and tsrs follows (+19.7%, 6.2 s to 7.4 s), with counts equal to Go's
before and after. Without mikro-orm the geometric mean is -0.45% instructions and +0.02% peak RSS in default mode
and -0.39% and -0.11% with `--fast`; no other project is slower by more than 0.30%, and cal-diy, nuxt, sentry and
next-packages-next are 1.3% to 2.8% faster. With `--fast`, the catalog runs 5.2% fewer instructions than in default
mode (geometric mean, single-threaded), against 7.7% before batch 1's switch to upstream's member layouts and 5.7%
right after it; date-fns, formbricks-web and mikro-orm save 3.0%, 5.6% and 16.3% (9.1%, 11.9% and 22.8% before the
switch).

### Batch 7 review

An independent review by a model from another provider than the port's (Gemini 4 Neon) compared each commit with its
Go commit and reported no high, 3 medium and no low findings; it found the other ports faithful, the evidence-only
entries' claims true, and every re-recorded golden taken from Go. Fixed in their entries: in `--fast`, the base-type
cycle reset now also clears the constraints cached while the cycle's base types were being resolved, both the
indexed access constraint entry 218 adds and the older base constraint cache, which had the same gap before this
batch, so a file that uses a generic `B[K]` of a cyclic `B` no longer gets TS2536, TS2344 or TS2339 only when it is
checked before the cycle (218; the review's example needed a type literal and a type argument to show it; two
regression cases, one per order); and `getEffectiveTypeRoots` and `getTsBuildInfoEmitOutputFilePath` now take the
client's compiler options as Go does, without resolving paths against the session's directory, and answer Go's
panics with Go's text, byte-identical to the published Go server on 89 requests (207; the review's third example was
itself wrong, as Go panics there). Not changed: the 13 locales' new TS2884 translations stay unused because tsrs
ignores `--locale`, as documented (206, like entry 185). `createModuleResolver` also decodes its compiler options
with the paths resolved; it predates this batch, was not checked against Go here, and is left for a follow-up. Issue
#1271 later made it take them as sent too.

## Batch 8: `7.1.0-dev.20261202.1` → `7.1.1-rc`

Batch 8 moves the pin from the last nightly of batch 7 to the 7.1 release candidate, the `v7.1-rc` tag
`75280642094620aaa7fa01077be1f456d0178655` on upstream's `release-7.1` branch, published as `typescript@7.1.1-rc`.
`git rev-list --reverse --topo-order 23091b541..75280642` lists 16 commits. Because batch 7's pin is a main commit and
the tag is on the release branch, the list starts with the two beta commits of that branch (entries 242 and 243),
which tsrs has carried since the beta. Then come ten main commits that the release branch merged (entries 244-253),
the merge itself (254), the version bump (255) and two cherry-picks (256, 257).

### 242. `942a59d308` — Bump version to 7.1.0-beta

Upstream `942a59d3081b005869bc2938953520b3f22b4702` is the release branch's first commit: it sets
`tsc/internal/core/version.go` to `7.1.0-beta` and the release version in `Herebyfile.mjs`. tsrs ported it before this
catch-up began, as entry 1 of `notes/typescript-7.1-beta-ports.md` (tsrs `f0cea148`, an ancestor of `main`), and the
rest of that commit's effect was taken back on purpose: batch 1's pin move set `crates/tsrs_core/src/version.rs` back to
`7.1.0-dev`, main's value, when the pin moved to a main nightly. The version string the RC uses comes with entry 255.
It appears in this batch's list only because the release branch is not an ancestor of batch 7's pin. Nothing changes;
this is an evidence-only entry and gets no gate. The published pin is unchanged.

### 243. `3e9236361f` — Merge main into `release-7.1` (`v7.1-beta`)

Upstream `3e9236361fa97a9e6c685f4833ac457ae2d8c50a` is the beta tag, the merge of entry 242 with main at `d7d39da5c4`;
it has no conflict-resolution edits. tsrs recorded it as entry 4 of `notes/typescript-7.1-beta-ports.md` (tsrs
`2bae8723`, an ancestor of `main`), and batch 1 started from it. Like entry 242 it is listed here only because the
release branch is not an ancestor of batch 7's pin. Nothing changes; this is an evidence-only entry and gets no gate.
The published pin is unchanged.

### 244. `d51b64b7aa` — Normalize URI-valued DocumentIdentifier inputs

Upstream `d51b64b7aa28fd2813f19aa6571bd486ccb53ceb` (#65646) makes the API decode the `uri` of a `{ uri }` document
identifier as an `lsproto.DocumentUri`, so it gets the language server's URI normalization and validation instead of
being taken as given: `file:/a.ts`, `file:a.ts` and `/a.ts` all become `file:///a.ts`, and a malformed URI is an
invalid request. A client that passes such a URI to a module resolver or a snapshot request now gets the file it
named. In `lsproto.unmarshalURI`, a `file` URI no longer keeps the single slash after the scheme (`OmitHost` is
cleared), and an opaque path (`file:a%20b.ts`) is unescaped with `url.PathUnescape`, its escape errors reported as
an invalid URI. Upstream adds Go tests for both and sync and async SDK tests that resolve modules through the four
URI spellings.

tsrs follows it. `tsrs_lsproto`'s `unmarshal_uri` keeps decoding the JSON string and leaves the rest to a new
`normalize_uri`, which clears `omit_host` and unescapes an opaque path with a port of `url.PathUnescape`; the API calls
it through `DocumentUri::from_json_string`. The three places that decode a document identifier (`wire.rs` for the
core methods, `checker/params.rs` for the checker methods and `predecode.rs`, which checks every request's params the
way Go decodes them) now normalize the URI and, for a bad one, give Go's text,
`cannot unmarshal into Go lsproto.DocumentUri within "<pointer>": invalid URI "<uri>"`, recorded from Go built at this
commit for bad escapes in hierarchical, opaque and non-file URIs, a `file:////` path and a bad URI in a list. The
SDK copy is synced at this commit (the new sync and async tests). Upstream's new `TestUnmarshalURI` cases are added
to `lsp_json_test.rs`, and `config_test.rs` gets `uri_document_identifiers_are_normalized_and_validated`, which
covers the 15 new `TestDocumentIdentifierUnmarshalJSON` cases through a real session on an in-memory file system
with upstream's `/workspace/...` paths: four spellings of a URI with `%20` read the same `tsconfig.json`; the
authority, empty `file://`, `untitled:` and `vscode-remote:` URIs and a plain `file:` string name the file Go
names; and the bad URIs give Go's errors. Each valid URI also checks the decoded URI Go records. The protocol
oracle's inputs (`tools/oracle/lsproto`)
have no single-slash or opaque `file` URI, so its recorded answers do not move; the pin move reruns it.

Validation on the dev box: `tsrs_lsproto` 42 and `tsrs_api` 194 integration tests, Clippy on both crates, and the
SDK's `api.test.ts` suites (909 tests) pass against Go built at this commit and against tsrs. Gate: the next gated
entry's (`g245-510df88ad`); results in the batch 8 gate table at the end of this file.

### 245. `510df88ada` — Fix NodeBuilder porting bug

Upstream `510df88ada37d984c5d3c3b1110db426bfb68144` (#65753) fixes a flag in the Go port of the node builder:
`typeParametersToTypeParameterDeclarations` tested the target symbol for `SymbolFlagsAlias` (an import alias) where
TypeScript's `typeParametersToTypeParameterDeclarations` tests `TypeAlias`, so a type alias got no type parameter
declarations, for example from the API's `symbolToTypeParameterDeclarations` (which returned `undefined` for
`type Alias<T extends string = "default", U = T>`). Upstream's sync and async SDK tests now check a type alias next to
the interface, and a plain type alias, which still gets none. No compiler baseline changes.

tsrs had copied the same flag: `type_parameters_to_type_parameter_declarations` (`nodebuilderimpl_1.rs`) now tests
`SymbolFlags::TypeAlias`, as Go does. The SDK copy is synced at this commit. Validation on the dev box: Clippy on
`tsrs_checker`, and the SDK's `api.test.ts` suites (909 tests, including both changed tests) pass against Go built at
this commit and against tsrs. Gate: `g245-510df88ad` (with entry 244); results in the batch 8 gate table at the end of
this file.

### 246. `3256233e6b` — Use the work disk for temp files in release maintenance

Upstream `3256233e6b25fbd2cebd3b5cacf134671fdc1949` (#65765) sets `TMPDIR` to the agent's temp directory for two
steps of `tools/pipelines/release-maintenance.yml`, upstream's Azure pipeline that syncs and publishes release
branches. tsrs has no copy of that pipeline. The upstream `tsc/` tree (`62669f512552`) and `packages/typescript/`
tree (`381f41f4c8e5`) are identical before and after the commit, so no compiler, SDK, fixture or generated input
changes. This is an evidence-only entry and gets no gate of its own. The published pin is unchanged.

### 247. `b78e06c2ff` — Remove overly-strong agent validation instructions

Upstream `b78e06c2ff3858dff7a7da72dd8c2601a28d2226` (#65758) removes from upstream's `AGENTS.md` the instruction that
coding agents must run `npx hereby validate` (or `--all` after tool changes) at the end of every session; the
`--api` advice stays. These are rules for working in upstream's repository; tsrs has its own `AGENTS.md` and
`CONTRIBUTING.md`, which do not follow upstream's (as for entries 07, 154 and 219). The upstream `tsc/` tree
(`62669f512552`) and `packages/typescript/` tree (`381f41f4c8e5`) are identical before and after the commit. This is
an evidence-only entry and gets no gate of its own. The published pin is unchanged.

### 248. `29d4cade11` — Use exact files in virtual tsconfig for public API check test

Upstream `29d4cade116320e292cb6e125beaa598ecd08f27` (#65767) changes only `packages/typescript/scripts/checkPublicApi.test.ts`,
the test of upstream's own public-API lint script: each virtual package's `tsconfig.json` now lists its files
exactly, so a library directory mounted from the host is not picked up as a root file, and a new test checks that.
The script and its test are upstream's release tooling; `npm/sdk/sync-upstream.mjs` copies the SDK's sources, schemas
and the API test files tsrs runs, not `scripts/`, and the server behaviour the test uses does not change. The upstream
`tsc/` tree (`62669f512552`) is identical before and after the commit, and `sync-upstream.mjs --check` at this commit
finds every copied file unchanged (only the recorded commit differs). This is an evidence-only entry and gets no gate
of its own. The published pin is unchanged.

### 249. `11648117da` — Return declared type from getTypeAtLocation for names inside type references

Upstream `11648117da05f21134904a088ab9e8c4cea926d2` (#65761) makes `getTypeAtLocation` answer for the name inside a
type reference (`Foo` in `x: Foo`, `NS.Bar` and its `Bar`, and the same in an `implements` clause) with the declared
type of the symbol it names, where it used to return the error type. `IsPartOfTypeNode` is true for such an
identifier, qualified name or property access, so `getTypeOfNode` passes it to `getTypeFromTypeNode`, and
`getTypeFromTypeNodeWorker` now has a case for those three kinds that looks up the symbol (`getSymbolAtLocation`,
errors not ignored) and returns `getDeclaredTypeOfSymbol`, or the error type when there is no symbol. Editors and API
clients that ask for the type at such a name see it. Upstream adds the Go test
`TestGetTypeAtLocationOfTypeReferenceName`; no baseline changes.

tsrs follows it: `get_type_from_type_node_worker` (`checker_11.rs`) gets the same case, with Go's comment. The Go
test is mirrored in a new `crates/tsrs_compiler/tests/integration/checker_test.rs` (the checker crate cannot build a
program in its own tests), with the same files, bundled libraries and assertions; it fails without the change.
Validation on the dev box: that test and Clippy on `tsrs_checker` and `tsrs_compiler`. Gate: `g249-11648117d` (with
entries 246-248); results in the batch 8 gate table at the end of this file.

### 250. `0e60ff96aa` — Make release maintenance parameters optional when run manually

Upstream `0e60ff96aa65aa4bc07d86e98967272c12cdd1e8` (#65768) gives the string parameters of
`tools/pipelines/release-maintenance.yml` a one-space default instead of an empty one, so the pipeline can be queued
by hand without filling them in. tsrs has no copy of that pipeline. The upstream `tsc/` tree (`d45d54614906`) and
`packages/typescript/` tree (`df6a881ceb2a`) are identical before and after the commit. This is an evidence-only
entry and gets no gate of its own. The published pin is unchanged.

### 251. `bac75107fd` — Script to fill out missing API functions

Upstream `bac75107fdb246213b28b7ee1aa8a0f0cb09753b` (#64749) adds a report of how the new JavaScript API covers the
TypeScript 6 API: `tools/scripts/gen/apiDiff.mts` compares TypeScript 6.0.3's `typescript.d.ts` with the SDK's
public entry points and writes the methods without a counterpart to `tsc/testdata/apiDiff.txt`, skipping those that
`tsc/testdata/apiDecisions.md` maps or triages (`apiDecisions.mts` reads that table), and `Herebyfile.mjs` runs it as
`generate:api-diff` and at the end of `generate`. It is upstream's planning tool for the SDK; no server, SDK or
compiler code changes. The upstream `tsc/internal/` tree (`2ec48092314e`) and `packages/typescript/` tree
(`df6a881ceb2a`) are identical before and after the commit; the two new `tsc/testdata` files are outputs and inputs
of the report, which nothing in tsrs reads (tsrs's own record of the SDK's method coverage is `npm/sdk/METHODS.md`).
This is an evidence-only entry and gets no gate of its own. The published pin is unchanged.

### 252. `872ef782e0` — Fix `isNameFirst` effect on Go VisitEachChild and RemoteNode.forEachChild

Upstream `872ef782e0cc633089c1b13c3aee0e574ee82b59` (#65769) makes every traversal of a JSDoc `@param` or `@property`
tag visit its children in source order. `ForEachChild` already visited the name before the type expression only when
`IsNameFirst` is set (`@param x {string}`) and the type first otherwise (`@param {string} x`), but Go's
`visitEachChild_JSDocParameterOrPropertyTag` always visited the name first, and so did the JavaScript client's
`RemoteNode.forEachChild` and `childrenIter`, which follow the encoding's child order. Now `VisitEachChild` follows
`IsNameFirst`; the API encoder keeps encoding the children in member order (tag name, name, type expression, comment,
the order of the child property mask bits) through a new `visitChildrenInEncodingOrder`, used by `encodeTree` and
`BuildNodeIndexTable`, so encodings and node indices do not change; and the SDK's generated `RemoteNode` hands the two
tag kinds to the AST's hand-written `forEachChildOf…` and `yieldEachChildOf…` functions (generator
`tools/scripts/tsc/generate-encoder.ts`). The encoder's documentation now says member order. Upstream adds Go tests
for both orders (`TestVisitEachChildJSDocParameterTagOrder`, `TestDecodeNodes_JSDocParameterTag`), a client encoder
test and sync and async API tests.

tsrs follows it. `visit_each_child_jsdoc_parameter_or_property_tag` (`tsrs_ast/src/ast.rs`; `for_each_child` already
followed `is_name_first`) visits the name and type expression in Go's order and checks the required children after
both visits, as Go does. `tsrs_api_codec`'s encoder gets `visit_children_in_encoding_order`, used for the root and
every node by the one walk that both `encode_tree` and `build_node_index_table` share, with the public `visit_node`
for the three children and the `VisitNodes` hook for the comment, as in Go. The codec generator's comment on
`children_property_mask` says member order, as Go's encoder now does (`generated.rs` regenerated; no code change).
The SDK copy is synced at this commit (the generated `RemoteNode`, the encoder test and the API tests); tsrs's own
patches still apply. The Go tests are mirrored: `visit_each_child_jsdoc_parameter_tag_order` in the AST crate's
`deepclone_test.rs` (with Go's `getChildren` helper) and `decode_nodes_jsdoc_parameter_tag` in the codec's
`decoder.rs`; each fails without its half of the change.

Validation on the dev box: `tsrs_ast` (37) and `tsrs_api_codec` (22, including the Go golden encodings, which do not
change) tests, Clippy on both crates, and all 22 Node API suite files, 1,176 tests (1,173 pass, 3 upstream `todo`),
against Go built at this commit and against tsrs. Gate: `g252-872ef782e` (with entries 250 and 251); results in the
batch 8 gate table at the end of this file.

### 253. `db0cce3525` — Rehash recently modified codegen inputs

Upstream `db0cce35250e173f9b5d98568ecab69bfa73f9f4` (#65770) fixes the input fingerprint cache of upstream's own
code generators (`tools/scripts/gen/utils.mts`): a file modified less than two seconds before it was hashed is hashed
again next time instead of trusting its unchanged timestamps, with tests in `generatedFile.test.mts`. tsrs's
generators (`tools/gen-check.sh`) do not use that script. The upstream `tsc/` tree (`b97436d3ab9c`) and
`packages/typescript/` tree (`4d5b3cafe731`) are identical before and after the commit. This is an evidence-only entry
and gets no gate of its own. The published pin is unchanged.

### 254. `0f2841184c` — Merge main into `release-7.1`

Upstream `0f2841184c7904612fd1c24e5e7a5e366664c4be` merges main at entry 253 into the release branch at the beta tag
(entry 243). `git show --remerge-diff` shows one conflict, in `Herebyfile.mjs`, resolved to the release branch's
`typeScriptReleaseVersion` of `7.1.0-beta`; no Go or SDK code is touched by the resolution. Against entry 253 the merge
differs only in that constant and in `tsc/internal/core/version.go`, which keeps the release branch's `7.1.0-beta`;
the `packages/typescript/` tree is the same. So the merge brings entries 244-253 into the release branch and nothing
else. tsrs takes none of the release branch's beta version: entry 255 sets the version the RC ships. This is an
evidence-only entry and gets no gate of its own. The published pin is unchanged.

### 255. `5987069e5c` — Bump version to 7.1.1-rc

Upstream `5987069e5c3b266914de45ce0caeadc3871037ca` is the release branch's version bump for the release candidate:
`tsc/internal/core/version.go` goes from `7.1.0-beta` to `7.1.1-rc`, and `Herebyfile.mjs`'s release version with it.
The version is what `tsc --version` prints in a build that is not stamped with a package version, the `version` a
`.tsbuildinfo` records, and the compiler version a `typesVersions` entry in `package.json` is matched against (Go's
test harness replaces it with `FakeTSVersion`, so no baseline changes).

tsrs had main's `7.1.0-dev` (batch 1's pin move took it back from the beta's), so `crates/tsrs_core/src/version.rs`
now defaults to `7.1.1-rc`, the reverse of that step and the same kind of change as the beta port's entry 1;
`version_major_minor` stays `7.1`. Two records taken from Go name the version and were taken again from Go built at
this commit: the handcrafted module resolver oracle (`tools/oracle/module/main.go`, rerun on its 18 scenarios)
changes only the four `typesVersions` trace arguments from `7.1.0-dev` to `7.1.1-rc`, and re-recording the Node API
parity goldens (`run-upstream.mjs --record` with Go's `tsc`, which reports `Version 7.1.1-rc`) changes only the
build information `version` in `tools/node-api/tests/golden/build.soft.json`; each file is byte-identical to the old
one with the version substituted back. `docs/EMIT.md` and `docs/DEFAULTS.md` give the new source default. The npm
packages stamp their own version, so the published pin's version moves in the pin commit at the end of the batch.

Validation on the dev box: the dev CLI reports `Version 7.1.1-rc`; the `tsrs_core` (167), `tsrs_module` (55),
`tsrs_incremental` (32), `tsrs_execute` (42) and `tsrs_cli` (127) tests and Clippy on `tsrs_core` pass, and the Node
API build test has no soft mismatch on tsrs. Gate: `g256-8a8b103d5` (with entries 253-256); results in the batch 8
gate table at the end of this file.

### 256. `8a8b103d5a` — Pick #65398 (avoid crashing on invalid thenables in async generators) into release-7.1

Upstream `8a8b103d5a1f9d11e9c37c8b3491ccd4b9b9cbf3` (#65773) cherry-picks main's #65398 into the release branch: in
`checkAndAggregateYieldOperandTypes`, an async generator `yield` whose operand has no awaited type (an object with a
callable `then` that is not a valid promise, TS1321) no longer adds a nil yield type. Go used to crash building the
union when such a `yield` sat beside other yields (`yield { then() {} }; yield 1;`); now the other yields give the
generator's yield type, and a generator whose yields are all invalid still gets `never`. The new compiler fixture
`asyncGeneratorInvalidThenable` (eight generators, including a synchronous one and a `yield` whose result is used)
records the errors, types and symbols.

tsrs already behaved this way: its own #1091 (tsrs `47d7e414`) skipped the missing type in
`check_and_aggregate_yield_operand_types` (`checker_10.rs`), the same check upstream now makes, and documented the
crash as a difference from tsgo. The code is unchanged apart from the comment that described Go's old behaviour. The
difference is gone, so `docs/COMPATIBILITY.md` now says tsgo gives the same yield type since the RC and names the new
fixture. The CLI regression test `async_generator_missing_yield_type.rs` keeps its expected output, which had to be
tsrs's while Go crashed: Go built at this commit prints it byte for byte (TS1321 and the TS2322 naming
`AsyncGenerator<number, void, unknown>`), and the header now says so. Go at this commit also gives the expected
output of the regression fixture `async-generator-invalid-thenable-yield` (#1091's, all-invalid generators) exactly.

Validation on the dev box: `asyncGeneratorInvalidThenable` passes its error, `.types`, `.symbols` and JavaScript
baselines in Go history and with `--fast`, and the CLI test passes. Gate: `g256-8a8b103d5` (with entries 253-255);
results in the batch 8 gate table at the end of this file.

### 257. `7528064209` — Pick #65779 (Temporarily disable 1ES SDL ESLint) into release-7.1

Upstream `75280642094620aaa7fa01077be1f456d0178655` (#65780), the `v7.1-rc` tag, cherry-picks a change to five of
upstream's Azure pipeline definitions (compliance, the TypeScript and VS Code extension builds and publishes): the
1ES template's SDL ESLint scan is turned off because its npm install is broken. tsrs has no copy of those pipelines.
The upstream `tsc/` tree (`3b6f92e68142`) and `packages/typescript/` tree (`4d5b3cafe731`) are identical before and
after the commit. This is an evidence-only entry and gets no gate of its own. The published pin is unchanged here; the
next commit moves it to this tag.

### Pin move — `typescript@7.1.1-rc`

The batch ends on the published release candidate `typescript@7.1.1-rc` (npm dist-tag `rc`), whose `gitHead` is the
`v7.1-rc` tag `75280642094620aaa7fa01077be1f456d0178655` (entry 257), and moves the published pin to it, as batch 7's
pin move did. Cargo's `[workspace.metadata.typescript]` names it (`version` and `nightly` are both `7.1.1-rc`: the
`nightly` field holds the npm package built from the commit, which for a tagged prerelease is that version, as at the
beta), and so do the root and `npm/` TypeScript dev dependencies, `bench/projects.json`'s `tsgo` and `reference` (no
recipe changed) and the two files `tools/gen-release-version.mjs` writes from Cargo (the release stamp in
`crates/tsrs_execute/src/release_generated.rs` and the `.tsbuildinfo` build identity in
`crates/tsrs_incremental/src/release_generated.rs`); `tools/gen-check.sh` (9 generators) changes nothing else. The
lockfile resolves the RC with its 21 native packages; their integrities match the npm registry's, and a frozen install
succeeds. The RC and its native packages were published on 12-4 at 18:25 UTC, under pnpm's minimum release age, so
pnpm added all 22 to `minimumReleaseAgeExclude` in `pnpm-workspace.yaml`, as the beta needed two such exceptions;
they can go once the packages are older. The SDK copy was last synced at `872ef782e` by entry 252, and no
`packages/typescript/` file changes in entries 253-257, so `sync-upstream.mjs --source-commit` at the pin rewrites only
the commit in `npm/tsrs/UPSTREAM.json`; `sync-upstream.mjs --check` matches its 215 files. `tools/port/generated.mjs
--write` changes only the API inventory header: `proto.go` still has 211 methods. The root package version stays
`7.1.0-beta.tsrs9`. Documents that name the current pin follow it (COMPATIBILITY, DEFAULTS, EMIT, LSP, NODE_API,
NODE_API_VALIDATION and the codec and transport Node test oracles); the README files that name it are updated in a
separate commit. COMPATIBILITY's Node API row and NODE_API and NODE_API_VALIDATION cite the SDK run below.

Version string: entry 255 already moved the source default to `7.1.1-rc`. `build-published.mjs` builds a `noembed`
CLI that reports `Version 7.1.1-rc (tsrs 7.1.0-beta.tsrs9, microsoft/TypeScript@752806420946)`, and `version-check.mjs`
passes against the published compiler (tsbuildinfo `version`, `typesVersions` selection, version and source stamps,
library hash). No standard library file changes in this batch. The handcrafted module resolver oracle
(`tools/oracle/module/main.go`), built at the pin and rerun on its 18 scenarios, gives the committed
`crates/tsrs_module/testdata/oracle/expected.jsonl` byte for byte (entry 255 re-recorded it; no resolver code changes
after that). Entry 244 changes upstream's `lsproto.unmarshalURI`, so the protocol codec oracle (`tools/oracle/lsproto`)
was rebuilt at the pin: its type registry regenerates unchanged, Go gives the committed answers for all 6,872
`oracle.txt` inputs (apart from json/v2's per-process choice between "cannot unmarshal" and "unable to unmarshal",
which the test already ignores), and `filename.txt` is unchanged; the inputs contain no single-slash or opaque `file`
URI, the cases entry 244 changes, which its own tests cover. The test runner oracle (`tools/oracle/testrunner/main.go`)
still does not build at the pin (`tsoptions.CommandLineOption` has no `AffectsProgramStructure`), as before.

Benchmark oracle snapshots: `tsrs_determinism snapshot` rewrote all 22 from the RC's Go compiler
(`@typescript/typescript-linux-arm64@7.1.1-rc`), in CI's work directory (`/home/runner/work/_temp/determinism-work`)
for the reasons batch 1's pin move gives, with the prepared catalog hard-linked there and the absolute symlinks of
xstate's install pointed at the copy. All 22 cases passed, and every snapshot changes only `typescript_commit` and the
reference provenance (version, native version, binary hash): no project's diagnostics or exit status move from batch
7's nightly to the RC. On the same machine a `ci`-profile build of this commit passes `tsrs_determinism check` against
the new snapshots in all 528 cases.

Node API: the published oracle was installed with `tools/lib/typescript-reference.mjs --install-oracle` (it reports
`Version 7.1.1-rc`), after the upstream client's dependencies were installed from upstream's lockfile at the pin. On
Linux the upstream and parity suites, 1,176 tests in 22 files (1,172 at batch 7's pin; this batch's SDK tests add
four), give 1,173 passes and 3 upstream `todo` tests on both the published Go compiler and the RC-stamped tsrs, with
no failures and no skips. The published Go compiler now has no soft mismatch: the build information `version` that
entry 255 re-recorded is the RC's on both the source-built and the published server. On tsrs the soft mismatches are
the known ones (the unported profiling requests and the two oversized-payload transport cases). No golden changed here.
`method-coverage.mjs --require-pass` against the published Go compiler and the RC-stamped tsrs passes 1,251 of 1,251
SDK tests on both (1,246 at batch 7's pin), with responses for 204 of 211 methods on both, and every method's response
counts are the same on both servers; `npm/sdk/METHODS.md` is regenerated (its header, the counts and 9 rows whose
counts grew with the new tests). The RC's JavaScript client decodes tsrs's codec encodings like the Go server's (19
encodings, 2,687 lines, no mismatch).

Known Node API differences, unchanged: a fresh recording of the checker lane's Go probe at the pin (`regen.sh` with a
clean TypeScript checkout at `75280642`, kept out of the tree) was put in place of the committed goldens, with the six
override files emptied, and the `tsrs_api` tests run against it. The probe and flags tests pass, and the shape test
differs in exactly the same 15 of 84 responses as before (14 wrong-kind requests answered with `panic: Invalid type
cast`, and `getSymbolAtPosition` without `file` with `panic: path must not be empty`), which keep tsrs's earlier answers
as `docs/NODE_API.md` lists. So the committed goldens still match Go at the pin everywhere else; entry 249's change to
`getTypeAtLocation` does not reach the probe's requests.

Checked on a Linux arm64 machine (this commit, ts-ref at `75280642`): `tools/gen-check.sh` (9 generators),
`generated.mjs --check` and `sync-upstream.mjs --check` report no stale output; the dev CLI, test runner, determinism
task, Fourslash server, `ci`-profile CLI and determinism task, and the `noembed` RC-stamped CLI build; `cargo check -p
tsrs_wasm -p tsrs_lint --lib --target wasm32-wasip1` with the RC version stamp passes; the `tsrs_core` (167),
`tsrs_execute` (42), `tsrs_api_transport` (38, including the pinned Node client round trip), `tsrs_module` (55),
`tsrs_tsoptions` (87), `tsrs_api` (194, including the method inventory and the pinned Go differential),
`tsrs_incremental` (32) and `tsrs_lsproto` (42) tests pass, as do `tsrs_cli`'s two build-identity tests. Fourslash at
the new pin runs in the gate. Not run: the packed-package consumer smoke test, for the reason batch 1's pin move gives.
Gate: `g258-pin-752806420`; results below.

`g258-pin-752806420` gated this commit together with the README commit and passed every stage: 14,077 passes in Go
history and 14,066 with `--fast` with no failure in any baseline and no pass list changed since `g256-8a8b103d5`,
regressions, source lint, generated code (9 generators), Clippy, workspace 1,810, scenarios 741 of 772 with none lost,
Fourslash with the RC's Go tests 4,215 passed and 408 skipped with none lost (upstream changes no Fourslash test in
this batch), the SDK copy at `75280642`, and the Node API suites 1,173 of 1,176 on Go (built from ts-ref) and on tsrs.

### Batch 8 gate table

As in batches 6 and 7, the full gate ran every few entries. The batch was ported on one branch from `main`
(`103145ba`, batch 7). The gate machine was new, so `b8-base-103145ba` first re-established the base pass lists on
`main`; they equal batch 7's final gate. Every gate had `ts-ref` at the gated entry's upstream commit.

| Gate | Entries | Passes (Go / fast) | Pass lists | Other stages |
| --- | --- | ---: | --- | --- |
| `b8-base-103145ba` | `main` | 14,076 / 14,065 | as batch 7's final gate | workspace 1,806; scenarios 741 of 772; Fourslash 4,215; Node API 1,169/1,172 |
| `g245-510df88ad` | 242-245 | 14,076 / 14,065 | unchanged | workspace 1,807; Fourslash 4,215; Node API 1,171/1,174 |
| `g249-11648117d` | 246-249 | 14,076 / 14,065 | unchanged | workspace 1,808; Fourslash 4,215 |
| `g252-872ef782e` | 250-252 | 14,076 / 14,065 | unchanged | workspace 1,810; Fourslash 4,215; Node API 1,173/1,176 |
| `g256-8a8b103d5` | 253-256 | 14,077 / 14,066 | +8: entry 256's new fixture `asyncGeneratorInvalidThenable` | workspace 1,810; Node API 1,173/1,176 |
| `g258-pin-752806420` | 257, pin, README commit | 14,077 / 14,066 | unchanged | workspace 1,810; scenarios 741 of 772; Fourslash 4,215; Node API 1,173/1,176 |

Node API counts are the same on Go (built from ts-ref) and tsrs at every gate that ran them (3 upstream `todo` tests).

### Batch 8 catalog check

Release builds on one AWS m8g.8xlarge, all 22 benchmark catalog projects (`-p <project> --noEmit --incremental false
--pretty false`). The batch's code (all 16 entries; the pin commit changes only metadata and the release stamp)
prints byte-identical diagnostics and exit codes to the published Go compiler `typescript@7.1.1-rc` on all 22
projects, both in default mode and with `--fast`. Compared with batch 7's last check, no project's Types or
Instantiations gap to Go moves (every change is 0.00 points), and Symbols equal Go's on 21 projects; lobehub has 2
fewer single-threaded and 5 fewer with four checkers, as before. Against `main`, no project's output changes, and
instructions are unchanged (geometric mean 0.00% in default mode and -0.00% with `--fast`, every project within
0.02%); peak RSS moves +0.07% and +0.10%, within noise.

### Batch 8 review

An independent review by a model from another provider than the port's (Gemini 4 Neon) compared each commit with its
Go commit and reported no high or medium findings and one low one; it found every port faithful (including the URI
decode paths and error texts of entry 244 and the visit and encoding order of entry 252), the evidence-only entries'
claims true, every re-recorded expectation changed only where Go's version or provenance changed, and no weakened test
or skip list. Fixed in its entry: entry 244's API test built its URIs from the operating system's temporary directory,
so on Windows (where that path is not a POSIX path) or with `%`, `#` or `?` in it, the four URI spellings would not
name the file; it now runs on an in-memory file system with upstream's `/workspace/...` paths, as upstream's tests do.
