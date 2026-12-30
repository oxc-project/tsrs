# Porting guide: TypeScript 7 (Go) -> Rust

`tsrs` is a faithful port of the TypeScript 7 type checker (the Go implementation in
`ts-ref/tsc/internal/`, from a checkout of microsoft/TypeScript at the commit pinned in
`Cargo.toml`, `[workspace.metadata.typescript]`) to Rust. Scope: the `tsc` command line (type checking, JavaScript and
declaration emit, source maps, incremental builds, `--build`), the language server (`--lsp`) and the API server
(`--api`), including watch mode (`--watch`, `-b --watch`). Not ported: `--init`, tracing (`--generateTrace`), pprof, localized
messages (English only), and in the language server automatic type acquisition and performance/project telemetry; the
[capability table](COMPATIBILITY.md#what-it-does-and-doesnt-do) has the full, current list.

The port is **mechanical and faithful**: same algorithms, same function decomposition,
same order of operations, same diagnostics (code, position, message, order). Behavior
that matches the Go code is correct; "improvements" are bugs. Every Rust function should
be recognizable next to its Go original. Do not redesign.

These conventions keep the Rust code comparable with its Go source and make upstream updates easier to review.
Use them consistently across crates.

## Layout

| Go package (`ts-ref/tsc/internal/…`)                                   | Rust crate        |
| ---------------------------------------------------------------------- | ----------------- |
| core, tspath, collections, stringutil, jsnum, semver, glob, debug, json | `tsrs_core` (one module per Go package: `tsrs_core::tspath`, …; `core` itself at the crate root) |
| diagnostics, diagnosticwriter, locale                                   | `tsrs_diagnostics` |
| ast                                                                     | `tsrs_ast`        |
| scanner                                                                 | `tsrs_scanner`    |
| parser                                                                  | `tsrs_parser`     |
| binder                                                                  | `tsrs_binder`     |
| vfs (+ osvfs, cachedvfs), bundled                                       | `tsrs_vfs`        |
| module, packagejson, symlinks                                           | `tsrs_module`     |
| tsoptions                                                               | `tsrs_tsoptions`  |
| checker, evaluator                                                      | `tsrs_checker`    |
| transformers/declarations                                               | `tsrs_declarations` |
| transformers (base and script transformers)                             | `tsrs_transformers` |
| printer                                                                 | `tsrs_printer`    |
| sourcemap                                                               | `tsrs_sourcemap`  |
| compiler                                                                | `tsrs_compiler`   |
| execute (incl. `tsc -b`), execute/incremental                           | `tsrs_execute`, `tsrs_incremental`; the binary `tsrs` is `tsrs_cli` |
| ls, lsp, project                                                        | `tsrs_ls`, `tsrs_lsp`, `tsrs_project` (docs/LSP.md) |
| api                                                                     | `tsrs_api` (docs/NODE_API.md) |
| testrunner, testutil/harnessutil, testutil/baseline (subset)            | `tsrs_testrunner` (binary `tsrs-test`) |

One Rust file per Go file, same base name in snake_case (`relater.go` -> `relater.rs`,
`compileroptions.go` -> `compileroptions.rs`). Keep functions in the same order as the Go
file. Very large Go files are split into `name_1.rs`, `name_2.rs`, … by line range, all
contributing `impl` blocks to the same type.

## Naming

- Go `func (c *Checker) getTypeOfSymbol(...)` -> `impl Checker { pub(crate) fn get_type_of_symbol(&mut self, ...) }`.
  Names are the snake_case of the Go name, always. Acronym runs are one word:
  `getJSXElementType` -> `get_jsx_element_type`, `isESSymbol` -> `is_es_symbol`,
  `getTypeOfJSDoc` -> `get_type_of_jsdoc`, `URL` -> `url`, `ID`/`Id` -> `id`.
- Use `&self` for helpers that only read the receiver, and associated functions for helpers that do not use it.
  Callback and interface methods keep their required signatures with a local, reasoned `#[expect]` when necessary.
- Exported (capitalized) Go identifiers -> `pub`. Unexported -> `pub(crate)`.
- Go package-level functions -> free functions in the corresponding module.
- If snake_casing produces a Rust keyword, append `_`: `type_`, `in_`, `as_`, `ref_`, `mod_`, `match_`, `loop_`.
  (`Type()` accessors on nodes are named `type_node()`.)
- Types and traits use UpperCamelCase, including unexported Go types (`configFileEntry` -> `ConfigFileEntry`).
  Preserve upstream acronym spellings (`ID`, `APIState`, `JSX`). When capitalization would collide with an existing
  type or trait, give the implementation a distinct name (`logger` -> `LoggerImpl`).
  Bitflags types keep their upstream names.
- Constants, statics and associated constants use SCREAMING_SNAKE_CASE, including diagnostic message statics,
  except for bitflags constants, which keep their upstream names.
  Generators convert Rust identifiers separately from upstream names, message keys and protocol strings.
- Struct fields: snake_case of the Go field name.
- Go getter `Foo()` over private field `foo` -> Rust method `foo()`. Setter `SetFoo` -> `set_foo`.

## Memory model (the important part)

Go objects with identity can form cycles. Store these objects in an owning graph
and give callers a copyable `tsrs_core::P<'db, T>`. Each handle borrows the graph.
Copying the handle preserves the borrow. Both `p.get()` and dereferencing borrow
the handle. Use `p.into_ref()` to recover the original shared reference when a
caller needs to borrow a field for the lifetime of the graph. Equality, hashing
and ordering use object identity.

Choose the lifetime by what needs to read the result.

- `FileStorage<'db>` owns syntax, symbols, text and diagnostics. A
  `ConfigStorage<'db>` includes the file graph, and a `ProgramStorage<'db>`
  borrows the configuration. A diagnostic can keep a file handle after a
  temporary checker returns. To replace a watch graph, join every worker
  and transfer [watch history](../notes/watch-memory.md) using paths,
  signatures and owned messages. Keep handles inside `watchmem::with_graph`.
- `CheckerStorage<'db, 'cx>` borrows the configuration. The checker, its
  types, signatures, inference contexts, mappers and their lists borrow this
  storage for `'cx`, with `'db: 'cx`. For example, a type handle is
  `P<'cx, Type<'db, 'cx>>`. Retained checkers use the same lifetime for
  both. A diagnostic batch can use a shorter `'cx`. Return file diagnostics
  from that batch and keep all semantic handles inside it.
  Access a retained checker through `&program_db.checker`. A program
  still borrows its configuration and file graph directly. A checker
  does not coerce to either. Inside the checker, pass `&db.data` for
  semantic records, including the storage argument of a packed slice.
  On 64-bit targets a slice can use a descriptor even if its elements
  already live in the graph. Pass `db.config` explicitly
  for file records that must outlive the checker.
- Use `Program::for_each_checker_query` when a callback can leave its
  types and signatures with the checker. The compiler keeps each worker's
  caches across reference queries, checking and emit on a project build when
  `checker_regions` is enabled and the shared graph is compiled out.
  For an eligible parallel one-shot `--noEmit` check in Go-compatible
  history mode, the CLI also enables `checker_regions`. Each worker keeps
  the same checker until it finishes its queue. At that point it can release
  private types and links while other workers are still checking.
  A direct checker handle or `for_each_checker_group` can expose semantic
  handles for `'db` and requires a retained checker. An external pool handles
  its own checkout when either traversal returns `false`.
- Use `ScopedNodeVisitor<'db, 'v>` when the visitor captures a borrow
  that ends before the returned tree is read. In an emit transform,
  pass `ScopedTransformOptions<'db, 'cx>` and a
  `ScopedResolver<'db, 'cx>`. A pending print can keep nodes, line maps
  and the emit context. Finish all resolver callbacks before returning
  the checker. See [emit resolver ownership](CHECKER.md#node-builder).
- The owner determines when a record is released. Entering a scratch
  region or dropping a loader region cannot shorten a graph borrow.
  [The migration notes](../notes/safe-storage-migration.md) track memory
  costs and which graphs can be released independently.
- A handle is one native reference on every target. For a shared scalar
  field, use the atomic type's alignment, which can exceed the value's
  alignment.
- `Region::enter_scratch` and diagnostic routes select allocation
  destinations on the calling thread. Each guard retains the region
  it can enter, even if an outer guard closes first. When a destination
  is the thread itself, entering the scope leaves the permanent arena
  unallocated until needed. Use `ptr::has_thread_arena` to check whether
  the thread holds one. Reading `ptr::arena_used_bytes` leaves that
  state unchanged.

- A worker owns the storage for its dropless records. For values with
  drop glue, add a `Records<T>` leaf to the owning graph. Split the
  graph writer to reach the concrete record type. Rust checks that
  borrows used by a destructor outlive that owner. The owner also
  retains records created by scoped workers after they exit.

Use the graph's typed allocation interface.

- Use `P::new(graph, value)` for a record without drop glue. For an owned
  value with no borrowed data, `P::new_owned(graph, value)` registers
  destruction. For a borrowed record with a destructor, add its type to
  the owner's record list and use its typed writer, for example
  `db.record(value)` in the checker. See
  [checker storage](../crates/tsrs_checker/src/storage.rs).
- Use `alloc_slice(graph, &items)` or `alloc_vec(graph, items)` to copy
  `Copy` elements into the graph. The latter consumes the vector. For
  non-`Copy` elements, use the typed record writer's `alloc_vec`. It owns
  the boxed slice until the graph drops. Use the writer's `alloc_slice_clone`
  for cells that must reside inside the graph, such as slots in a
  shared checker overlay. Use `alloc_str(graph, text)` for text.
  Use the file graph for file data and `&db.data` for checker data.
  Use `Option` when Go distinguishes a nil slice from an empty one.
- Pass the file graph to `node.set_loc(db, range)`. The node stores
  common source ranges inline. Long, reversed and mixed synthetic ranges
  need a record in the same graph as the node. The parent can change
  independently of the range.
- A `PackedStr<'db>` or `ThinSlice<'db, T>` borrows the original input.
  On 64-bit targets the owner stores a typed descriptor. Cloning a
  handle copies a reference and leaves the elements in place. Both
  `OptionThinSliceCell` and `Option<ThinSlice<'db, T>>` fit in one word.
  On 32-bit targets the handle stores the borrow directly.
- In checker cells containing aligned handles, use `ListCell` or
  `OptionListCell` to borrow a singleton from its existing slot. The
  optional form distinguishes an absent list from a present empty one.
  Use `OvOptionListCell` when a frozen seed needs a checker-local overlay.
  Use the general slice cells for elements with byte alignment.
- For frequently allocated records, a `RecordBatch` reserves slots of
  one type from the graph. Its writer closure can be skipped on a hit.
  Keep the batch with its worker and start new batches on a fork.
  A published handle borrows the graph even after the batch drops.
- A `Joined<H, D>` record lets a header borrow its adjacent payload.
  The writer first places the payload in its final slot. A closure then
  builds the header from a shared borrow of that payload. The writer
  owns the payload even if the closure panics. For a frequently allocated
  header, check that `Option<H>` has the same size as `H`.
- Use `Option<P<'db, T>>` for a nullable pointer. A handle stores the
  original shared reference. Keep the handle returned by the allocator.
  For a joined record, `allocate_with_handle` also returns the payload
  handle. Use `Attached<H, D>` when the header does not need to borrow
  the payload at construction. Its handle projects to a header handle
  at the same address with `header()`.
  A reference to a Rust static can use `SP<T>`. Store identity keys with
  `p.key()` or `p.to_bits()`.
- Checker link stores own their records. Borrow a link for an immediate read
  or write. Save the typed key from `ensure` across recursive calls and
  borrow from the same store afterwards. See [checker links](CHECKER.md#links).
- A field that retains a mapper must use a `MapperCell` to prevent reuse.
  The checker recycles initialized temporary mappers and inference contexts
  and resets their fields before reuse.
- Prefer immutable fields. For local state use `Cell` or `RefCell` and
  release borrows before reentrant calls. For shared objects use the cell
  types below. Go value structs such as `core.TextRange` usually map to
  plain `#[derive(Clone, Copy)]` structs.

### Threading

Parsing and binding run per file (in parallel) and finish before checking. Checking runs on N checkers
(`--checkers N`, default 4; `--singleThreaded` = 1). Fast mode (`--fast` or `TSRS_FAST=1`) uses
max(cores/2, min(cores, 16)), clamped to 4..32, then capped at one checker per 32 type-checked files (floor 4);
build mode keeps 4 per project. All modes finally cap the count to the program's file count. Each active parallel checker has
its own worker with a 512 MiB stack (`tsrs_compiler::checkerpool`). A standalone one-shot CLI
check without emit can reuse the parser workers if the whole group fits and the pool was
created with checker-sized stacks. A scoped broadcast joins the group before returning.
Other drivers use dedicated workers. Files use Go's assignment and history by default.
In fast mode, files are assigned by directory locality; a checker that runs out steals unstarted files from the
busiest one (notes/perf-checker-stealing.md). Canonical history removes selected order dependencies, but known
exceptions remain (notes/open-history-dependence.md). Explicit `--checkerAssignment go` keeps Go's assignment and
history; every named assignment disables stealing. Each graph provides worker-local allocation. Sharing
`P<'db, T>` requires `T: Sync`. The handle contains an actual `&'db T` and inherits
Rust's thread-safety bounds. The record constructor checks
that inline node and type payloads are `Send + Sync`. Values with registered destructors
require `Send` because another worker can drop the graph. The pool moves each checker under exclusive access.
The builder and emit resolver cache belongs to the thread and is replaced when the checker
identity changes. Use `Rc` for the worker's emit context and `Weak` for callbacks into its owner.

- **Shared, frozen after binding**: AST nodes and node lists, `SourceFile`, binder symbols and symbol tables,
  flow nodes, parse/bind diagnostics, `TsConfigSourceFile`. Their mutable fields are written by the parser/binder
  (or config parser) that builds them and are read-only once the file is bound. Checkers only read them.
- **Checker-owned** types, signatures, links, synthetic nodes, diagnostics and temporary symbols normally
  stay in one checker. Like Go, keep checker state about shared objects in link stores keyed by the object.
  Only mutate a transient symbol in place when the checker owns it.
- **Published library bindings** can outlive the project checker that merged them. Every checker, including
  the publisher, must copy a shared transient symbol and its tables before a later merge writes to it.
  Redirect the original declarations to the copy in that checker's own merge map.
- **Lazily initialized shared data** mirrors Go's synchronization: node/symbol ids are atomics, `SourceFile`
  line maps, position maps and identifier sets are `OnceLock`s, binding runs under a `std::sync::Once`
  (Go `bindOnce`), a file with lazy JSDoc keeps its JSDoc cache in an `RwLock`ed map (`lazy_jsdoc_cache`; Go
  `jsdocCache` under `jsdocMu`) and a file without it in a `OnceLock` map the parser fills once (`jsdoc_cache`).

Cell types for shared objects (`tsrs_core::frozen`):

- `SharedCell<T>` selects storage through `SharedValue`. Store actual pointers in
  `AtomicPtr` through the typed pointer storage so they retain provenance. The
  `shared_scalar!` macro requires a fully initialized, pointer-free scalar with a native
  atomic layout. A size assertion alone cannot check these requirements. Use
  `shared_fallback!` for wide records and values with pointers or padding.
- Use `shared_flags!` for independent 32-bit bitsets. Its relaxed atomic operations are
  sufficient when the enclosing phase publishes the record. Keep pointer publication,
  ready signals and cross-field coordination on their own synchronization paths.
- The scalar storage uses `ManuallyDrop<AtomicCell<T>>` for `Copy` values. In the pinned
  Crossbeam version these values have empty destructors. Registering the enclosing node
  for destruction still grows the drop list. Keep the
  `needs_drop` assertions on nodes and node lists.
- `OwnedCell<T>` adds overlay routing and owner checks to the synchronized value. Use
  `get` and `set` to access a frozen seed through the current checker's overlay. Preserve
  the single-writer discipline for updates involving several fields.
- A checker retains its overlay across acquisitions, including when work moves
  to another thread. Only the current checker may write its overlay.
- `FrozenCell<T>` uses an atomic borrow counter in every build. It admits multiple readers
  or one exclusive writer and panics on a conflicting borrow. Drop a write guard before
  calling code that might reenter the same cell. A checker must copy a frozen table before
  writing it. The optional shared graph rejects direct writes to frozen cells. Its pages stay
  writable for borrow counts and [atomic loads](https://doc.rust-lang.org/std/sync/atomic/index.html#atomic-accesses-to-read-only-memory).
- Use `Cell` or `RefCell` for state held exclusively by one checker, such as flow and
  inference walks. A semantic type reachable through a shared handle must support
  concurrent reads, even if only its creating checker writes it.

Checking the contract: build with `--features tsrs_core/checked-cells` (or a debug build) and run with
`TSRS_CHECK_SHARED=1`. The pool binds files up front. Each file records its own parse and bind
allocations, even when those passes run on different workers. Completing binding publishes both
sets of records. Allocations of another file or a checker on the same worker stay private.
The permanent thread arenas have a separate snapshot. Writing a published `OwnedCell` or borrowing
a published `FrozenCell` mutably panics at the write. Releasing an arena removes its ranges.
CI also runs the [ThreadSanitizer gate](DEBUGGING.md#data-races-threadsanitizer-tasksthread_sanitizer) on Linux.
Use that gate to check cross-thread accesses; macOS sanitizer availability depends on the installed toolchain.

### Function signatures

These rules make independently ported call sites agree:

| Go                                   | Rust parameter                          | Rust return |
| ------------------------------------ | --------------------------------------- | ----------- |
| `*T` (arena object) | `P<'db, T>` / `Option<P<'db, T>>` | same |
| `[]T` / `[]*T` | `&[T]` / `&[P<'db, T>]` | `Vec<…>` when freshly built, a slice borrowing its owner when cached |
| `string` | `&str` | `String` when freshly built, a string slice borrowing its owner when cached |
| `bool`, enums, flags                 | by value                                | by value |
| `int` text position / byte offset    | `u32`; `TextPos` when synthetic is possible | same |
| `int` count / index / length         | `usize`                                 | same |
| negative sentinel (`-1` = absent)    | `Option<T>`; a named enum when negative is a real state | same |
| three-way comparator                 | arguments as usual                      | `std::cmp::Ordering` |
| `int32`, `uint32`, `float64`, …      | `i32`, `u32`, `f64`, …                  | same |
| `func(...)` callback                 | `impl FnMut(...)` (or `&mut dyn FnMut` when recursion/object safety needs it) | — |
| `(A, B)` multiple results            | —                                       | `(A, B)` |
| `(T, bool)` "comma ok"               | —                                       | `Option<T>` |
| `error` result                       | —                                       | `Result<T, String>` unless a richer error is needed |
| `map[K]V`                            | `&FxHashMap<K, V>`                      | `FxHashMap<K, V>` |
| interface value                      | enum or `&dyn Trait` — see the owning crate | |

Keep signed integers at external boundaries that specify them (diagnostic codes, LSP/JSON-RPC integers, process
statuses and C APIs), and validate/convert immediately when the internal value is a position, index or count.
`TextPos::Synthetic` replaces the old `-1` AST-position sentinel; `TextPos::Source(SourcePos)` carries a source byte
offset. Construct ordinary ranges with `TextRange::new(u32, u32)` and synthetic ranges with
`TextRange::synthetic()`.

Method receivers: types with a big mutable state machine (`Checker`, `Parser`, `Scanner`,
`Binder`, `Program` while loading) take `&mut self` and keep plain fields.
Arena objects (`Node`, `Symbol`, `Type`, `Relater`, …) take `&self`.

Callbacks invoked by a `&mut self` method receive the receiver back as their first
argument instead of capturing it:
Go `c.mapType(t, func(t *Type) *Type { return c.getWidenedType(t) })` ->
`self.map_type(t, |c, t| c.get_widened_type(t))` where the parameter type is
`impl FnMut(&mut Checker, P<Type>) -> P<Type>`. Apply this to every checker/parser/binder
callback, even when the closure does not need it.

### Flags and enums

- Go bit-flag types (`type TypeFlags uint32` + `iota` constants) -> `bitflags!` structs with the
  **Go constant name minus the type prefix, in CamelCase**: `TypeFlagsObject` -> `TypeFlags::Object`,
  `ast.NodeFlagsAwaitContext` -> `NodeFlags::AwaitContext`, `TypeFlagsNone` -> `TypeFlags::None` (= empty).
  - `x&F != 0` -> `x.intersects(F)`; `x&F == 0` -> `!x.intersects(F)`; `x&F == F` -> `x.contains(F)`
  - `x | y`, `x & y`, `x &^ y` -> `x | y`, `x & y`, `x & !y`; `x |= y` -> `x |= y` (through `Cell`: `c.set(c.get() | y)`)
- Go enumerations (`type Kind int16` + `iota`) -> `#[repr(…)] enum` with `#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]`,
  variants in UpperCamelCase: `ast.KindBinaryExpression` -> `Kind::BinaryExpression`. Range markers
  (`KindFirstKeyword` -> `Kind::FIRST_KEYWORD`) are associated constants.
- Go `Tristate` -> `tsrs_core::Tristate` enum (`Unknown`, `False`, `True`).

### Collections and strings

- `map[K]V` -> `rustc_hash::FxHashMap<K, V>`; sets -> `FxHashSet`. Go map iteration order is random, so ported
  code never depends on it; if Rust needs determinism where Go sorted afterwards, keep the sort.
- `collections.OrderedMap` / `OrderedSet` -> `indexmap::IndexMap` / `IndexSet` with `FxBuildHasher`
  (re-exported as `tsrs_core::collections::{OrderedMap, OrderedSet}`).
- Pointers are valid map keys directly (`FxHashMap<P<Node>, …>`).
- Strings are UTF-8 bytes in both languages. Go `s[i]` -> `s.as_bytes()[i]`; Go `for _, r := range s` -> `s.chars()`;
  positions are **byte offsets** everywhere.
- `strings.Builder` -> `String`. `fmt.Sprintf` -> `format!`. `strconv.Itoa` -> `to_string()`.
- `slices.Contains` etc. -> the std slice/iterator equivalent. Generic helpers from `core` (`core.Map`, `core.Filter`,
  `core.Some`, `core.Find`, …) exist in `tsrs_core` with snake_case names, but plain iterator chains are fine.

### Control flow

- Go `panic(...)` -> `panic!(...)`. `debug.Assert(cond, msg)` -> `debug_assert!`-free: use `assert!(cond, msg)`.
- `defer` -> restructure, or a small scope guard; keep the same effect on all return paths.
- Goroutines / `sync.WaitGroup` / work groups -> sequential code unless the owning crate documents a parallel entry
  point (file parsing and binding use rayon; the checker pool runs one OS thread per checker, see "Threading"). `sync.Once` -> `std::sync::OnceLock`. `sync.Mutex` -> `std::sync::Mutex` only if
  the data really is shared between threads, otherwise drop it. `atomic.*` -> the `std::sync::atomic` equivalent.
- `switch` with fallthrough, labeled `break`/`continue`, `goto` -> loops with labels / `match`; preserve evaluation order.
- Type switches on node kind -> `match node.kind()`.

## What not to port

`--init`, tracing, pprof, message localization, the fanotify and Windows file-watching backends, and
the language server's automatic type acquisition and performance/project telemetry are not ported
([capability table](COMPATIBILITY.md#what-it-does-and-doesnt-do)). If a function only serves one of those, leave it
out; if a needed function has a branch that only serves one, keep the branch structure and mark only the truly
unreachable part.

## Working rules for agents

- The Go source is the specification. Read the Go function, write the Rust function. Do not port from memory
  of the old TypeScript `checker.ts`; the Go port differs in many details.
- Keep all handwritten Rust free of unsafe code. Use typed library interfaces for platform and allocator operations. See the [source inventory](../notes/unsafe-audit.md).
- No lint/clippy cleanups, no doc comments restating the code, no `// ported from` banners. Keep comments that
  the Go source has when they explain *why*. Do not add `#[allow]`s; workspace lints already silence the noisy ones.
  The lints that are on (`docs/RUST.md`) are denied by Clippy; an intended exception is
  `#[expect(clippy::<lint>, reason = "...")]`.
- Never leave `todo!()`/`unimplemented!()` for in-scope behavior without listing it in your final report.
- Your crate must compile (`cargo check -p <crate>`) when you finish, with zero warnings of the kinds not
  silenced workspace-wide. Use your own target dir to avoid lock contention with other agents:
  `CARGO_TARGET_DIR=target/<your-agent-name> cargo check -p <crate>`.
- Only edit files in the crate(s) you were assigned. If you need something from another crate that is missing or
  wrong, note it in your report (and, if tiny and clearly correct, add it and say so).
- Commit early and often, only your own paths: `git add crates/<your crate> && git commit -m "<crate>: <what>"`.
  If `git` reports `index.lock`, wait a second and retry. Never `git add -A`, never rebase/reset/stash, never
  touch other agents' uncommitted files.
- Report back concisely: what is done, what is not, known deviations from Go, anything other crates need.

## Reference tooling

- Every reproduction and fix uses the exact `[workspace.metadata.typescript]` commit in `Cargo.toml`.
  Follow [reference compiler setup and verification](../CONTRIBUTING.md#reference-compiler) before using the sources,
  binary, fixtures or baselines. Reinstall the exact published reference whenever the pin changes.
- Go source of truth: `ts-ref/tsc/internal/` (read-only, except oracle tools below).
- Reference compiler binary: `node tools/lib/typescript-reference.mjs --binary` resolves the published Go compiler
  matching both Cargo's version and source commit. Build internal or instrumented oracles from the same verified
  checkout. Normal conformance builds use Go's source-default version; published-version builds use
  `node tools/port/build-published.mjs` so version-sensitive behavior matches the package.
- Go toolchain: run Go with `GOTOOLCHAIN=auto GOWORK=off` from `ts-ref/tsc` to select the module's pinned Go version.
  To compare against the Go implementation you may write small oracle programs. Go `internal` packages can only be
  imported from inside that module, so put them in `ts-ref/tsc/cmd/tsrs-oracle-<name>/main.go` and keep a copy of the
  source in this repo under `tools/oracle/<name>/main.go`. Build outputs go to `$TSRS_WORK/bin/`.
- Test corpus: `ts-ref/tsc/testdata/tests/cases/{compiler,conformance}` with reference baselines in
  `ts-ref/tsc/testdata/baselines/reference/` (`*.errors.txt`, `*.types`, `*.symbols`). Lib files:
  `ts-ref/tsc/internal/bundled/libs/*.d.ts`.
- Scratch files go in `target/scratch/<agent-name>/` (git-ignored), never in the source tree.

## `tsrs_core` as landed (read before guessing names)

- Constants/statics are SCREAMING_SNAKE_CASE: `tspath::EXTENSION_TS`, `SUPPORTED_TS_EXTENSIONS_FLAT`, `RESOLUTION_MODE_ESM`, `EMPTY_COMPILER_OPTIONS`.
- Enum variants keep Go casing (`ScriptKind::JS`). Newtype enum constants use SCREAMING_SNAKE_CASE:
  `ModuleKind::COMMON_JS`, `ModuleKind::ESM`, `JsxEmit::REACT_JSX`, `ScriptTarget::LATEST`.
  `ResolutionMode` is an alias of `ModuleKind`.
- `CompilerOptions`: every Go field, snake_case. `[]string` -> `Option<Vec<String>>`, `*int` -> `Option<i32>`,
  `paths` -> `Option<OrderedMap<String, Vec<String>>>`.
- `tspath::Path` is `Path(pub String)` (derefs to `str`). Pure-slicing functions return `&str`; allocating ones return `String`.
- `for_each_ancestor_directory` callback returns `Option<T>` (`Some` stops). Go zero-value-or-found helpers return `Option<T>`.
- Identity-preserving helpers (`filter`, `same_map`, `concatenate`, `deduplicate`) return `Cow` (borrowed when unchanged).
- stringutil: predicates take `impl AsRune`; `Rune = i32`; Go stdlib equivalents `equal_fold`, `decode_rune`, `push_rune`, …
- `collections::{OrderedMap, OrderedSet}` = IndexMap/IndexSet (Fx), using their native methods. Use `shift_remove`
  for deletion to preserve insertion order like Go.
- `LinkStore<'a, K, V>` borrows a `RecordArena<V>`. Look up an `ArenaPtr<'a, K>` with `get` for an
  `ArenaPtr<'a, V>` or with `try_get` for an optional handle. The checker has its own index-based link stores.
- Go `String()` methods are `string()` + `Display`. `get_spelling_suggestion_for_strings` is at the crate root.
- json: `tsrs_core::json::Value` with `marshal*`/`unmarshal` (key order preserved).

## Speculative allocations

Parser alternatives restore scanner state, context flags and output lists. The
arena retains the allocations for the lifetime of the file. References kept
in diagnostics or reparse lists remain valid after an alternative fails.
For a lazy declaration member list, use a separate probe parser in a temporary
region. Only source positions, flags and counts may leave that parser. Scan the
closing token in the original scanner and parse rejected lists normally.
`BundledDeclarations` can reuse probe results for an immutable embedded
library with the same parse options. The parser compares the position and
context again before using each result. Keep all graph handles, scanner
state and bound members local to each parse.

Keep ordinary source trees, text and diagnostics on the same allocation target.
When tracking leaves, the loader marks candidates before publishing them. Keep the same lookup
restrictions across program reuse. Retiring a registration leaves the syntax and
binder records in the file graph.

Resolve file IDs through `Program::source_file_by_node_id`. The returned
`ProgramSource` borrows that program and rejects independently reclaimable
trees. A custom checker host can reopen a node through `ResolvedNode::from_ids`
using the active program, the file root ID and an already assigned node ID.
Keep the result alive while using its borrowed view.

## `P::get` shadows `T::get`

`P<'db, T>` has an inherent `get(&self) -> &T`. Method lookup finds it before any `get` defined on `T`, so
`p.get(key)` on a `P<'db, SymbolTable<'db>>` does not compile. Prefer `p.lookup(name)` for a
symbol table, or call `(*p).get(key)` through the dereference explicitly.
Field access is unaffected (`p.field.get()` is `Cell::get`).
