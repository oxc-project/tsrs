# `tsrs_checker` design contract

Read `docs/PORTING.md` and `docs/AST.md` first. This file records the checker-specific decisions of the port
(data model, handles, node builder, links); keep it accurate when they change.

## Files

| Go file | Rust |
| --- | --- |
| `types.go`, `links.go`, `mapper.go`, top of `checker.go` (declarations, `Checker` struct, `NewChecker`, global init) | `types.rs`, `links.rs`, `mapper.rs`, `checker.rs` (foundation) |
| non-function declarations (types/consts/vars) of `relater.go`, `flow.go`, `inference.go`, `jsx.go`, `utilities.go` | `relater_types.rs`, `flow_types.rs`, `inference_types.rs`, `jsx_types.rs`, `utilities_types.rs` (foundation; `grammarchecks.go`/`exports.go` have none) |
| `Program` interface | `program.rs` (foundation) |
| `checker.go` (32.6k lines) | `checker_01.rs` … `checker_15.rs` by Go line range (table below), all `impl Checker` |
| `relater.go` | `relater_1.rs` (1–2579), `relater_2.rs` (2580–end) |
| `flow.go`, `inference.go`, `grammarchecks.go`, `utilities.go`, `jsx.go`, `exports.go`, `jsdoc.go` | same name `.rs` |
| `printer.go`, `symbolaccessibility.go`, `symboltracker.go` | `printer.rs` — type/symbol/signature -> string for messages |
| `nodebuilder.go`, `nodebuilderimpl.go`, `nodebuilderscopes.go` | `nodebuilder.rs`, `nodebuilderimpl_1.rs` (1–1850), `nodebuilderimpl_2.rs` (1851–end), `nodebuilderscopes.rs`; data model in `nodebuilder_types.rs` + `printer_types.rs` (section "Node builder") |
| `nodecopy.go`, `pseudotypenodebuilder.go`, `nodebuilder_hover.go` | `nodecopy.rs`, `pseudotypenodebuilder.rs`, `nodebuilder_hover.rs` (node builder, same conventions) |
| `emitresolver.go` | `emitresolver.rs` (all of it; section "Node builder", paragraph "Emit resolver") |
| `services.go` | `services.rs` (the checker APIs the node builder, the `.types`/`.symbols` baseline writer and the language service call) |
| `tracer.go` | not ported |
| `../pseudochecker/*.go`, `../modulespecifiers/*.go` | crates `tsrs_pseudochecker`, `tsrs_modulespecifiers` (section "Node builder") |
| `../evaluator/evaluator.go` | `evaluator.rs` (foundation) |

`checker.go` line ranges: 01: 1–2172, 02: 2173–4320, 03: 4321–6526, 04: 6527–8748, 05: 8749–10856,
06: 10857–13068, 07: 13069–15238, 08: 15239–17432, 09: 17433–19607, 10: 19608–21763, 11: 21764–23953,
12: 23954–26122, 13: 26123–28299, 14: 28300–30509, 15: 30510–32667. A declaration belongs to the file whose
range contains its first line.

## Checker

`Checker` in `checker.rs` follows Go's fields and methods. For example, `TypeCount` becomes `type_count` and
`c.foo(x)` becomes `self.foo(x)`. Go's `NewChecker` is `new_checker(db, program)`. It takes a
`CheckerDb<'db, 'cx>` and an `Arc<dyn Program<'db> + 'db>` and returns a `Box<Checker<'db, 'cx>>`.
The checker borrows semantic storage for `'cx` and can read the program's files for `'db`.
The constructor initializes pointer fields with placeholders until their values are available.

Where Go tests such a field against nil (`c.globalObjectType != nil`), compare with `self.unassigned_type` (the placeholder).

- **Function-valued fields** are methods with the snake_case name and the same arguments, all implemented in checker.rs
  (none are generated): `compare_symbols`, `compare_symbol_chains`, `resolve_name`, `resolve_name_for_symbol_suggestion`
  (backed by the fields `name_resolver` / `name_resolver_for_suggestion: P<NameResolver<Checker>>`), `evaluate`,
  `is_primitive_or_object_or_empty_type`, `contains_missing_type`, `could_contain_type_variables`,
  `is_string_index_signature_only_type`, `mark_node_assignments`, `compare_types_assignable`, and every lazily resolved
  global: `get_global_es_symbol_type`, `get_global_big_int_type`, `get_global_import_meta_type`,
  `get_global_import_attributes_type[_checked]`, `get_global_non_nullable_type_alias_or_nil`, `get_global_extract_symbol`,
  `get_global_disposable_type`, `get_global_async_disposable_type`, `get_global_awaited_symbol[_or_nil]`,
  `get_global_nan_symbol_or_nil`, `get_global_record_symbol`, `get_global_template_strings_array_type`,
  `get_global_es_symbol_constructor_symbol_or_nil`, `get_global_es_symbol_constructor_type_symbol_or_nil`,
  `get_global_import_call_options_type[_checked]`, `get_global_promise_type[_checked]`, `get_global_promise_like_type`,
  `get_global_promise_constructor_symbol[_or_nil]`, `get_global_omit_symbol`, `get_global_no_infer_symbol_or_nil`,
  `get_global_{iterator,iterable,iterable_iterator,iterator_object,generator}_type` (+ `_checked` variants as in Go),
  the `get_global_async_*` counterparts, `get_global_iterator_{yield,return}_result_type`,
  `get_global_typed_property_descriptor_type`, `get_global_class_{,method_,getter_,setter_,accessor_,field_}decorator_context_type`,
  `get_global_class_accessor_decorator_{target,result}_type`. Type getters return `P<Type>`, symbol getters
  `Option<P<Symbol>>`; each caches in a `<name>_cache` field (Go `core.Memoize`, nil results cached too).
  `get_global_types(names, arity, report_errors)` is Go's `getGlobalTypesResolver` closure body.
  When Go passes one as a value, pass a closure `|c, t| c.is_primitive_or_object_or_empty_type(t)`;
  `c.compareTypesAssignable` as a `TypeComparer` value is `self.compare_types_assignable_comparer()`.
- `IterationTypesResolver` (`P<…>`, fields `sync_iteration_types_resolver` / `async_iteration_types_resolver`): its Go
  function fields are methods taking the checker: `resolver.getGlobalIterableType()` -> `resolver.get_global_iterable_type(self)`,
  `resolver.resolveIterationType(t, n)` -> `resolver.resolve_iteration_type(self, t, n)`, `get_global_builtin_iterator_types(self)`.
- **Callbacks** passed to checker methods take the checker as first parameter (PORTING.md rule). The Go free functions
  `forEachType`/`someType`/`everyType`/`everyContainedType` take the checker too: `some_type(self, t, |c, t| c.is_x(t))`.
  Synthetic expressions: `create_synthetic_expression` writes the type, `synthetic_expression_type(node)` reads it.
  Callback rule details:
  `impl FnMut(&mut Checker, P<Type>) -> bool`. Closures never capture `self`.
- **Deferred work**: `[]func()` fields are `Vec<Box<dyn FnOnce(&mut Checker)>>`.
- **Program**: `pub trait Program: Send + Sync` (program.rs) with the Go `checker.Program` methods the checker uses plus
  the four host methods it calls (`use_case_sensitive_file_names`, `get_current_directory`,
  `get_default_resolution_mode_for_file`, `get_mode_for_usage_location`). The checker holds `program: Arc<dyn Program>`.
  `ast.HasFileName` parameters are `P<SourceFile>`, `tspath.Path` parameters `&Path`. Project-reference results are
  the tsoptions types (`P<tsrs_tsoptions::SourceOutputAndProjectReference>`, `P<ParsedCommandLine>`), as in Go.
- Arena objects never point back to the checker (Go's `Type.checker` field is dropped; Go `t.checker.foo()` becomes a
  call on the checker you already have, e.g. `keyBuilder::write_generic_type_references` needs a `c` argument).
- **Helper structs that hold `c *Checker`** (`Relater`, `TypeDiscriminator`, `ObjectLiteralDiscriminator`,
  `TupleNormalizer`) drop the `c` field; every method takes `c: &mut Checker` as the first parameter after the receiver,
  and Go `r.c.foo()` -> `c.foo()`. Each checker owns five relation tables. `Relation` selects the table and the
  corresponding pool of idle `P<Relater>` values. The relation kind is immutable. Lookups borrow
  the table briefly and writes require an exclusive checker borrow. A fork starts with empty
  tables and pools. A relater keeps a stable handle because Go
  stores relater methods as values (`newInferenceContext(..., r.isRelatedToWorker)`, `findMatchingDiscriminantType(s, t,
  r.isRelatedToSimple)`): in Rust that is `|c, s, t| r.is_related_to_simple(c, s, t)` with `r: P<Relater>` copied into
  the closure. `trait Discriminator { len, name, matches }` — all `(&mut self, c: &mut Checker, …)`; a Go
  `Discriminator` parameter is `&mut dyn Discriminator`. `TypeDiscriminator<'a>` holds
  `is_related_to: &'a mut dyn FnMut(&mut Checker, P<Type>, P<Type>) -> Ternary`.
- A flow walk takes a `Box<FlowState>` from its checker, passes `&FlowState` to helpers and
  returns the cleared box to the checker. Nested walks take their own state.
  An `InferenceState<'a>` borrows its inference list for the walk. Only the empty recursion stacks
  and visited map go back into the pool. Neither walk exposes a handle to its state.
  `CallState` is a plain struct passed as `&mut CallState`.
- **Named func types**: `TypeComparer` = `&'static dyn Fn(&mut Checker, P<Type>, P<Type>, bool) -> Ternary` (Copy; build
  with `type_comparer(|c, s, t, report_errors| …)`); `ErrorReporter<'a>` = `&'a mut dyn FnMut(&mut Checker, &'static Message,
  &[&dyn Display])` (usually `Option<ErrorReporter>`).
- Dropped Go fields: `symbolArena`/`signatureArena`/`indexInfoArena` (use `P::new`), `tracer` (all tracing blocks are
  dropped), `ctx` (`isCanceled` is `false`; `was_canceled` kept), `mu`,
  and the never-assigned `getGlobalClassAccessorDecoratorContxtType`.
  `ambientModulesOnce` is a `bool`; nil-able maps that Go resets or tests for nil are `Option<FxHashMap>`
  (`flow_type_cache`, `packages_map`). Go `map[string]V` fields use `String` keys (the generator maps `map[string]V`
  the same way); `collections.Set[T]` is `tsrs_core::collections::Set<T>`.
- Package-level vars: `typeofNEFacts` / `intrinsicTypeKinds` are `LazyLock<FxHashMap<&str, _>>` (`typeofNEFacts.get(text)`),
  `JsxNames.intrinsic_elements` / `ReactNames.fragment` (snake_case fields), `LanguageFeatureMinimumTarget.class_fields`,
  `primitive_type_alias_suggestions()` and `get_feature_map()` are functions, `SignatureKeyErased` & co. and
  `nonDottedNameCacheKey` are `const CacheHashKey`. Go-named lowercase types keep their Go names (`keyBuilder`,
  `errorState`, `orderedSet`, `thisAssignmentDeclarationKind` with variants `None/Typed/Constructor/Method`).
  `symbolTableID` (a `u64` alias) is declared in checker.rs; the `stKind*` constants belong to printer.rs.
- printer_types.rs holds what printer.rs signatures need from other packages: `nodebuilder.Flags` / `InternalFlags`,
  `trait SymbolTracker`, `SymbolAccessibility(Result)` (from `printer`), `VerbosityContext`,
  `accessibleSymbolChainContext`, `SymbolTrackerImpl` and the `tsrs_printer` seam (section "Node builder"); `EmitResolver`
  is in nodebuilder_types.rs. Go `context.Context` parameters are the unit struct `Context`; `iter.Seq[T]` is
  `Seq<T> = Vec<T>`.
- `evaluator.go` is ported as `evaluator.rs`: `evaluator::Result { value: LiteralValue, … }` (always written with the
  module path; it would shadow `std::result::Result`), `evaluator::evaluate(host, evaluate_entity, outer_kinds, expr,
  location)`, `evaluator::any_to_string`, `evaluator::is_truthy`. The checker calls `self.evaluate(expr, location)`.

## Node builder

Error messages render types, symbols and signatures through Go's pipeline: `c.typeToString` & co. (printer.rs) ->
`NodeBuilder` entry point (nodebuilder.rs) -> `NodeBuilderImpl` builds synthetic type nodes (nodebuilderimpl_*.rs,
nodebuilderscopes.rs; symbol chains via symbolaccessibility.go in printer.rs) -> `tsrs_printer::Printer` prints them.
Baselines compare the text byte for byte, so all of it is ported faithfully.

**Handles and receivers.** Lazy resolution can report a diagnostic that formats a second type on the same
builder. Each call pushes a context. `BuilderScope` restores the previous context on return or unwind.

| Go | Rust | methods |
| --- | --- | --- |
| `*NodeBuilder` | `Rc<NodeBuilder>` owns the implementation and hover verbosity | Pass `&mut Checker` to entries that need it. |
| `*NodeBuilderImpl` | `Rc<NodeBuilderImpl>` owns the factory, emit context, pseudo-types and caches. | Use `b.as_rc()` for an owned handle. |
| `*NodeBuilderContext` | `Rc<NodeBuilderContext>` with `Cell` and `RefCell` fields | Use `b.ctx()` while an entry point runs. |
| `*SymbolTrackerImpl` | `Rc<SymbolTrackerImpl>` with a weak link to its context | `b.tracker()` returns `Rc<dyn SymbolTracker>`. |
| `*VerbosityContext` | `Option<P<VerbosityContext>>` with `Cell` fields | `vc.truncated.set(true)` |

- Release context collection borrows before calling the checker or builder. The tracker can call back into
  the builder. `tracked_symbols` stores `TrackedSymbolArgs` by value. A nested operation saves its vector
  with `mem::take` and restores it afterwards. The four scope maps and sets use copy-on-write storage.
- The builder owns three maps. Serialized types use the enclosing declaration and
  `CompositeTypeCacheIdentity` as a key. A lookup clones an `Rc<SerializedTypeEntry>` before replaying
  tracked symbols. Fake scopes map a declaration to its kind. Module specifiers use the symbol, enclosing
  path and resolution mode. Both specifier and fake scope results are copied.
- A caller that needs reverse lookup passes a borrowed `IdentifierSymbols` to `new_node_builder_ex`.
  The builder shares the map with the caller until the request ends. Declaration transforms skip the map.
  Hover and inlay hints read the synthesized identifier bindings. Auto-import borrows them during its walk.
- Returned cleanup funcs (`saveRestoreFlags`, `enterNewScope`, `addSymbolTypeToContext`) are
  `Box<dyn FnMut(&mut Checker)>`; call them as `cleanup(c)`. An owned `Rc` from `b.ctx()` inside them is fine.
- Constructors are ported: `new_node_builder[_ex](c, e[, id_to_symbol])`, `new_node_builder_impl`,
  `new_symbol_tracker_impl` (Go's `tracker.(*SymbolTrackerImpl)` is `tracker.as_symbol_tracker_impl()`), and
  `NodeBuilder::emit_context()`. `Checker::get_node_builder` creates a builder with a fresh emit context.

**Factory and emit context.** `b.f` is a `tsrs_ast::NodeFactory` handle sharing the emit context's factory (its
`on_create` hook marks nodes `Synthesized`, which `ast.NodeIsSynthesized`-style checks rely on). All factory methods
take `&self`, so Go's nested calls port as written: `b.f.new_type_reference_node(b.f.new_identifier(n), None)`,
`b.f.new_node_list(vec![…])`, `node.clone_node(&b.f)`, `b.f.deep_clone_node(Some(n))`. `ast.ReplaceModifiers(f, …)`
is `replace_modifiers(&b.f, node, modifiers)`, `ast.CreateModifiersFromModifierFlags(flags, f.NewModifier)` is
`create_modifiers_from_modifier_flags(flags, |k| b.f.new_modifier(k))`. `b.e` is `Rc<EmitContext>`; its methods take
`&self`: `b.e.add_emit_flags(node, EmitFlags::NoAsciiEscaping)`, `set_emit_flags`, `original(node) -> Option`,
`most_original(Option<P<Node>>) -> Option<P<Node>>` (Go nil in, nil out), `set_original_ex(node, original, allow_overwrite)`,
`assign_comment_range(to, from)`, `add_synthetic_leading_comment(node, kind, text, has_trailing_new_line) -> P<Node>`
(and `_trailing_`). `printer.EFSingleLine` -> `EmitFlags::SingleLine`.

**The `tsrs_printer` seam.** The checker names the printer crate (API documented at the top of
`crates/tsrs_printer/src/lib.rs`) only through the re-exports at the top of printer_types.rs: `EmitContext`,
`EmitFlags`, `EmitTextWriter`, `Printer`, `PrinterOptions` (all Go fields), `PrintHandlers`, `new_emit_context()`,
`new_printer(options, handlers, Some(emit_context)) -> Printer`, `new_text_writer(new_line: &str, indent_size: usize)
-> Box<dyn EmitTextWriter>`, `get_single_line_string_writer() -> (Box<dyn EmitTextWriter>, impl FnOnce())` (Go's
writer + pool release func: `let (mut writer, put_writer) = get_single_line_string_writer(); …; put_writer();`),
`Printer::write(&mut self, node, source_file: Option<P<SourceFile>>, writer: &mut (dyn EmitTextWriter + 'static),
source_map_generator)` (always pass `None` for the source map; a `Box` writer is passed as `&mut *writer`),
`Printer::emit(&mut self, node, source_file) -> String`, `writer.string()` (Go `String()`). `printer::NodeFactory` is
reached as `e.factory` (a handle like `ast::NodeFactory`, `&self` methods, derefs to it) and is not re-exported.

**Visitors that need the checker.** In nodecopy.rs, `clone_binding_name` and
`attach_symbol_visitor_func` use a `BorrowedVisitor` with a mutable checker borrow.
`ExistingVisitor` borrows the checker for one walk and uses the builder's factory.
These visitors release the borrow when the walk returns.

**Recovery during node copying.** A `RecoveryBoundary` holds a weak reference to
its builder context. It saves the old tracker, tracked symbols, error state and
length. The `WrappingTracker` owns the boundary and wrapped tracker. Deferred
reports (`Box<dyn FnOnce() + 'cx>`) can retain a clone of the wrapped tracker
until the boundary has restored the context.

**Emit resolver.** A file's `Rc<EmitResolver>` owns an emit context and a
`CheckerSlot`. It initializes a `ReferenceResolver` and a shared declaration
builder on demand. The reference resolver stores checker hooks as function
pointers. The declaration builder skips the reverse identifier map.

`CheckerSlot::lend_for_emit` transfers the pooled checker to the slot for the
transform. Only the active slot's identity is thread-local. `with` checks out the
checker for one callback. When a callback re-enters the visitor it can `lend`
the checker again. The guards restore each owner on return or unwind. Resolvers
on the same checker share synthesized JSX imports and accessible chains during
one transform. A nested transform has its own maps. Declaration visibility and
alias marks stay with the checker.

The built-in pool lends a `PooledChecker<'db, 'cx>` to a single-file
declaration diagnostic query through `with_pooled_checker`. The callback
must work for any `'cx`. An active worker keeps its checker. A retired
worker creates one for the query. The program caches only diagnostics
that borrow the file graph, so cache hits can skip the pool.

Type-aware lint rules use `for_each_checker_query`. Create the active
rules inside the file callback so their saved types borrow that worker.
Use `ScopedRuleContext<'db, 'cx, '_>` when a listener needs the checker.
Only the completed reports leave the callback. The public `Rule` and
`RuleContext` types still default to `Checker<'db, 'db>`.

Keep the emit host inside the transform. The printer borrows the program
and receives completed syntax and the emit context. For a declaration
map, `DeclarationMapSource` holds the original file and line offsets.
The file graph owns the text and span map.

The caller serializes access in place of Go's `checkerMu`. Where Go has both
exported and internal methods, Rust adds `_exported` to the public method,
as in `is_declaration_visible_exported`. Symbol tracker callbacks use internal
methods with the checker already borrowed. A nil result from
`create_type_parameters_of_signature_declaration` maps to `None`.

**pseudochecker** (crate `tsrs_pseudochecker`, no checker dependency; checker imports it as `pseudochecker::`, with
`PseudoChecker`, `PseudoType`, `PseudoParameter`, `PseudoObjectElement`, `new_pseudo_checker` at the crate root):
`P<PseudoType> { kind: PseudoTypeKind, data: PseudoTypeData }` (enum of Go's data structs; `pt.as_pseudo_type_inferred()`
& co. are Go's casts), the singletons are statics (`*pseudochecker::PseudoTypeUndefined`), constructors keep Go names
(`pseudochecker::new_pseudo_type_union(&[pt, *pseudochecker::PseudoTypeUndefined])`), slices are `&'static [..]`,
`PseudoChecker` methods take `&self` (`b.pc.get_type_of_declaration(decl)`). lookup.go is ported in lookup.rs.

**modulespecifiers** (crate `tsrs_modulespecifiers`, checker imports it as `modulespecifiers::`): types.go etc. in
types.rs (`UserPreferences { import_module_specifier_preference: ImportModuleSpecifierPreference::ProjectRelative, .. }`,
`ModuleSpecifierOptions { override_import_mode }`, `ModuleSpecifiersResult`, string enums with `as_str()`), function bodies
in compare.rs/preferences.rs/specifiers.rs/util.rs (ported; differential test against Go in
`crates/tsrs_compiler/tests/integration/modulespecifiers_oracle_test.rs`). Go `Host` = `trait ModuleSpecifierGenerationHost: OutputPathsHost`;
`NodeBuilder.host`/`NodeBuilderContext.host` are `&'static dyn ModuleSpecifierGenerationHost`, obtained from the program
by `Program::as_module_specifier_generation_host()` (Go's implicit interface conversion). `CheckerShape` is implemented
by `Checker` (so pass `c` where Go passes `b.ch`). `SourceFileForSpecifierGeneration`/`ast.HasFileName` parameters are
`P<SourceFile>`, `*core.CompilerOptions` is `&CompilerOptions`. `ProcessEntrypointEnding` (language-service auto-imports)
is ported in util.rs as `process_entrypoint_ending`.

## Types

```rust
pub struct Type {                           // schematic, 32 bytes native, 24 on wasm32
    links: TypeLinks,                       // typed payload, object flags and distribution bit
    fields: TypeFields,
}
pub struct TypeFields {
    flags: TypeFlags,                       // fixed at construction
    pub id: TypeId,
    names: SparsePair<Symbol, TypeAlias>,
}
#[derive(Clone, Copy)]
pub enum TypeData<'a> { Intrinsic(&'a IntrinsicType), Literal(&'a LiteralType), UniqueESSymbol(..),
                    Object(&'a ObjectType) /* anonymous */, TypeReference(..), Interface(..), Tuple(..),
                    InstantiationExpression(..), Mapped(..), ReverseMapped(..), EvolvingArray(..), Union(..),
                    Intersection(..), TypeParameter(..), Index(..), IndexedAccess(..), TemplateLiteral(..),
                    StringMapping(..), Substitution(..), Conditional(..) }
```

Use `P<Type>` and create types with `self.new_type(flags, object_flags, payload)`.
A single `Joined` allocation holds the header and its concrete payload.
The writer places the payload in its final slot, then builds the header from
a shared borrow of that payload. The allocation owns both values.

Each `TypeLinks` variant borrows its concrete payload. Match on the borrowed
`TypeData` returned by `t.data()`. The header holds the flags, ID and one word for the
optional symbol and alias. A single link fits directly in that word. When
both links are present, the word points to an immutable pair in the
checker's graph. Read them with `t.symbol()` and `t.alias()`. Pass the
checker database to the setters so they can allocate a new pair.
The `tsrs_checker` crate forbids unsafe code. Keep the region owner alive
while using a handle or any reference derived from it.

Go models the type hierarchy by struct embedding (`TupleType` ⊃ `InterfaceType` ⊃ `TypeReference` ⊃ `ObjectType` ⊃
`StructuredType` ⊃ `ConstrainedType`; `UnionType`/`IntersectionType` ⊃ `UnionOrIntersectionType` ⊃ `StructuredType`;
the other instantiable kinds ⊃ `ConstrainedType`). Rust keeps the same structs, each holding its Go-embedded parent as its
first field, named after the parent in snake_case (`constrained_type`, `structured_type`, `object_type`, `type_reference`,
`interface_type`, `union_or_intersection_type`), and implementing `Deref` to it, so promoted fields and methods resolve
exactly like Go: `t.as_interface_type().resolved_type_arguments.get()`, `t.as_object_type().target.get()`,
`t.as_structured_type().properties()`.

- `as_<struct>()` accessors borrow the type and panic on a shape mismatch. The six
  `try_as_…()` projections return `Option<&…>`. The sealed `TypePayload` implementations,
  tags, stored variants and `TypeData<'a>` views come from a single declaration.
  Accessors match the variant independently of semantic flags. The compiler checks the
  concrete payload type and its thread-safety bounds.
- Set immutable fields at construction. A literal value, tuple element description, indexed
  access operand, deferred reference node, inference type parameter or conditional root can
  then be read directly. Shared fields that change
  use `SharedCell`, overlay cells or checked borrow guards. Checker-local records may use
  `Cell` or `RefCell`. Release table guards before recursive resolution.
- Where Go distinguishes nil and empty slices, use an optional borrow tied to the graph
  (`VarianceLinks.variances`, `WideningContext.siblings`/`resolved_properties`, `ContainingSymbolLinks.extended_containers`,
  `TypeReference.resolved_type_arguments`, `UnionOrIntersectionType.resolved_properties`, `TypeNodeLinks.outer_type_parameters`,
  `SwitchStatementLinks.witnesses`).
- `RecursionStacks` owns the source and target paths, their expansion flags and the pending
  keys or inference visits. A nesting walk has exclusive access to the cached identities.
  Drop the guard before a recursive comparison or inference action and borrow again on return.
- A union or intersection stores a typed `TypeTail`. The variant determines which record to
  allocate on the first write. Both records contain shared property caches.
- A type parameter keeps the implicit `this` flag with its target. Use `is_this_type()`
  and `set_is_this_type(value)` to read and change the flag. Inference lists can borrow
  a singleton slot directly. Their setter takes the graph that owns the list.
- A signature stores the no-predicate flag and the cached minimum arity in one byte.
  Use the arity accessors for the full count. The optional tail stores a declared
  minimum of 255 or more and a resolved minimum of 126 or more.
- The relater's stack caches a `RecursionId` or an intersection target. Expand an intersection
  only as far as a match requires. Resolving later constituents early can change diagnostic
  ordering and the instantiation budget. Pooled relaters keep their original handle for callbacks.
  Each relater owns an append-only vector of related diagnostics for one comparison. A snapshot
  records the current head index. Restoring it selects a branch without truncating the others.
  Reporting reverses that branch into insertion order. Returning the relater clears all branches.
- **`GoMap<K, V>`** (types.rs): a Go map field — pointer-sized, nil until `make()`/`set()`. `get(&k) -> Option<V>`,
  `has`, `set(k, v)` (creates the map if nil), `delete`, `len`, `is_nil`, `make`, `clear`, `entries()` snapshot,
  `assign(map)` for `x.m = freshMap`, `get_ref`/`set_ref` for aliasing. Used for `instantiations`, `constituent_map`,
  `TypeAliasLinks.instantiations`, `ConditionalRoot.instantiations` and other type-specific caches.
  Shared symbol tables use checked borrows. A lazy member slot must be allocated in the
  seed's arena when its layout is seeded. The overlay recognizes a frozen field by its address.
  A heap buffer inside an arena-owned vector would bypass that check.
- Go `any` literal values are `LiteralValue { String(&'static str), Number(Number), Boolean(bool), BigInt(PseudoBigInt) }`
  (Copy, Eq, Hash); Go's nil is `Option::None`, so a nil-able `any` is `Option<LiteralValue>` (the generator's usual
  pointer rule): `LiteralType.value: Option<LiteralValue>`, `evaluator::Result.value: Option<LiteralValue>`,
  `EnumLiteralKey.value: LiteralValue`. Stored diagnostic arguments (Go `[]any` in `ErrorChain.args`,
  `DiagnosticAndArguments`, `DiagnosticDetails`) are pre-formatted `Vec<String>`.
- `Ternary` is a Copy newtype over `i8` with `Ternary::{False, Unknown, Maybe, True}` and `&`, `|`, `&=`, `|=`.
- Go methods on types.go structs exist with snake_case names (`call_signatures()`, `type_parameters()`,
  `outer_type_parameters()`, `element_flags()`, `type_()` for `TypePredicate.Type()`, …). `t.Distributed()` is
  `t.distributed()` via `trait TypeExt` on `P<Type>`; Go's nil-receiver `alias.Symbol()` works on
  `Option<P<TypeAlias>>` via `TypeAliasOptExt`. `TypeFlags`/`VarianceFlags` implement `Display` (Go `String()`),
  `format_type_flags(flags)`.
- `TypeMapper` occupies two words, 16 bytes on 64-bit targets and 8 bytes on 32-bit
  targets. The first word selects the mapper kind. The second stores its other
  operand and escape bit. Arrays of two or three substitutions borrow both input
  arrays directly on 64-bit hosts. On 32-bit targets an aligned descriptor holds
  each borrow. Other lengths use a pair of slice descriptors. All lengths preserve
  the original slice identities in `m.data()`.
  The checker reuses simple, merged and composite mappers only after
  the owning call finishes and only in the same allocator. Temporary conditional mappings
  have a non-copyable owner. A temporary array of two to four targets uses initialized
  slots. Its `TypeMapperData` view snapshots the targets, so a later checkout cannot alter
  the view. Ordinary array mappers retain their input slices. Escaped or frozen mappers cannot return to the pool.
  Inference contexts with the built-in assignability comparison reuse their records, parameter
  slots and candidate buffers together. Read a parameter with `InferenceInfo::type_parameter()`.
  Each checker retains its construction regions and any inherited regions until it drops.
  Its read-only identity is `Checker::owner_id()`. A copied graph handle still needs its owner.
  Call `mapper()` and `non_fixing_mapper()` on `P<InferenceContext>` through `InferenceContextExt`.
  On a cache miss, the context can belong to an enclosing region. Use `enter_cache_owner`
  for lazy mapper and auxiliary record allocation. This routes the new record to storage
  that can outlive the current scratch scope. The context still needs to retain the inputs.
  `Checker::with_inference_snapshot` lends a temporary clone to its callback. Calling
  `retain_mapper()` marks the mapper and its context as escaped before returning the handle.
  Each active mapper depth reuses a checker-owned `ActiveMapperCache` (Go `clearableMap`). Keys without
  aliases use the type ID directly. For 32-bit keys, clearing starts a new generation and only live
  entries move during growth. A generation wrap clears every slot before reuse. A separate packed
  table holds wider keys and clears with the same stack frame. A signature and its mapper may
  share a newly allocated type-parameter list. Keep it distinct from the original signature's list.
  Go `m.Map(t)` becomes `m.map(c, t)`. The free functions from mapper.go
  keep their names (`new_simple_type_mapper`, `new_array_type_mapper`, `new_array_to_single_type_mapper`,
  `new_deferred_type_mapper`, `new_function_type_mapper(|c, t| c.x(t))`, `new_merged_type_mapper`,
  `new_composite_type_mapper`, `new_type_mapper`, `merge_type_mappers`, `prepend_type_mapping`, `append_type_mapping`);
  `getMappedType(t, m)` needs the checker and is the method `self.get_mapped_type(t, m)`; `combine_type_mappers`,
  `map_type_with_composite_mapper`, `new_backreference_mapper`, `new_inference_type_mapper` are checker methods as in Go.
- Hash keys: `CacheHashKey { hi: u64, lo: u64 }` (Go `xxh3.Uint128`, xxh3-128 via `xxhash-rust`):
  `CacheHashKey::hash_128(bytes)` = Go `xxh3.Hash128`, `CacheHashKey::hash_string_128(s)` = `xxh3.HashString128` (const fn),
  `is_zero()`. `keyBuilder` (struct in checker.rs, methods ported in checker_09.rs) keeps Go's byte layout
  (little-endian widths, 192-byte inline buffer, `overflow_buffer: Option<Vec<u8>>`).
  Union and intersection caches store keys for unaliased pairs in a separate table
  keyed by the low word. The high word selects the table. A generic object's
  instantiations share a high word until a second one appears. The cache then
  restores full keys for every entry. All lookups compare the complete 128 bits.

## Links

Checker link stores own their records. `get` creates a record on first use and borrows it from the store.
`try_get` borrows an existing record. Use either for an immediate read or write. The checker can grow
the store during any recursive call, so carry the typed ID returned by `ensure` across the call and
index the same store when the call returns. For example, the function, class and module resolver
publishes its result through the flow memo helper.

```rust
let links = self.value_symbol_links.ensure(symbol);
if self.value_symbol_links[links].resolved_type.get().is_none() {
    let t = self.get_type_of_func_class_enum_module_worker(symbol);
    self.remember_symbol_type(links, t);
}
```

An ID belongs to the checker and store that issued it. Stores append records and never reuse their
indices. A fork clones the initialized records, including mutable side records for value symbols and
outer type parameters. Frozen graph objects referenced by those records still use the graph's overlay
rules. The memory limiter includes heap capacity for link storage when choosing a checker to retire.

Identity tables omit the common upper bits of aligned addresses. A second table stores keys outside
that range in full. Addresses only identify entries. The table's lifetime stays tied to the graph.
Stores indexed by node or symbol IDs divide them into groups of 128. A group can use the ID offset directly
until an insertion skips an offset. It then records the insertion order separately so existing IDs
still select the same values.

Lazy mapped types keep their member tables in the checker. A pending member or index lookup is recorded
before recursion. Carry only the immutable mapping parameters through that call. Full resolution can take
the table, so check that it still exists before updating a pending result.

Link stores are keyed by the arena object. Most are `LinkStore<K, V>` (links.rs: `LinkStore<Node, NodeLinks>`,
`LinkStore<Symbol, AliasSymbolLinks>`, …), whatever store flavor Go uses, with `get` (creates the links on first use),
`try_get` and `has`. `NodeValueLinkStore` and `SymbolArenaLinkStore` have the same API, `NodeLinkStore` and
`SymbolLinkStore` have `get`/`try_get` only, and `SymbolReferenceLinkStore` stores reference kinds
(`reference_kinds`/`add_reference_kinds`); see the field types in checker.rs.
`MembersAndExportsLinks` derefs to `[Cell<Option<P<SymbolTable>>>; 2]`: `links[kind as usize].get()`.

Mapped keys and synthetic origins use the value symbol links. For a mapped property
whose key and name are the same type, the immutable property record stores that type
once. A later write copies both values into independent fields. An instantiated symbol
can recover its target from the declaration owner only if they are identical. Pass the
symbol whose links you looked up to `target` and `instantiation` so nested instances
retain their immediate target. Cloning a link copies any mutable fields into a separate record.

## Name resolution in module files

Checker files import only what they use. lib.rs re-exports the data model and most checker modules
(`pub(crate) use checker_01::*` …), so free functions of those files resolve unqualified elsewhere;
a module without the re-export (checker_02.rs,
services.rs, …) keeps its free functions to itself. A few checker free functions have the
same name as a tsrs_ast function (`is_binary_operator`, `is_assignment_operator_or_higher`, `is_type_assertion`,
`entity_name_to_string`, `is_node_descendant_of`, `is_instantiated_module`, …); an unqualified call from another file is
ambiguous (E0659): write `crate::name(..)` for the checker's (what Go's unqualified call means) or `ast::name(..)`.

## Diagnostics

`self.error(node, &diagnostics::X, &[&a, &b]) -> P<Diagnostic>`; same pattern for `error_or_suggestion`,
`error_at`, `new_diagnostic_for_node(node, &diagnostics::X, &[…])`, `add_related_info`, error chains
(`P<ErrorChain>`/`chain_diagnostic_messages`) — names and argument order as Go.
Types/symbols/signatures in messages go through `self.type_to_string(t)`, `self.symbol_to_string(s)`,
`self.signature_to_string(sig)` etc. (Go names, snake_case, returning `String`).

## Conventions for nil

Use `Option<P<Type>>` only where Go can really hold nil. Check the Go callers and body for nil parameters and
results, following [the porting guide](PORTING.md#memory-model-the-important-part). Change a signature only when
it is wrong for the Go semantics, and update its callers in the same change.

## Finding signatures

The Rust sources are the reference: grep them for a function's signature
(`rg -n 'fn get_type_of_symbol\b' crates/tsrs_checker/src`). There is no separate signature index; the generated
`docs/sigs/*.txt` files and the bootstrap stub generator with its advisory signature files have been removed.

Use [the porting guide](PORTING.md) for type and callback mappings. Keep each ported function's Go origin marker
(`// checker.go:1234`); it locates the corresponding Go code. Hand-written helpers have no marker.
