# `tsrs_ast` API contract

This is the contract between the AST crate and everything that consumes it (scanner,
parser, binder, checker, compiler). The `ast-core` agent implements it and keeps this
file accurate; if reality has to deviate, this file is updated in the same commit.

Everything follows `docs/PORTING.md`. The Go originals are `ts-ref/tsc/internal/ast/*.go`.
Most of the crate is generated: `node tools/gen-ast/gen-ast.ts` writes `src/generated.rs` from
`ts-ref/tools/scripts/tsc/ast.json` (the same schema Go's `ast_generated.go` comes from), and
`node tools/gen-ast/gen-flags.ts` writes `kind.rs` and the flag files. Do not edit generated files.

Import everything with `use tsrs_ast::*;` (or `use tsrs_ast as ast;` and `ast::is_identifier(n)`):
`lib.rs` re-exports every module.

## Ownership

Keep the file graph alive while using its records. `Db<'db>` borrows a
`FileStorage<'db>`. Pass it to the factory and to operations that may allocate.
In the signatures below, `P<Node>` abbreviates `P<'db, Node<'db>>`, and
the same convention applies to other graph handles. Copying a handle
preserves identity and the lifetime of the borrow.

```rust
let db = &FileStorage::new(8192);
let factory = NodeFactory::fresh(db);
let name = String::from("item");
let node = factory.new_identifier(factory.alloc_text(&name));
drop(name);
assert_eq!(node.text(), "item");
```

Text already borrowed for `'db` can be passed directly. For shorter inputs use
`factory.alloc_text`, `tsrs_core::alloc_slice(db, items)` or another graph allocation.
Methods such as `new_node_list_from_static` share a graph borrow. Their
historical names do not require a process lifetime.

## Node

```rust
pub struct Node<'db>(NodeRecord<'db>);

// Node dereferences to the fields of its record.
pub struct NodeFields {
    pub flags: OwnedCell<NodeFlags>,
    pub(crate) id: AtomicU32,
    pub(crate) loc: LocationCell,
}

// The payload view borrows the node for 'a. Its links still borrow the graph for 'db.
#[derive(Clone, Copy)]
pub enum NodeData<'db, 'a> {
    Token,
    Identifier(IdentifierRef<'db, 'a>),
    BinaryExpression(&'a BinaryExpression<'db>),
    SourceFile(&'a SourceFile<'db>),
    // … one variant per Go node data struct (not per Kind: ForInOrOfStatement serves ForIn/ForOf,
    // BindingPattern serves ArrayBindingPattern/ObjectBindingPattern, TypeAliasDeclaration serves
    // JSTypeAliasDeclaration, …)
    FlowSwitchClauseData(&'a FlowSwitchClauseData<'db>),
    FlowReduceLabelData(&'a FlowReduceLabelData<'db>),
}
```

Generated payload and base accessors borrow the node. For `Token`, `OmittedExpression`,
`KeywordTypeNode`, `ThisTypeNode`, `JsxOpeningFragment`, `JsxClosingFragment` and `JSDocAllType`,
the payload is a unit struct. These nodes allocate only the 24-byte header.
Other nodes have a payload in the same allocation. The record label packs
the kind, payload tag, markers and parent. Its typed variant selects the
payload at construction and checks the tag on access, including in release
builds. The entire AST crate forbids unsafe code. In `tsrs_core`,
`Record::try_payload_with_label` derives the payload pointer from the
compressed reservation or the containing slab. The resulting reference
is tied to the header borrow.

Nodes are always handled as `P<Node>`. A Go function that takes a typed data pointer
(`*ast.BinaryExpression`) takes `P<Node>` in Rust. Keep the handle for operations that
need identity. Import `tsrs_ast::NodeHandle` for `visit_each_child`, `clone_node`, `jsdoc`
and `eager_jsdoc`. These operations use the caller's existing handle.

`TextRange` is 8 bytes and stores two `TextPos` values. A `TextPos` is either `Synthetic` or
`Source(SourcePos)`; source positions and offsets are `u32` UTF-8 byte offsets. Use `source_offset()` when absence is
valid and `expect_source(reason)` when the Go invariant requires a parsed/source position. Collection indexes and
counts are `usize`; an absent index is `Option<usize>`, never `-1`. These choices preserve the pinned layouts:
`TextRange` 8 bytes, `Node` 24 bytes, and `NodeList` 16 bytes with compressed pointers.

Methods on `Node` (all `&self`), hand-written in `ast.rs` unless noted:

- `pos()`, `end()`, `loc()`, `set_loc(TextRange)`, `flags()`, `set_flags(NodeFlags)`, `parent()`,
  `set_parent(Option<P<Node>>)`, `kind_string()`, `kind_value()`.
  Go `node.Parent.Kind` (Go assumes non-nil) -> `node.parent().unwrap().kind()`.
- Casts (generated): `as_<snake_case struct name>() -> &<Struct>` for every node struct, e.g.
  `as_binary_expression()`, `as_identifier()`, `as_type_assertion()` (struct `TypeAssertion`, kind
  `TypeAssertionExpression`), `as_jsdoc_parameter_or_property_tag()`, `as_source_file()`. Panics on
  mismatch like the Go type assertion. `as_source_file_p() -> P<SourceFile>` for the pointer form.
- Generic accessors (same Go names in snake_case; `Type()` is `type_node()`). Nil-able -> `Option`,
  node slices -> `&'db [P<Node>]` (`&[]` when Go returns nil). Exact return types:
  - `Option<P<Node>>`: `name()`, `expression()`, `type_node()`, `initializer()`, `body()`,
    `label()`, `attributes()`, `module_specifier()`, `import_clause()`, `postfix_token()`,
    `question_token()`, `question_dot_token()`, `type_expression()`, `property_name()`,
    `property_name_or_name()`
  - `P<Node>`: `tag_name()`, `statement()`, `class_name()`
  - `Option<P<NodeList>>`: `parameter_list()`, `argument_list()`, `type_argument_list()`,
    `type_parameter_list()`, `member_list()`, `statement_list()`, `comment_list()`
  - `P<NodeList>`: `children()`, `property_list()`, `element_list()`
  - `&'db [P<Node>]`: `parameters()`, `arguments()`, `type_arguments()`, `type_parameters()`,
    `members()`, `statements()`, `comments()`, `properties()`, `elements()`, `modifier_nodes()`
  - `Option<P<ModifierList>>`: `modifiers()` (generated); `modifier_flags() -> ModifierFlags`;
    `decorators() -> Vec<P<Node>>`
  - `Option<P<Symbol>>`: `symbol()`, `local_symbol()`; `locals() -> Option<P<SymbolTable>>`;
    `flow_node() -> Option<P<FlowNode>>`, `set_flow_node(Option<P<FlowNode>>)` (panics without flow node data, like Go's
    nil dereference), `has_flow_node_data()` (Go `FlowNodeData() != nil`)
  - `text() -> &'db str` (joined texts for JsxNamespacedName/JSDoc text are arena-allocated),
    `raw_text() -> &'db str`, `is_type_only()`, `can_have_statements()`, `is_jsdoc()`,
    `contains(Option<P<Node>>) -> bool`, `iter_children() -> Vec<P<Node>>`
  - `jsdoc<'a>(&'a self, file: Option<&'a SourceFile>) -> &'a [P<Node>]` and `eager_jsdoc(file)` borrow the node and any supplied file.
- Base-struct accessors (generated) return `Option<&XxxBase>`: `case_or_default_clause_data()`,
  `declaration_data()`, `exportable_data()`, `locals_container_data()`, `function_like_data()`, `class_like_data()`,
  `body_data()`, `literal_like_data()`, `template_literal_like_data()`. The flow node is read and written only through
  the node-level accessors above. Compressed identifiers keep a typed flow link and a
  handle to a string descriptor. For a source token of 1–62 bytes, six spare header bits
  store the byte length and the descriptor is shared with its source file. Longer tokens
  and synthetic names keep their own slice. Plain pointers use a packed string. A verified
  source token of up to 131,071 bytes keeps its original end in either layout.
- Mutators (Go `node.AsMutable().SetX`; `as_mutable()` exists and returns `&Node`):
  `set_modifiers(Option<P<ModifierList>>)`, `set_type(Option<P<Node>>)`, `set_expression(P<Node>)`,
  `set_initializer(P<Node>)`. Only the kinds the reparser mutates are supported (see the Cell list);
  the other Go cases panic.
- `for_each_child(&self, v: &mut dyn FnMut(P<Node>) -> bool) -> bool` — same contract as Go
  `ForEachChild` (returning `true` stops and propagates `true`). Recursion:
  `fn walk(n: P<Node>) -> bool { … n.for_each_child(&mut |c| walk(c)) }`.
- `visit_each_child(&self, v: &mut NodeVisitor) -> P<Node>`, `clone_node(&self, f: &NodeFactory) -> P<Node>`
  (Go `Clone`; named `clone_node` because `clone` collides with `Clone::clone` on `P`).

Free functions mirror Go (generated): `is_<struct>(node: P<Node>) -> bool` for single-kind structs
(`is_type_assertion`, `is_js_type_alias_declaration` for kind aliases), `is_<kind>` for multi-kind
structs (`is_for_in_statement`, `is_for_of_statement`, `is_case_clause`, `is_object_binding_pattern`,
`is_jsdoc_parameter_tag`, …), `is_token`, `is_keyword_expression`, `is_keyword_type_node`, and the
kind-alias guards on `Kind`: `is_token_kind(kind)`, `is_keyword_kind`, `is_modifier_kind`,
`is_assignment_operator`, `is_binary_operator`, … (Go `IsXxx(kind Kind)` names; `IsJSDocKind` is the
hand-written utilities one). Everything from `utilities.go` is under its snake_case name (agent `ast-util`).

Parent pointers work exactly as in Go: `parent` is a `Cell`, so the parser's
`finishNode`/`overrideParentInImmediateChildren` is
`node.for_each_child(&mut |c| { c.parent.set(Some(node)); false })`, and `set_parent_in_children`
(utilities) walks the same way.

## Node data structs

One struct per Go struct, same name. Fields are the snake_case of the Go fields
(`Left` -> `left`, `OperatorToken` -> `operator_token`, `Type` -> `type_`, Go-private `name` ->
`name`, `JSDocPropertyTags` -> `jsdoc_property_tags`). All fields are `pub`.

Field types:
- Child node: `P<Node>`; nil-able child: `Option<P<Node>>`. A child is nil-able when ast.json marks it
  optional, **or** the Go parser was observed to leave it nil (oracle `tools/oracle/nilfields` over the
  whole test corpus + lib files, parsed as .ts/.tsx/.js; input file `tools/gen-ast/nilable-fields.json`),
  or it is constructed nil by the reparser/checker. Fields widened this way (not optional in ast.json):
  `ArrowFunction.equals_greater_than_token` (the factory takes nil, as Go's does, and then creates the `=>` token),
  `FunctionLikeBase.parameters`, `ImportAttribute.name`, `TypeAliasDeclaration.type_`.
- Child list: `P<NodeList>` / `Option<P<NodeList>>`. Modifiers: `Option<P<ModifierList>>`.
- Raw lists (Go `[]*Node`, `[]string`): `&'db [P<Node>]`, `&'db [&'db str]`.
- Strings: `&'db str`. Kinds (e.g. `operator`, `token`, `keyword`, `phase_modifier`): `Kind`
  (`Kind::Unknown` for Go's zero value). Flags: `TokenFlags`. The checker encodes `SyntheticExpression.type_`
  as a `SyntheticTypeId` with a checker ID and slot.
- Go's bookkeeping fields use `OwnedCell<Option<P<T>>>`. The fields `symbol` and
  `local_symbol` point to a `Symbol`, `locals` to a `SymbolTable`, and `next_container` to
  a `Node`. The fields `flow_node`, `end_flow_node`, `return_flow_node` and
  `fallthrough_flow_node` point to a `FlowNode`.

**Cell fields.** The parser's reparser can update the following fields after construction.
Each uses `tsrs_core::OwnedCell` for synchronized reads and writes. See the threading
section of [PORTING.md](PORTING.md#threading).

`ModifiersBase.modifiers`; `FunctionLikeBase.{type_parameters, parameters, type_, full_signature}`;
`ClassLikeBase.{type_parameters, heritage_clauses}`; `VariableDeclaration.{type_, initializer}`;
`ParameterDeclaration.{type_, question_token}`; `PropertyDeclaration.{type_, initializer}`;
`PropertySignatureDeclaration.type_`; `PropertyAssignment.{type_, initializer}`;
`ShorthandPropertyAssignment.{type_, object_assignment_initializer}`; `ExportAssignment.{type_, expression}`;
`ReturnStatement.expression`; `ParenthesizedExpression.expression`; `BinaryExpression.{type_, right}`;
`TypeAliasDeclaration.{type_parameters, type_}`; `ImportClause.phase_modifier`;
`ExpressionWithTypeArguments.type_arguments`, `HeritageClause.types`; and `LiteralLikeNodeBase.token_flags`
(the checker's node builder flips `SingleQuote` on a cloned string literal).
`NodeList.nodes` is immutable. Where Go appends to an existing list in place (reparser.go `@implements`:
`implementsClause.AsHeritageClause().Types.Nodes = append(...)` and `class.HeritageClauses.Nodes = append(...)`),
the reparser builds a new list with the old list's `loc` and stores it in the owning Cell
(`heritage_clause.set_types(...)`, `class.heritage_clauses.set(...)`). A Go `*NodeList` is only ever held by its
owning node, so nothing else can observe the difference.

**Optional fields.** The generated constructors store individual optional fields
directly in the payload. Three payloads group fields that are seldom present into
a separate typed record. A call groups the `?.` token and type arguments, a
parameter groups `...` and the initializer, and a binding element groups `...`,
the property name and the initializer. The factory allocates a record only when
one of its fields is present and uses the same scratch setting as the node.
Use the regular getters, such as `call.question_dot_token()`. The generator
rejects mutable fields in these records.

**Getter methods — prefer these.** Every data struct (and every base struct) has one getter per Go
field it has, *including fields promoted from embedded bases* (Go-style: `decl.body()` works on
`FunctionDeclaration` although the field lives in `body_base`), returning the value with any `Cell`
unwrapped: `bin.left()`, `bin.right()`, `func.type_()`, `func.parameters()`, `func.symbol()`,
`class.members()`. Cell fields also get `set_<field>(value)` (`set_type`, `set_right`,
`set_flow_node`, `set_return_flow_node`, …). Use the getters for private fields. Public cell fields
provide `.get()` and `.set()`.

**Embedded bases.** Go bases that carry Rust data are embedded as fields named after the base in
snake_case: `declaration_base: DeclarationBase {symbol}`, `exportable_base: ExportableBase {local_symbol}`,
`modifiers_base: ModifiersBase {modifiers}`, `locals_container_base: LocalsContainerBase {locals, next_container}`,
`flow_node_base: FlowNodeBase {flow_node}`, `function_like_base: FunctionLikeBase {locals_container_base,
type_parameters, parameters, type_, full_signature}`, `body_base: BodyBase {asterisk_token, body, end_flow_node}`,
`class_like_base: ClassLikeBase {exportable_base, modifiers_base, locals_container_base, name,
type_parameters, heritage_clauses, members}`, `named_member_base: NamedMemberBase {modifiers_base, name,
postfix_token}`, `literal_like_node_base: LiteralLikeNodeBase {text, token_flags}`,
`template_literal_like_node_base: TemplateLiteralLikeNodeBase {literal_like_node_base, raw_text, template_flags}`,
`iteration_statement_base: IterationStatementBase {flow_node_base, statement}`,
`node_with_type_arguments_base: NodeWithTypeArgumentsBase {type_arguments}`,
`union_or_intersection_type_node_base: UnionOrIntersectionTypeNodeBase {types}`,
`jsdoc_tag_base: JSDocTagBase {tag_name, comment}`, `jsdoc_comment_base: JSDocCommentBase {text}`.
Bases without Rust data are transparent (their own bases are inlined into the node struct):
`NodeBase`, `StatementBase` (so statements embed `flow_node_base` directly), `ExpressionBase` and the
other expression bases, `TypeNodeBase`, `TypeSyntaxBase`, `JSDocTypeBase`, `CompositeBase`,
`FunctionLikeWithBodyBase` (nodes embed `function_like_base` and `body_base` directly),
`AccessorDeclarationBase`, `FunctionOrConstructorTypeNodeBase`, `TypeElementBase`, `ClassElementBase`,
`ObjectLiteralElementBase`, `LiteralExpressionBase`.

**Subtree facts** (`subtreefacts.rs`, Go `subtreefacts.go` + every `computeSubtreeFacts`/`propagateSubtreeFacts`):
`SubtreeFacts` bitflags with Go's names minus the `Subtree` prefix (`SubtreeContainsJsx` -> `SubtreeFacts::ContainsJsx`,
`SubtreeExclusionsFunction` -> `SubtreeFacts::ExclusionsFunction`, `SubtreeFactsComputed` -> `SubtreeFacts::Computed`),
`node.subtree_facts()` (Go `Node.SubtreeFacts()`), `contains_object_rest_or_spread(node)`. Go caches the facts of
composite nodes in `CompositeBase`; the port recomputes them (they are a pure function of the finished subtree),
except under `with_subtree_facts_cache`, a per-thread side table that emit turns on around the transformers (which ask
at every node they visit). Outside it, calling `subtree_facts()` on every node of a deep tree is quadratic. Besides the
transformers, they prune the JSX module-indicator walk (`parseoptions.rs`) and the JS parameter-decorator walk in the
compiler; both prune exactly like Go (the pruning is observable: e.g. a function without a body reports only `ContainsTypeScript`).

A `NodeList` takes 16 bytes with compressed pointers. Every list keeps its location and a packed
slice descriptor. An eager list borrows its elements. A deferred list stores a handle to the lazy
parser and binder state in the descriptor. A missing list uses the same alternative with no handle.
Read the location through the list. Calling `nodes()` forces a deferred list and returns an empty
slice for a missing list. Use `is_missing()` to distinguish missing lists from ordinary empty ones
and `lazy_record()` to find the deferred record even after parsing.
`ModifierList` holds a `P<NodeList>` and its `ModifierFlags`.

## SourceFile

`node.as_source_file()` borrows a `SourceFile` from the node. For a `P<SourceFile>`, use
`node.as_source_file_p()` or `file.as_p()`. The factory records both typed handles from the
same allocation before calling `on_create`. `file.as_node()` returns the original `P<Node>`.

Fields set by `new_source_file` are plain (`statements: P<NodeList>`, `end_of_file_token: P<Node>`,
private `text`, `parse_options`). The parser, binder and program use `OwnedCell` for
`language_variant`, `script_kind`, `is_declaration_file`, `imports`, `module_augmentations`,
`ambient_module_names`, `comment_directives`, `pragmas`, `referenced_files`,
`type_reference_directives`, `lib_reference_directives`, `check_js_directive`, `node_count`,
`text_count`, `identifier_count`, `reparsed_clones`, `common_js_module_indicator`,
`external_module_indicator`, `symbol_count`, `pattern_ambient_modules`, `global_exports`, the three
diagnostic lists and `bind_diagnostics`. Some slice fields use `OwnedCell<&'db [T]>` internally.
Access imports, diagnostics, references and comment directives through the file's borrowing accessors.
`set_diagnostics(&[P<Diagnostic>])` copies the slice into the arena. Other methods include
`text()`, `file_name() -> &str`, `path() -> &Path`, `parse_options() -> &SourceFileParseOptions`,
`ecma_line_map() -> &[u32]`, `get_position_map()`, `has_identifier(&str)`, `is_js()`,
`bind_once(impl FnOnce())`, `is_bound()`, `set_jsdoc_cache(map)`, `set_has_lazy_jsdoc(bool)`,
`symbol()`, `locals()`. Lazy JSDoc: the parser registers `set_parse_jsdoc_for_node(fn(&SourceFile, P<Node>) -> &'db [P<Node>])`.
The file owns its line and position maps. The parser publishes pragmas and comment directives
together through `set_source_comments`. Empty lists need no allocation. Read the optional
`CheckJsDirective` through `check_js_directive()`.

The loader publishes content-mapper metadata once through `set_content_mapper_info`.
`original_text()` and `span_map()` borrow from the file. The source text and mapper identity
can be shared between outputs. A span map owns its segments and indexes. Use `segments()`
to borrow them or `into_segments()` to reuse the buffer when the map has one owner.
Canonical and supplemental file links still depend on the source graph's lifetime.

`SourceFileParseOptions { file_name: String, path: Path, external_module_indicator_options }` (Clone).

## NodeFactory

Use `NodeFactory::fresh(db)` or `NodeFactory::new(db, hooks)`. Ordinary constructors take
`&self` and follow the Go parameter order.
`new_binary_expression(modifiers, left, type_node, operator_token, right) -> P<Node>`,
`new_token(kind)`, `new_modifier(kind)`, `new_identifier(text: &'db str)`,
`new_for_in_or_of_statement(kind, await_modifier, initializer, expression, statement)`,
`new_js_type_alias_declaration(...)` (one constructor per kind alias), `new_source_file(opts, text, statements, eof)`,
`new_node_list(Vec<P<Node>>) -> P<NodeList>` (also `new_node_list_from_slice(&[P<Node>])`, and
`new_node_list_from_static(&'db [P<Node>])` which keeps slice identity), `new_modifier_list(Vec<P<Node>>)`.
Rules: a parameter's type is the storage field's type (so e.g. `new_arrow_function(..., body: Option<P<Node>>)`
because `BodyBase.body` is nil-able); Go `Kind` params come first as in Go; `NodeFlags` params
(`new_variable_declaration_list(declarations, flags)`, `new_property_access_expression(expr, qdot, name, flags)`)
set `node.flags`; raw-list params are `&'db [T]` (use `alloc_slice(db, items)` or `alloc_vec(db, items)`); token-flag
params are masked like Go. Where Go constructs a node with nil for a non-nil-able field and assigns it right
after (reparser: `NewFunctionDeclaration(..., nil params, ...)`), pass a placeholder and set it.
`update_<struct>(node: P<Node>, …same params…)` exists for every node with children (needed by deep clone).
`node_count()`, `text_count()`, `deep_clone_node(Option<P<Node>>)`, `deep_clone_reparse*`.

For parsed nodes with a known final range and flags, `f.parsed(loc, flags)`
provides constructors that also install child links. Synthetic nodes and
transforms can keep using the ordinary constructors.

A `NodeFactory` value is a **handle**, like Go's `*ast.NodeFactory`: every method takes `&self`, and `clone()`
returns another handle to the same factory (hooks `NodeFactoryHooks { on_create, on_update, on_clone }` are
`Rc<dyn Fn>`, the counters are shared). So factory calls nest (`f.new_type_reference_node(f.new_identifier("T"), None)`)
and one factory can be shared by a visitor, the node builder and a printer emit context (Go passes the same pointer).
Node-builder helpers: `create_modifiers_from_modifier_flags(flags, |k| f.new_modifier(k))`,
`replace_modifiers(&f, node, modifiers)`, `has_inferred_type(node)`.

## Visitor (visitor.go)

`NodeVisitor` is an `Rc` handle to `NodeVisitorData { visit: Option<VisitFn>, factory: NodeFactory, hooks:
NodeVisitorHooks }` (fields reached through `Deref`), with
`VisitFn = Rc<dyn Fn(&mut NodeVisitor, P<Node>) -> Option<P<Node>>>` (the callback gets the visitor back,
so it may re-enter it). Hooks are `Rc<dyn Fn(Option<…>, &mut NodeVisitor) -> Option<…>>`. Exported Go
methods: `visit_node`, `visit_nodes` (NodeList), `visit_modifiers`, `visit_embedded_statement`,
`visit_slice`, `visit_each_child`, `visit_source_file`; `new_node_visitor(db, visit, Option<NodeFactory>, hooks)`.
The visitor owns a factory handle: to share an existing factory (Go passes the same pointer), pass `Some(f.clone())`.
`NodeVisitor` is `Clone` (it carries no state besides the callback, factory and hooks, so a copy behaves like Go's
shared pointer). As in Go (`requiredChild`), `visit_each_child` panics when visiting a non-nil required
(non-optional) child returns nil: `required_child` for children whose Rust field is not optional,
`required_nilable_child` for the required children Go leaves nil in some trees (`tools/gen-ast/nilable-fields.json`).

## Symbols

The symbol header contains the flags, an atomic ID and a private link. A link stores the
check flags and the key together, so a reader always sees a matching tag and key. An ordinary
allocation puts the name and declaration slice after the header. Its link points to the parent
or to the optional tables. A shared symbol has only a header and its link names the ordinary owner.

| Target | Ordinary symbol | Shared symbol |
| --- | ---: | ---: |
| Compressed 64-bit | 32 bytes | 16 bytes |
| Plain 64-bit | 40 bytes | 24 bytes |
| 32-bit | 40 bytes | 16 bytes |

The sizes above are for ordinary builds. The table excludes optional data,
string descriptors and backing storage.

Use `Symbol::new(db, flags, name)` or `Symbol::new_shared_data(db, source)`. The latter resolves nested
instances to the same ordinary owner. `shared_data_owner()` returns that owner on an instance.
Use `set_check_flags` for semantic bits. Both `set_declarations(db, items)` (copy) and
`set_declarations_static(db, items)` (share) preserve the value declaration when
the list changes. The owner stores a tag when
the first entry is the value declaration. The three high bits of the check flags word encode shared
data, first declaration and table storage. Updating semantic flags preserves these bits. Symbol
names are immutable. A `PackedStr<'db>` borrows the name for the life of the graph.
All mutation of the link and declaration storage goes through the symbol methods.

The insertion-ordered `SymbolTable` keeps two entries inline and searches linearly through 16
entries. Larger tables own a vector and a hash index. Each entry keeps a typed symbol handle
and a fingerprint. A name proxy preserves a key that differs from its symbol's name. Lookups
check the full key on a fingerprint hit. A snapshot copies live entries and rebuilds an oversized
index. The table uses `FrozenCell` to check exclusive writes and concurrent reads.
The binder uses `declare_if_absent` when it can initialize a first declaration in place.
The slot allocator runs under the table's write guard and must not reenter the table.
The guard ends before the binder processes conflicts or updates nodes.
A checker builds its own `LayoutMembers` with an exclusive borrow. The completed layout
exposes read access without a borrow counter.

Handle tables as `P<SymbolTable>`
(`SymbolTable: Default`, `SymbolTable::new(db)`, `with_capacity(db, n)`, `clone_table(db)` = Go `maps.Clone`),
methods `get(name)` (**on a `P<SymbolTable>` receiver `.get(name)` resolves to `P::get` — write
`table.lookup(name)`, identical semantics**), `set(db, name, symbol)`, `delete(name)`, `len()`, `is_empty()`, `has(name)`,
`for_each(FnMut(&'db str, P<Symbol>))`, `entries()`, `keys()`, `values()` (iteration returns a
snapshot so callers may mutate while iterating). A Go nil table is `None`. Insertion order.

A compressed map entry stores the symbol handle and 31 bits of the key hash alongside
the name-proxy flag. Growing the index can reuse the stored hash. Plain pointers keep a
length and hash fingerprint. Both layouts compare the text to confirm a match.

Internal symbol names: Go's prefix byte `0xFE` is invalid UTF-8, so the port uses `"\u{7f}"` (one byte,
not valid in identifiers). Constants keep Go names: `InternalSymbolNamePrefix`, `InternalSymbolNameCall`,
`InternalSymbolNameMissing`, … plus `InternalSymbolNamePrefixByte: u8 = 0x7f`. Translate Go
`name[0] == '\xFE'` to `name.as_bytes().first() == Some(&InternalSymbolNamePrefixByte)`; `name[1]` checks keep
working byte-for-byte. (Sort order differs from Go only against non-ASCII names.)

## Flow (flow.go)

Use `FlowNode::flags()` and `FlowNode::node()`. Call `antecedent()` for a single predecessor,
and `antecedents()` or `set_antecedents()` for a label's list. A `FlowList` holds a flow and the next list cell.
With compressed pointers, `FlowNode` has separate typed handles for the two links and occupies 16 bytes.
With plain 64-bit pointers, an enum distinguishes the link kinds and stores the source index alongside
the tag. Temporary branch labels collect distinct predecessors in the binder and materialize a graph
node only for a join. Loop and exception targets that need an identity retain their own nodes.

`new_flow_switch_clause_data(db, switch_statement, clause_start: usize, clause_end: usize) -> P<Node>` and
`new_flow_reduce_label_data(db, target, antecedents) -> P<Node>` create `Kind::Unknown` nodes;
`as_flow_switch_clause_data()`, `as_flow_reduce_label_data()`.

## Flags, kinds, ids

`Kind` (enum, `#[repr(i16)]`, `Kind::FIRST_KEYWORD`-style associated consts for range markers,
`Kind::from_i16`, `Kind::Count`), `NodeFlags`, `ModifierFlags`, `SymbolFlags`, `CheckFlags`,
`TokenFlags` (`u32`), `FunctionFlags` (+ `get_function_flags(Option<P<Node>>)`), `FlowFlags` are
bitflags/enums per PORTING.md (`XxxFlags::None` is the empty set). `NodeId(pub u64)`, `SymbolId(pub u64)`.
`get_resolution_mode_override(attributes: Option<P<Node>>, grammar_error_on_node) -> Option<ResolutionMode>` (Go's
`(*ImportAttributesNode).GetResolutionModeOverride`, also `ImportAttributes::get_resolution_mode_override`).
`AccessKind`, `CommentDirective{loc, kind}`, `CommentRange{text_range, kind, has_trailing_new_line}`,
`FileReference`, `Pragma`, `PragmaArgument`, `PatternAmbientModule`, `CheckJsDirective`,
`SourceFileMetaData` are plain structs as in Go (embedded `core.TextRange` becomes a `text_range` field
plus `pos()`/`end()`).

Language service token cache: `SourceFile::get_or_create_token(kind, pos, end, parent, flags)` (Go `GetOrCreateToken`,
keyed by `TokenCacheKey { parent, loc }` under a mutex; each call creates tokens with a fresh default factory).

Not ported: `SourceFileDataKey`. `Hash` is the `SourceFile.hash` field (the project parse cache key);
`GetNameTable` and `GetDeclarationMap` are `SourceFile::get_name_table` / `get_declaration_map` (language service).

## Diagnostics

`tsrs_diagnostics` (see its crate docs):

- `pub struct Message { code, category, key, text, … }` with getters `code() -> i32`, `category() -> Category`,
  `key()`, `text()`; one `pub static` per message with **exactly the Go identifier**:
  Go `diagnostics.Type_0_is_not_assignable_to_type_1` -> Rust `diagnostics::Type_0_is_not_assignable_to_type_1`
  (a `Message`; pass as `&diagnostics::Type_0_is_not_assignable_to_type_1`, type `&'static Message`).
- Message arguments (Go `args ...any`) are passed as `&[&dyn std::fmt::Display]`:
  Go `c.error(node, diagnostics.X, name, count)` -> `self.error(node, &diagnostics::X, &[&name, &count])`; no args -> `&[]`.
  They are formatted into the message text when the diagnostic is created.

`tsrs_ast::Diagnostic` mirrors Go `ast.Diagnostic` (file, loc, code, category, message text, message chain, related
information), handled as `P<Diagnostic>`; constructors as in `diagnostic.go`:
`new_diagnostic(db, file: Option<P<SourceFile>>, loc: impl Into<Option<TextRange>>, message: &MessageView<'_>, args: &[&dyn Display]) -> P<Diagnostic>`,
`new_diagnostic_chain(...)`, `add_related_info`, … with Go's names in snake_case.
Use a generated `&Message` for a catalog entry. Runtime text belongs to the diagnostic.
`new_diagnostic_from_serialized` accepts a borrowed key or a `SerializedMessage` with
the source and localized text. The diagnostic retains its own copy. Read the result
through `message()`, `message_key()`, `message_text()` and `source()`.
