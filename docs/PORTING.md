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

Go objects that are referenced by pointer, live long, reference each other cyclically and
are compared by identity — AST nodes, symbols, types, signatures, flow nodes,
mappers, inference contexts … — are allocated in arenas and referenced through `tsrs_core::P<T>`.
Batch allocations usually live until process exit; the language server uses owned regions to release old
programs and file versions ([LSP.md](LSP.md#memory-management)).

Checker link stores own their records. Borrow links for an immediate read or write. Save the
typed key from `ensure` across recursive calls and borrow from the same store afterwards.
See [checker links](CHECKER.md#links). The values inside a record can still refer to arena objects.

- `P<T>`: `Copy`, `Deref<Target = T>`, equality/hash/order **by identity** (like Go pointers).
  Create with `P::new(value)`. Both `p.get()` and dereferencing borrow the handle. A copy of the handle
  does not retain its arena. Keep the owning region alive until every copy is dead. The handle is 32 bits (an offset in 8-byte units into
  one reserved address range; `tsrs_core::reserve`, notes/mem-pointer-compression.md), or a plain pointer (a raw pointer, so a `P` argument is not a protected
  reference) with `--features tsrs_core/plain-ptrs` and on targets without `mmap`. So: `P::from_static(r)` only for references to arena objects (an object made
  with `P::new` / `alloc`, or a view that starts 8-aligned inside one); a Go package-level `*T` variable that is a
  Rust `static` is an `SP<T>`. Packed words store `p.to_bits()` / `p.key()`, never addresses.
- Go `*T` that can be nil -> `Option<P<T>>`. Go `*T` that is never nil -> `P<T>`.
  Decide from the Go code (nil checks, `return nil`). When unsure, use `Option`.
- Tie borrowed data to its owner. For example, `CheckerHandle<'_>` borrows its pool,
  `tsrs_module::DefaultResolver<'h>` borrows its resolution host and config parsing takes
  `&dyn ParseConfigHost`. The `'static` returned by existing arena APIs can outlast the
  underlying allocation. A copied `P<T>` does not retain the owning region. Keep the
  owner alive through the last use of every handle and derived reference.
  A host that supplies a file from an inactive, unregistered allocation region can call
  `ProgramOptions::retain_region` before loading. This shares the owner with edited
  programs, checker hosts and pending resolver requests. The compiler tracks registered
  source-file regions automatically.
- The arena owns a record until region cleanup. The checker
  reuses initialized inference contexts and mapper variants through private typed tokens.
  Their fields are reset for each new use. A field that keeps a mapper must use a
  `MapperCell` so the allocator cannot reuse a mapper retained by the graph.
  Emit runs each file in a scratch region that is freed after the file is written (notes/mem-emit-regions.md): code
  that emit calls and that stores what it allocates beyond the file (the checker, program caches, diagnostics)
  escapes it (`arena::escape_scratch`; `CheckerSlot::with` does it for the checker), and a checker cache keyed by a
  node must not keep a key from that region past the file (`Checker::forget_scratch_keyed_caches`).
- Fields that are assigned after construction use interior mutability:
  `Cell<T>` for `Copy` data (flags, numbers, `Option<P<T>>`, `&'static [T]`, `&'static str`),
  `RefCell<T>` for growable collections (`Vec`, maps). Fields that are set at construction and
  never change are plain fields. Never hold a `RefCell` borrow across a call that might
  touch the same cell; copy out what you need first.
  Objects shared between checker threads (AST, binder symbols, …) use `OwnedCell` / `FrozenCell` instead
  (see "Threading").
- Go slices stored in long-lived objects -> `&'static [T]` built with `tsrs_core::alloc_slice(&v)` /
  `alloc_vec(v)`; wrapped in `Cell` if reassigned. A nil slice and an empty slice are both `&[]`
  unless the Go code distinguishes nil from empty, in which case use `Option<&'static [T]>`.
- Go strings stored in long-lived objects -> `&'static str` (`tsrs_core::alloc_str`). String
  literals are already `&'static str`.
- Go value structs (`core.TextRange`, small option structs) -> plain `#[derive(Clone, Copy)]` structs.
- Types with a name alias for the common pointer: none. Write `P<Node>`, `Option<P<Type>>` out.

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
history; every named assignment disables stealing. Threads allocate in their own arenas or in a scoped
region. Sharing `P<T>` requires `T: Sync`. The compressed representation derives these bounds from
`PhantomData<&'static T>`. Plain pointers have explicit implementations with the same bound.
Node payloads must also implement `Sync`. Checker type records carry the concrete payload handles,
so the compiler checks their bounds as part of `Type`. Arena values that register a destructor
must implement `Send` since another worker can free the region. The pool moves each checker under exclusive access.
The builder and emit resolver cache belongs to the thread and is replaced when the checker
identity changes. Use `Rc` for the worker's emit context and `Weak` for callbacks into its owner.

- **Shared, frozen after binding**: AST nodes and node lists, `SourceFile`, binder symbols and symbol tables,
  flow nodes, parse/bind diagnostics, `TsConfigSourceFile`. Their mutable fields are written by the parser/binder
  (or config parser) that builds them and are read-only once the file is bound. Checkers only read them.
- **Checker-owned**: types, signatures, links, transient/merged/late-bound symbols and the tables a checker
  creates, synthetic nodes and diagnostics a checker creates. Only that checker touches them. Go keeps all
  checker state about shared objects in link stores keyed by the object; so do we. Go clones a symbol before
  mutating it unless it is transient (e.g. `mergeSymbol`); so do we.
- **Lazily initialized shared data** mirrors Go's synchronization: node/symbol ids are atomics, `SourceFile`
  line maps, position maps and identifier sets are `OnceLock`s, binding runs under a `std::sync::Once`
  (Go `bindOnce`), a file with lazy JSDoc keeps its JSDoc cache in an `RwLock`ed map (`lazy_jsdoc_cache`; Go
  `jsdocCache` under `jsdocMu`) and a file without it in a `OnceLock` map the parser fills once (`jsdoc_cache`).

Cell types for shared objects (`tsrs_core::frozen`):

- `SharedCell<T>` selects storage through `SharedValue`. Store actual pointers in
  `AtomicPtr` so they retain provenance. Compressed handles use `AtomicU32`. The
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
- A checker overlay stores fields by concrete Rust type and address. A frozen write requires
  `T: Copy + Send + 'static`. Each thread keeps a stack of weak references while running checkers.
  The owning checker retains the data across acquisitions, including when work moves to another thread.
- `FrozenCell<T>` uses an atomic borrow counter in every build. It admits multiple readers
  or one exclusive writer and panics on a conflicting borrow. Drop a write guard before
  calling code that might reenter the same cell. A checker must copy a frozen table before
  writing it. The optional shared graph rejects direct writes to frozen cells. Its pages stay
  writable for borrow counts and [atomic loads](https://doc.rust-lang.org/std/sync/atomic/index.html#atomic-accesses-to-read-only-memory).
- Use `Cell` or `RefCell` for state held exclusively by one checker, such as flow and
  inference walks. A semantic type reachable through a shared handle must support
  concurrent reads, even if only its creating checker writes it.

Checking the contract: build with `--features tsrs_core/checked-cells` (or a debug build) and run with
`TSRS_CHECK_SHARED=1`. The pool then binds all files, records every arena allocation made so far as shared, and
any `OwnedCell::set` / `FrozenCell::borrow_mut` on such an object panics with a backtrace pointing at the write.
CI also runs the [ThreadSanitizer gate](DEBUGGING.md#data-races-threadsanitizer-tasksthread_sanitizer) on Linux.
Use that gate to check cross-thread accesses; macOS sanitizer availability depends on the installed toolchain.

### Function signatures

These rules make independently ported call sites agree:

| Go                                   | Rust parameter                          | Rust return |
| ------------------------------------ | --------------------------------------- | ----------- |
| `*T` (arena object)                  | `P<T>` / `Option<P<T>>`                 | same |
| `[]T` / `[]*T`                       | `&[T]` / `&[P<T>]`                      | `Vec<…>` when freshly built; `&'static […]` when returning a stored/cached slice |
| `string`                             | `&str`                                  | `String` when freshly built; `&'static str` when returning stored text |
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
- No `unsafe` outside `tsrs_core` and generated AST code without a very good reason.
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
- `LinkStore<K, V>` keyed by `P<K>`; `get`/`try_get`/`has` take `&self`, return `P<V>`.
- Go `String()` methods are `string()` + `Display`. `get_spelling_suggestion_for_strings` is at the crate root.
- json: `tsrs_core::json::Value` with `marshal*`/`unmarshal` (key order preserved).

## Speculative allocations

Parser alternatives restore scanner state, context flags and output lists. The
arena retains the allocations for the lifetime of the file. References kept
in diagnostics or reparse lists remain valid after an alternative fails.
For a lazy declaration member list, use a separate probe parser in a temporary
region. Only source positions, flags and counts may leave that parser. Scan the
closing token in the original scanner and parse rejected lists normally.

Keep ordinary source trees, text and diagnostics on the same allocation target.
The CLI's separate per-file region path retains the source descriptor for
reporting and tracks tree ownership in the loader. A split parse marks the
tree as reclaimable before publication. This property follows the file
across program reuse even when the new program changes its leaf policy.

Resolve file IDs through `Program::source_file_by_node_id`. The returned
`ProgramSource` borrows that program and rejects independently reclaimable
trees. A custom checker host can reopen a node through `ResolvedNode::from_ids`
using the active program, the file root ID and an already assigned node ID.
Keep the result alive while using its borrowed view.

## `P::get` shadows `T::get`

`P<T>` has an inherent `get(&self) -> &T`. Method lookup finds it before any `get` defined on `T`, so
`p.get(key)` on a `P<SymbolTable>`/`P<Relation>`-like value does not compile. Arena types therefore do not name
methods `get`: use `lookup` (`SymbolTable::lookup(name)`), or call through the deref explicitly: `(*p).get(key)`.
Field access is unaffected (`p.field.get()` is `Cell::get`).
