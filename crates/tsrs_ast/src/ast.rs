use std::cell::Cell;
use std::collections::hash_map::Entry;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::sync::{Arc, Once, OnceLock, RwLock};

use rustc_hash::FxHashMap;
use tsrs_core::collections::Set;
use tsrs_core::tspath::Path;
use tsrs_core::{
    LanguageVariant, OwnedCell, P, ResolutionMode, ScriptKind, TextPos, TextRange, Tristate,
    alloc_slice, alloc_str, alloc_vec, compute_ecma_line_starts, undefined_text_range,
};
use tsrs_diagnostics as diagnostics;
use tsrs_spanmap::SpanMap;

use crate::*;

// parseJSDocForNode is the package-level function for lazily parsing JSDoc.
// It is set by the parser crate via set_parse_jsdoc_for_node.
pub type ParseJSDocForNodeFn =
    for<'db> fn(&SourceFile<'db>, P<'db, Node<'db>>) -> &'db [P<'db, Node<'db>>];

static PARSE_JSDOC_FOR_NODE: OnceLock<ParseJSDocForNodeFn> = OnceLock::new();

// SetParseJSDocForNode registers the lazy JSDoc parse function. Called once by the parser crate.
pub fn set_parse_jsdoc_for_node(f: ParseJSDocForNodeFn) {
    let _ = PARSE_JSDOC_FOR_NODE.set(f);
}

// Visitor
//
// Go `type Visitor func(*Node) bool`; Rust visitors are `&mut dyn FnMut(P<Node>) -> bool`.

#[inline]
pub(crate) fn visit<'db, V: FnMut(P<'db, Node<'db>>) -> bool + ?Sized>(
    v: &mut V,
    node: Option<P<'db, Node<'db>>>,
) -> bool {
    match node {
        Some(node) => v(node),
        None => false,
    }
}

#[inline]
pub(crate) fn visit_nodes<'db, V: FnMut(P<'db, Node<'db>>) -> bool + ?Sized>(
    v: &mut V,
    nodes: &[P<'db, Node<'db>>],
) -> bool {
    nodes.iter().any(|&node| v(node))
}

#[inline]
pub(crate) fn visit_node_list<'db, V: FnMut(P<'db, Node<'db>>) -> bool + ?Sized>(
    v: &mut V,
    node_list: Option<P<'db, NodeList<'db>>>,
) -> bool {
    match node_list {
        Some(list) => visit_nodes(v, list.nodes()),
        None => false,
    }
}

#[inline]
pub(crate) fn visit_modifiers<'db, V: FnMut(P<'db, Node<'db>>) -> bool + ?Sized>(
    v: &mut V,
    modifiers: Option<P<'db, ModifierList<'db>>>,
) -> bool {
    match modifiers {
        Some(list) => visit_nodes(v, list.list.nodes()),
        None => false,
    }
}

/// Go `core.Same` on slices: identity of the backing array and length.
#[inline]
pub(crate) fn same_slice<T>(a: &[T], b: &[T]) -> bool {
    a.len() == b.len() && std::ptr::eq(a.as_ptr(), b.as_ptr())
}

// NodeFactory

pub type NodeHook<'db> = Rc<dyn Fn(P<'db, Node<'db>>) + 'db>;
pub type NodeUpdateHook<'db> = Rc<dyn Fn(P<'db, Node<'db>>, P<'db, Node<'db>>) + 'db>;

#[derive(Default, Clone)]
pub struct NodeFactoryHooks<'db> {
    pub on_create: Option<NodeHook<'db>>, // Hooks the creation of a node.
    pub on_update: Option<NodeUpdateHook<'db>>, // Hooks the updating of a node.
    pub on_clone: Option<NodeUpdateHook<'db>>, // Hooks the cloning of a node.
}

/// Go `*ast.NodeFactory`.
///
/// A handle: every method takes `&self`, and `clone()` yields another handle to the same factory (shared
/// hooks and counters), like copying the Go pointer. So `f.new_x(f.new_y())` works and a factory can be
/// shared by a visitor, the node builder and an emit context.
#[derive(Clone)]
pub struct NodeFactory<'db> {
    pub db: crate::Db<'db>,
    local: &'db tsrs_core::arena::RecordArena,
    pub(crate) hooks: NodeFactoryHooks<'db>,
    node_count: Rc<Cell<usize>>,
    pub(crate) text_count: Rc<Cell<usize>>,
}

/// Location and parser context for one node. Generated constructors
/// supply the concrete payload and install its immediate child links.
pub struct ParsedNodeFactory<'a, 'db> {
    pub(crate) factory: &'a NodeFactory<'db>,
    pub(crate) loc: TextRange,
    pub(crate) flags: NodeFlags,
}

impl<'db> NodeFactory<'db> {
    #[inline]
    pub fn parsed(&self, loc: TextRange, flags: NodeFlags) -> ParsedNodeFactory<'_, 'db> {
        ParsedNodeFactory { factory: self, loc, flags }
    }

    pub fn fresh(db: crate::Db<'db>) -> Self {
        new_node_factory(db, NodeFactoryHooks::default())
    }
}

pub fn new_node_factory<'db>(db: crate::Db<'db>, hooks: NodeFactoryHooks<'db>) -> NodeFactory<'db> {
    NodeFactory {
        db,
        local: db.local(),
        hooks,
        node_count: Rc::default(),
        text_count: Rc::default(),
    }
}

fn node_fields(loc: TextRange, flags: NodeFlags) -> NodeFields {
    NodeFields { flags: OwnedCell::new(flags), loc: OwnedCell::new(encode_range(loc)) }
}

/// Creates a node that no factory makes (flow data), whose data struct is `data`.
pub(crate) fn new_node<'db, T: NodePayload<'db>>(
    db: crate::Db<'db>,
    kind: Kind,
    data: T,
) -> P<'db, Node<'db>> {
    data.allocate(db, db.local(), kind, 0, node_fields(undefined_text_range(), NodeFlags::None)).0
}

impl<'db> NodeFactory<'db> {
    pub fn new(db: crate::Db<'db>, hooks: NodeFactoryHooks<'db>) -> NodeFactory<'db> {
        new_node_factory(db, hooks)
    }

    /// Publish the initialized node to the factory's hook.
    #[inline]
    fn created(&self, node: P<'db, Node<'db>>) -> P<'db, Node<'db>> {
        self.node_count.set(self.node_count.get() + 1);
        if let Some(on_create) = &self.hooks.on_create {
            on_create(node);
        }
        node
    }

    /// Creates a node whose data struct is `data` (Go: the data struct embeds `NodeBase`, one allocation).
    #[inline]
    pub(crate) fn new_node<T: NodePayload<'db>>(&self, kind: Kind, data: T) -> P<'db, Node<'db>> {
        self.new_node_at(kind, data, 0, undefined_text_range(), NodeFlags::None).0
    }

    #[inline]
    pub(crate) fn new_node_at<T: NodePayload<'db>>(
        &self,
        kind: Kind,
        data: T,
        tag: u8,
        loc: TextRange,
        flags: NodeFlags,
    ) -> (P<'db, Node<'db>>, &'db T) {
        let fields = node_fields(loc, flags);
        let wide = fields.loc.get() == WIDE;
        let (node, payload) = data.allocate(self.db, self.local, kind, tag << 1, fields);
        if wide {
            node.set_long_location(self.db, loc);
        }
        (self.created(node), payload)
    }

    /// Initialize both the source range and the identifier's storage tag before
    /// any creation hook can read the name.
    #[inline]
    pub(crate) fn new_identifier_node(
        &self,
        data: Identifier<'db>,
        tag: u8,
        loc: TextRange,
        flags: NodeFlags,
    ) -> P<'db, Node<'db>> {
        self.new_node_at(Kind::Identifier, data, tag, loc, flags).0
    }

    pub fn node_count(&self) -> usize {
        self.node_count.get()
    }

    pub fn text_count(&self) -> usize {
        self.text_count.get()
    }

    /// Copy text into the same graph as the node.
    #[inline]
    pub fn alloc_text(&self, s: &str) -> &'db str {
        self.local.alloc_str(s)
    }

    #[inline]
    fn alloc_nodes_vec(&self, nodes: Vec<P<'db, Node<'db>>>) -> &'db [P<'db, Node<'db>>] {
        self.local.alloc_vec_dropless(nodes)
    }

    #[inline]
    fn alloc_nodes_slice(&self, nodes: &[P<'db, Node<'db>>]) -> &'db [P<'db, Node<'db>>] {
        self.local.alloc_slice(nodes)
    }
}

pub(crate) fn update_node<'db>(
    updated: P<'db, Node<'db>>,
    original: P<'db, Node<'db>>,
    factory: &NodeFactory<'db>,
) -> P<'db, Node<'db>> {
    if updated != original {
        updated.flags.set(original.flags.get());
        updated.write_location(factory.db, original.loc());
        if let Some(on_update) = &factory.hooks.on_update {
            on_update(updated, original);
        }
    }
    updated
}

pub(crate) fn clone_node<'db>(
    updated: P<'db, Node<'db>>,
    original: P<'db, Node<'db>>,
    factory: &NodeFactory<'db>,
) -> P<'db, Node<'db>> {
    update_node(updated, original, factory);
    if updated != original
        && let Some(on_clone) = &factory.hooks.on_clone
    {
        on_clone(updated, original);
    }
    updated
}

// NodeList

// The source range stays inline for present, missing and lazy lists.
pub struct NodeList<'db> {
    nodes: tsrs_core::ptr::PointerList<'db, Node<'db>, crate::lazylist::LazyNodeList<'db>>,
    location: NodeListLocation,
}

// TextRange is two four-byte positions. An atomic cell must see an eight-byte
// aligned value to read and write the whole range without a fallback lock.
// Keep that alignment local to shared locations in the AST.
#[derive(Clone, Copy, Debug, Default)]
#[repr(align(8))]
struct AlignedRange(TextRange);
tsrs_core::shared_scalar!(AlignedRange, crate::Kind);
tsrs_core::shared_flags!(crate::NodeFlags, crate::TokenFlags, crate::SymbolFlags, crate::FlowFlags);

#[derive(Debug, Default)]
pub struct LocationCell(OwnedCell<AlignedRange>);

impl LocationCell {
    #[inline]
    fn new(loc: TextRange) -> Self {
        Self(OwnedCell::new(AlignedRange(loc)))
    }

    #[inline]
    pub fn get(&self) -> TextRange {
        self.0.get().0
    }

    #[inline]
    pub fn set(&self, loc: TextRange) {
        self.0.set(AlignedRange(loc));
    }
}

/// Location of a node list, including lists missing during error recovery.
pub struct NodeListLocation {
    pub loc: LocationCell,
}

impl std::ops::Deref for NodeList<'_> {
    type Target = NodeListLocation;

    #[inline]
    fn deref(&self) -> &NodeListLocation {
        &self.location
    }
}

const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(std::mem::size_of::<NodeList>() == 16);
};

impl<'db> NodeFactory<'db> {
    pub fn new_node_list(&self, nodes: Vec<P<'db, Node<'db>>>) -> P<'db, NodeList<'db>> {
        self.new_node_list_from_static(self.alloc_nodes_vec(nodes))
    }

    pub fn new_node_list_from_slice(&self, nodes: &[P<'db, Node<'db>>]) -> P<'db, NodeList<'db>> {
        self.new_node_list_at(undefined_text_range(), nodes)
    }

    pub fn new_node_list_at(
        &self,
        loc: TextRange,
        nodes: &[P<'db, Node<'db>>],
    ) -> P<'db, NodeList<'db>> {
        crate::store_local(
            self.db,
            self.local,
            NodeList::new(self.db, loc, self.alloc_nodes_slice(nodes)),
        )
    }

    /// Store the existing slice without copying it.
    pub fn new_node_list_from_static(
        &self,
        nodes: &'db [P<'db, Node<'db>>],
    ) -> P<'db, NodeList<'db>> {
        crate::store_local(
            self.db,
            self.local,
            NodeList::new(self.db, undefined_text_range(), nodes),
        )
    }

    /// A member list parsed on first use (`lazylist`).
    pub fn new_lazy_node_list(
        &self,
        loc: TextRange,
        record: P<'db, crate::lazylist::LazyNodeList<'db>>,
    ) -> P<'db, NodeList<'db>> {
        self.indirect_node_list(loc, Some(record))
    }

    /// A syntactically required list omitted from the source.
    pub fn new_missing_node_list(&self, loc: TextRange) -> P<'db, NodeList<'db>> {
        self.indirect_node_list(loc, None)
    }

    fn indirect_node_list(
        &self,
        loc: TextRange,
        record: Option<P<'db, crate::lazylist::LazyNodeList<'db>>>,
    ) -> P<'db, NodeList<'db>> {
        let location = NodeListLocation { loc: LocationCell::new(loc) };
        let nodes = tsrs_core::ptr::PointerList::deferred(record);
        crate::store_local(self.db, self.local, NodeList { nodes, location })
    }
}

impl<'db> NodeList<'db> {
    /// A list value (callers allocate it with `P::new`); `nodes()` returns `nodes` (same slice).
    #[inline]
    pub fn new(
        db: crate::Db<'db>,
        loc: TextRange,
        nodes: &'db [P<'db, Node<'db>>],
    ) -> NodeList<'db> {
        let location = NodeListLocation { loc: LocationCell::new(loc) };
        NodeList { nodes: tsrs_core::ptr::PointerList::new(db, nodes), location }
    }
    #[inline]
    pub fn nodes(&self) -> &'db [P<'db, Node<'db>>] {
        match self.nodes.get() {
            Ok(nodes) => nodes,
            Err(Some(record)) => record.force_nodes(),
            Err(None) => &[],
        }
    }

    /// The record of a list made by `new_lazy_node_list`, even after forcing.
    #[inline]
    pub fn lazy_record(&self) -> Option<P<'db, crate::lazylist::LazyNodeList<'db>>> {
        self.nodes.get().err().flatten()
    }
    #[inline]
    pub fn loc(&self) -> TextRange {
        self.loc.get()
    }
    #[inline]
    pub fn pos(&self) -> TextPos {
        self.loc.get().pos()
    }
    #[inline]
    pub fn end(&self) -> TextPos {
        self.loc.get().end()
    }

    pub fn has_trailing_comma(&self) -> bool {
        let Some(last) = self.nodes().last() else {
            return false;
        };
        last.has_trailing_comma_marker() || last.end() < self.end()
    }

    /// Empty lists written in the source are present, even at a zero-width location.
    pub fn is_missing(&self) -> bool {
        matches!(self.nodes.get(), Err(None))
    }

    pub fn clone_list(&self, f: &NodeFactory<'db>) -> P<'db, NodeList<'db>> {
        if self.is_missing() {
            return f.new_missing_node_list(self.loc());
        }
        crate::store_local(f.db, f.local, NodeList::new(f.db, self.loc.get(), self.nodes()))
    }
}

// ModifierList

pub struct ModifierList<'db> {
    pub list: P<'db, NodeList<'db>>,
    pub modifier_flags: ModifierFlags,
}

impl<'db> NodeFactory<'db> {
    pub fn new_modifier_list(&self, nodes: Vec<P<'db, Node<'db>>>) -> P<'db, ModifierList<'db>> {
        self.new_modifier_list_from_static(undefined_text_range(), self.alloc_nodes_vec(nodes))
    }

    pub fn new_modifier_list_from_slice(
        &self,
        nodes: &[P<'db, Node<'db>>],
    ) -> P<'db, ModifierList<'db>> {
        self.new_modifier_list_at(undefined_text_range(), nodes)
    }

    pub fn new_modifier_list_at(
        &self,
        loc: TextRange,
        nodes: &[P<'db, Node<'db>>],
    ) -> P<'db, ModifierList<'db>> {
        self.new_modifier_list_from_static(loc, self.alloc_nodes_slice(nodes))
    }

    fn new_modifier_list_from_static(
        &self,
        loc: TextRange,
        nodes: &'db [P<'db, Node<'db>>],
    ) -> P<'db, ModifierList<'db>> {
        self.local.alloc_dropless(ModifierList {
            list: crate::store_local(self.db, self.local, NodeList::new(self.db, loc, nodes)),
            modifier_flags: modifiers_to_flags(nodes),
        })
    }
}

impl<'db> ModifierList<'db> {
    #[inline]
    pub fn nodes(&self) -> &'db [P<'db, Node<'db>>] {
        self.list.nodes()
    }
    #[inline]
    pub fn loc(&self) -> TextRange {
        self.list.loc.get()
    }
    #[inline]
    pub fn pos(&self) -> TextPos {
        self.list.pos()
    }
    #[inline]
    pub fn end(&self) -> TextPos {
        self.list.end()
    }
    #[inline]
    pub(crate) fn has_trailing_comma(&self) -> bool {
        self.list.has_trailing_comma()
    }

    pub fn clone_list(&self, f: &NodeFactory<'db>) -> P<'db, ModifierList<'db>> {
        f.local.alloc_dropless(ModifierList {
            list: crate::store_local(
                f.db,
                f.local,
                NodeList::new(f.db, self.list.loc.get(), self.list.nodes()),
            ),
            modifier_flags: self.modifier_flags,
        })
    }
}

// The symbol is the only field common to these declarations. When the
// parser supplies optional syntax, keep the symbol beside it so that
// rebinding leaves the original syntax available to every reader.
type DeclarationEntry<'db> = tsrs_core::ptr::PointerPair<'db, Symbol<'db>, DeclarationExtras<'db>>;

#[derive(Default)]
pub struct DeclarationSymbol<'db>(OwnedCell<DeclarationEntry<'db>>);

#[doc(hidden)]
pub struct DeclarationExtras<'db> {
    fields: RareDeclaration<'db>,
    symbol: OwnedCell<Option<P<'db, Symbol<'db>>>>,
}

impl<'db> DeclarationSymbol<'db> {
    #[inline]
    pub(crate) fn with_syntax(db: crate::Db<'db>, fields: RareDeclaration<'db>) -> Self {
        let extra = crate::store(db, DeclarationExtras { fields, symbol: OwnedCell::default() });
        Self(OwnedCell::new(DeclarationEntry::Indirect(extra)))
    }

    #[inline]
    pub(crate) fn syntax(&self) -> Option<&'db RareDeclaration<'db>> {
        match self.0.get() {
            DeclarationEntry::Direct(_) => None,
            DeclarationEntry::Indirect(extra) => Some(&extra.into_ref().fields),
        }
    }

    #[inline]
    pub fn get(&self) -> Option<P<'db, Symbol<'db>>> {
        match self.0.get() {
            DeclarationEntry::Direct(symbol) => symbol,
            DeclarationEntry::Indirect(extra) => extra.symbol.get(),
        }
    }

    #[inline]
    pub fn set(&self, symbol: Option<P<'db, Symbol<'db>>>) {
        match self.0.get() {
            DeclarationEntry::Direct(_) => self.0.set(DeclarationEntry::Direct(symbol)),
            DeclarationEntry::Indirect(extra) => extra.symbol.set(symbol),
        }
    }
}

// Named members usually have only a name. The optional question or
// exclamation token is immutable too. Reparsed modifiers and types
// remain independent cells.
pub(crate) struct MemberName<'db>(tsrs_core::ptr::FixedLink<'db, Node<'db>, PostfixName<'db>>);

struct PostfixName<'db> {
    name: P<'db, Node<'db>>,
    token: P<'db, Node<'db>>,
}
type NameChoice<'db> = tsrs_core::ptr::PointerPair<'db, Node<'db>, PostfixName<'db>>;

impl<'db> MemberName<'db> {
    #[inline]
    pub(crate) fn new(
        db: crate::Db<'db>,
        name: P<'db, Node<'db>>,
        postfix: Option<P<'db, Node<'db>>>,
    ) -> Self {
        let choice = if let Some(token) = postfix {
            NameChoice::Indirect(P::new(db, PostfixName { name, token }))
        } else {
            NameChoice::Direct(Some(name))
        };
        Self(tsrs_core::ptr::FixedLink::new(choice))
    }
    #[inline]
    pub(crate) fn name(&self) -> P<'db, Node<'db>> {
        match self.0.get() {
            NameChoice::Direct(name) => name.unwrap(),
            NameChoice::Indirect(pair) => pair.name,
        }
    }
    #[inline]
    pub(crate) fn postfix_token(&self) -> Option<P<'db, Node<'db>>> {
        match self.0.get() {
            NameChoice::Direct(_) => None,
            NameChoice::Indirect(pair) => Some(pair.token),
        }
    }
}

// A plain type reference fits in the node's payload word. Only a
// reference with type arguments needs a second record. Preserve an
// explicit empty list as well as its source range and identity.
pub struct TypeReferenceNode<'db>(
    tsrs_core::ptr::FixedLink<'db, Node<'db>, ReferenceWithArguments<'db>>,
);

struct ReferenceWithArguments<'db> {
    name: P<'db, Node<'db>>,
    arguments: P<'db, NodeList<'db>>,
}

type TypeNameLink<'db> = tsrs_core::ptr::PointerPair<'db, Node<'db>, ReferenceWithArguments<'db>>;

impl<'db> TypeReferenceNode<'db> {
    #[inline]
    pub(crate) fn new(
        db: crate::Db<'db>,
        name: P<'db, Node<'db>>,
        arguments: Option<P<'db, NodeList<'db>>>,
    ) -> Self {
        let link = match arguments {
            None => TypeNameLink::Direct(Some(name)),
            Some(arguments) => {
                TypeNameLink::Indirect(P::new(db, ReferenceWithArguments { name, arguments }))
            }
        };
        Self(tsrs_core::ptr::FixedLink::new(link))
    }
    #[inline]
    pub fn type_name(&self) -> P<'db, Node<'db>> {
        match self.0.get() {
            TypeNameLink::Direct(name) => name.unwrap(),
            TypeNameLink::Indirect(data) => data.name,
        }
    }
    #[inline]
    pub fn type_arguments(&self) -> Option<P<'db, NodeList<'db>>> {
        match self.0.get() {
            TypeNameLink::Direct(_) => None,
            TypeNameLink::Indirect(data) => Some(data.arguments),
        }
    }
}

// AST Node
/// A synthetic argument type belongs to one checker. Forks can read the
/// prefix inherited from their seed, but cannot exchange newly created IDs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SyntheticTypeId {
    pub checker: u32,
    pub slot: u32,
}

/// Go `ast.Node`.
///
/// The header holds the parent and either the payload itself or a typed
/// link to the payload in the same allocation. The enum identifies the
/// variant for both layouts. Empty payloads take no space after the header.
///
/// The high bit of the 32-bit ID distinguishes ordinary IDs from a
/// checker's reserved block. See `get_node_id`.
#[repr(C, align(8))]
pub struct Node<'db> {
    slots: NodeLinks<'db>,
    parent: OwnedCell<ParentSlot<'db>>,
    fields: NodeFields,
}

#[doc(hidden)]
pub struct NodeFields {
    pub flags: OwnedCell<NodeFlags>,
    loc: OwnedCell<u32>,
}

const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    {
        assert!(
            std::mem::size_of::<Node>() == if cfg!(target_pointer_width = "64") { 32 } else { 24 }
        );
        // Node allocations must stay off the region's destructor list.
        assert!(!std::mem::needs_drop::<Node>());
        assert!(!std::mem::needs_drop::<NodeList>());
    };
};

// Short spans use a source offset and length. Long or unusual spans
// keep both original positions beside the parent. Synthetic nodes
// need no extra allocation.
const WIDE: u32 = u32::MAX;
const SYNTHETIC: u32 = u32::MAX - 1;
const OFFSET_BITS: u32 = 21;
const OFFSET_MASK: u32 = (1 << OFFSET_BITS) - 1;

#[inline]
fn encode_range(loc: TextRange) -> u32 {
    if let (Some(pos), Some(end)) = (loc.source_pos(), loc.source_end()) {
        let len = end.wrapping_sub(pos);
        if pos <= OFFSET_MASK && len < (u32::MAX >> OFFSET_BITS) {
            return pos | (len << OFFSET_BITS);
        }
    } else if loc == TextRange::synthetic() {
        return SYNTHETIC;
    }
    WIDE
}

type ParentSlot<'db> = tsrs_core::ptr::PointerPair<'db, Node<'db>, LongRange<'db>>;
#[doc(hidden)]
pub struct LongRange<'db> {
    parent: OwnedCell<Option<P<'db, Node<'db>>>>,
    loc: LocationCell,
}
impl Node<'_> {
    #[inline]
    fn markers(&self) -> u8 {
        self.slots.info().0.get()
    }
    #[inline]
    fn mark(&self, mask: u8) {
        let markers = self.slots.info().0;
        markers.set(markers.get() | mask);
    }
}

pub type NodeAlloc<'db, T> = tsrs_core::ptr::record::Joined<Node<'db>, T>;
// Joined installs the header after the payload reaches its final address.
const _: () = assert!(size_of::<Option<Node>>() == size_of::<Node>());

impl std::ops::Deref for Node<'_> {
    type Target = NodeFields;
    #[inline]
    fn deref(&self) -> &NodeFields {
        &self.fields
    }
}

impl<'db> Node<'db> {
    #[inline]
    pub(crate) fn from_parts(fields: NodeFields, slots: NodeLinks<'db>) -> Self {
        Self { slots, parent: OwnedCell::default(), fields }
    }
    #[inline]
    pub(crate) fn payload<T: NodePayload<'db>>(&self) -> &T {
        self.try_payload().expect("wrong node variant")
    }
    #[inline]
    pub(crate) fn try_payload<T: NodePayload<'db>>(&self) -> Option<&T> {
        T::project(self)
    }
}

// Node accessors. Accessors that dispatch over the node data (name(), modifiers(), *_data(), as_*(),
// for_each_child(), ...) are generated in generated.rs.

impl<'db> Node<'db> {
    #[inline]
    pub fn kind(&self) -> Kind {
        self.slots.info().1
    }

    /// Which data variant this header stores or references.
    #[inline]
    pub fn data_tag(&self) -> NodeDataTag {
        self.slots.variant()
    }

    #[inline]
    pub(crate) fn id_word(&self) -> &AtomicU32 {
        self.slots.info().2
    }
    #[inline]
    pub fn pos(&self) -> TextPos {
        self.loc().pos()
    }
    #[inline]
    pub fn end(&self) -> TextPos {
        self.loc().end()
    }
    #[inline]
    pub fn loc(&self) -> TextRange {
        let bits = self.loc.get();
        if bits >= SYNTHETIC {
            return self.extended_location(bits);
        }
        let pos = bits & OFFSET_MASK;
        TextRange::new(pos, pos + (bits >> OFFSET_BITS))
    }
    #[cold]
    fn extended_location(&self, bits: u32) -> TextRange {
        if bits == SYNTHETIC {
            return TextRange::synthetic();
        }
        self.long_location()
    }
    #[cold]
    fn long_location(&self) -> TextRange {
        // Acquire pairs with publishing WIDE after installing the long range.
        std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
        let ParentSlot::Indirect(ext) = self.parent.get() else {
            unreachable!("long range without its parent slot")
        };
        ext.loc.get()
    }
    #[cold]
    fn set_long_location(&self, db: crate::Db<'db>, loc: TextRange) {
        let slot = &self.parent;
        match slot.get() {
            ParentSlot::Direct(parent) => {
                let ext = crate::store(
                    db,
                    LongRange { parent: OwnedCell::new(parent), loc: LocationCell::new(loc) },
                );
                slot.set(ParentSlot::Indirect(ext));
            }
            ParentSlot::Indirect(ext) => ext.loc.set(loc),
        }
    }
    #[inline]
    fn write_location(&self, db: crate::Db<'db>, loc: TextRange) {
        let bits = encode_range(loc);
        if bits == WIDE {
            self.set_long_location(db, loc);
            // Release the fully initialized parent slot before publishing WIDE.
            std::sync::atomic::fence(std::sync::atomic::Ordering::Release);
        }
        self.loc.set(bits);
    }
    #[inline]
    pub(crate) fn identifier_text_tag(&self) -> u8 {
        debug_assert_eq!(self.data_tag(), NodeDataTag::Identifier);
        self.markers() >> 1
    }
    #[inline]
    pub fn set_loc(&self, db: crate::Db<'db>, loc: TextRange) {
        match &self.slots {
            NodeLinks::Identifier(..) if loc.end() != self.end() => {
                crate::identifier::check_source_identifier_loc(self, loc);
            }
            NodeLinks::StringLiteral(_, _, _, link) if loc.end() != self.end() => {
                self.resolve_string_literal(link);
                // Publish the stored value before changing the source end.
                std::sync::atomic::fence(Ordering::Release);
            }
            NodeLinks::NumericLiteral(_, _, _, link) if loc.end() != self.end() => {
                self.resolve_numeric_literal(link);
                // Publish the stored value before changing the source end.
                std::sync::atomic::fence(Ordering::Release);
            }
            _ => {}
        }
        self.write_location(db, loc);
    }
    #[inline]
    pub fn flags(&self) -> NodeFlags {
        self.flags.get()
    }
    #[inline]
    pub fn set_flags(&self, flags: NodeFlags) {
        self.flags.set(flags);
    }
    #[inline]
    pub fn parent(&self) -> Option<P<'db, Node<'db>>> {
        match self.parent.get() {
            ParentSlot::Direct(p) => p,
            ParentSlot::Indirect(ext) => ext.parent.get(),
        }
    }
    #[inline]
    pub fn set_parent(&self, parent: Option<P<'db, Node<'db>>>) {
        match self.parent.get() {
            ParentSlot::Direct(_) => self.parent.set(ParentSlot::Direct(parent)),
            ParentSlot::Indirect(ext) => ext.parent.set(parent),
        }
    }

    #[inline]
    pub fn has_trailing_comma_marker(&self) -> bool {
        self.markers() & 1 != 0
    }

    #[inline]
    pub fn mark_trailing_comma(&self) {
        self.mark(1);
    }

    /// Go `IterChildren`: the children in `for_each_child` order.
    pub fn iter_children(&self) -> Vec<P<'db, Node<'db>>> {
        let mut children = Vec::new();
        self.for_each_child(&mut |child| {
            children.push(child);
            false
        });
        children
    }

    pub fn parameter_list(&self) -> Option<P<'db, NodeList<'db>>> {
        self.function_like_data().unwrap().parameters.get()
    }

    pub fn parameters(&self) -> &'db [P<'db, Node<'db>>] {
        match self.parameter_list() {
            Some(list) => list.nodes(),
            None => &[],
        }
    }

    pub fn kind_string(&self) -> String {
        format!("{:?}", self.kind())
    }

    pub fn decorators(&self) -> Vec<P<'db, Node<'db>>> {
        match self.modifiers() {
            None => Vec::new(),
            Some(modifiers) => {
                modifiers.nodes().iter().copied().filter(|&m| is_decorator(m)).collect()
            }
        }
    }

    /// Go `AsMutable()`: in Rust the mutators live on `Node` directly.
    #[inline]
    pub fn as_mutable(&self) -> &Node<'db> {
        self
    }

    pub fn set_modifiers(&self, modifiers: Option<P<'db, ModifierList<'db>>>) {
        self.set_modifiers_data(modifiers);
    }

    pub fn symbol(&self) -> Option<P<'db, Symbol<'db>>> {
        match self.declaration_data() {
            Some(data) => data.symbol.get(),
            None => None,
        }
    }

    pub fn local_symbol(&self) -> Option<P<'db, Symbol<'db>>> {
        match self.exportable_data() {
            Some(data) => data.local_symbol.get(),
            None => None,
        }
    }

    pub fn locals(&self) -> Option<P<'db, SymbolTable<'db>>> {
        match self.locals_container_data() {
            Some(data) => data.locals.get(),
            None => None,
        }
    }

    /// Go `node.FlowNodeData() != nil`.
    #[inline]
    pub fn has_flow_node_data(&self) -> bool {
        self.data_tag() == NodeDataTag::Identifier || self.flow_node_base().is_some()
    }

    /// Go `node.FlowNodeData().FlowNode` (nil when the node has no flow node data).
    #[inline]
    pub fn flow_node(&self) -> Option<P<'db, FlowNode<'db>>> {
        if let Some(identifier) = self.try_identifier() {
            return identifier.flow_node();
        }
        match self.flow_node_base() {
            Some(data) => data.flow_node.get(),
            None => None,
        }
    }

    /// Go `node.FlowNodeData().FlowNode = flow`; panics when the node has no flow node data (Go: nil dereference).
    #[inline]
    pub fn set_flow_node(&self, flow: Option<P<'db, FlowNode<'db>>>) {
        if let Some(identifier) = self.try_identifier() {
            return identifier.set_flow_node(flow);
        }
        self.flow_node_base().expect("node has no flow node data").flow_node.set(flow);
    }

    pub fn body(&self) -> Option<P<'db, Node<'db>>> {
        match self.body_data() {
            Some(data) => data.body,
            None => None,
        }
    }

    /// Go `Text()`. Joined texts (`JsxNamespacedName`, `JSDoc` text) are allocated in the arena. Identifiers
    /// (most calls) inline; the other kinds out of line.
    #[inline]
    pub fn text(&self) -> &'db str {
        if let Some(identifier) = self.try_identifier() {
            return identifier.text();
        }
        self.text_of_non_identifier()
    }

    #[inline(never)]
    fn text_of_non_identifier(&self) -> &'db str {
        match self.kind() {
            Kind::Identifier => self.as_identifier().text(),
            Kind::PrivateIdentifier => self.as_private_identifier().text(),
            Kind::StringLiteral | Kind::NumericLiteral => self.literal_text(),
            Kind::BigIntLiteral => self.as_big_int_literal().text(),
            Kind::MetaProperty => self.as_meta_property().name.text(),
            Kind::NoSubstitutionTemplateLiteral => {
                self.as_no_substitution_template_literal().text()
            }
            Kind::TemplateHead => self.as_template_head().text(),
            Kind::TemplateMiddle => self.as_template_middle().text(),
            Kind::TemplateTail => self.as_template_tail().text(),
            Kind::JsxNamespacedName => {
                let n = self.as_jsx_namespaced_name();
                alloc_str(n.db, &format!("{}:{}", n.namespace.text(), n.name.text()))
            }
            Kind::RegularExpressionLiteral => self.as_regular_expression_literal().text(),
            Kind::JSDocText => {
                let node = self.as_jsdoc_text();
                join_texts(node.jsdoc_comment_base.db, node.text())
            }
            Kind::JSDocLink => {
                let node = self.as_jsdoc_link();
                join_texts(node.jsdoc_comment_base.db, node.text())
            }
            Kind::JSDocLinkCode => {
                let node = self.as_jsdoc_link_code();
                join_texts(node.jsdoc_comment_base.db, node.text())
            }
            Kind::JSDocLinkPlain => {
                let node = self.as_jsdoc_link_plain();
                join_texts(node.jsdoc_comment_base.db, node.text())
            }
            _ => panic!("Unhandled case in Node.Text: {:?}", self.kind()),
        }
    }

    pub fn expression(&self) -> Option<P<'db, Node<'db>>> {
        match self.data_tag() {
            NodeDataTag::PropertyAccessExpression => {
                Some(self.as_property_access_expression().expression)
            }
            NodeDataTag::ElementAccessExpression => {
                Some(self.as_element_access_expression().expression)
            }
            NodeDataTag::ParenthesizedExpression => {
                Some(self.as_parenthesized_expression().expression.get())
            }
            NodeDataTag::CallExpression => Some(self.as_call_expression().expression),
            NodeDataTag::NewExpression => Some(self.as_new_expression().expression),
            NodeDataTag::ExpressionWithTypeArguments => {
                Some(self.as_expression_with_type_arguments().expression)
            }
            NodeDataTag::ComputedPropertyName => Some(self.as_computed_property_name().expression),
            NodeDataTag::NonNullExpression => Some(self.as_non_null_expression().expression),
            NodeDataTag::TypeAssertion => Some(self.as_type_assertion().expression),
            NodeDataTag::AsExpression => Some(self.as_as_expression().expression),
            NodeDataTag::SatisfiesExpression => Some(self.as_satisfies_expression().expression),
            NodeDataTag::TypeOfExpression => Some(self.as_type_of_expression().expression),
            NodeDataTag::SpreadAssignment => Some(self.as_spread_assignment().expression),
            NodeDataTag::SpreadElement => Some(self.as_spread_element().expression),
            NodeDataTag::TemplateSpan => Some(self.as_template_span().expression),
            NodeDataTag::DeleteExpression => Some(self.as_delete_expression().expression),
            NodeDataTag::VoidExpression => Some(self.as_void_expression().expression),
            NodeDataTag::AwaitExpression => Some(self.as_await_expression().expression),
            NodeDataTag::YieldExpression => self.as_yield_expression().expression,
            NodeDataTag::PartiallyEmittedExpression => {
                Some(self.as_partially_emitted_expression().expression)
            }
            NodeDataTag::IfStatement => Some(self.as_if_statement().expression),
            NodeDataTag::DoStatement => Some(self.as_do_statement().expression),
            NodeDataTag::WhileStatement => Some(self.as_while_statement().expression),
            NodeDataTag::WithStatement => Some(self.as_with_statement().expression),
            NodeDataTag::ForInOrOfStatement
                if matches!(self.kind(), Kind::ForInStatement | Kind::ForOfStatement) =>
            {
                Some(self.as_for_in_or_of_statement().expression)
            }
            NodeDataTag::SwitchStatement => Some(self.as_switch_statement().expression),
            NodeDataTag::CaseClause => Some(self.as_case_clause().expression),
            NodeDataTag::ExpressionStatement => Some(self.as_expression_statement().expression),
            NodeDataTag::ReturnStatement => self.as_return_statement().expression.get(),
            NodeDataTag::ThrowStatement => Some(self.as_throw_statement().expression),
            NodeDataTag::ExternalModuleReference => {
                Some(self.as_external_module_reference().expression)
            }
            NodeDataTag::ExportAssignment => Some(self.as_export_assignment().expression.get()),
            NodeDataTag::Decorator => Some(self.as_decorator().expression),
            NodeDataTag::JsxExpression => self.as_jsx_expression().expression,
            NodeDataTag::JsxSpreadAttribute => Some(self.as_jsx_spread_attribute().expression),
            _ => panic!("Unhandled case in Node.Expression: {:?}", self.kind()),
        }
    }

    pub fn raw_text(&self) -> &'db str {
        match self.kind() {
            Kind::TemplateHead => self.as_template_head().raw_text(),
            Kind::TemplateMiddle => self.as_template_middle().raw_text(),
            Kind::TemplateTail => self.as_template_tail().raw_text(),
            _ => panic!("Unhandled case in Node.RawText: {:?}", self.kind()),
        }
    }

    /// Go `MutableNode.SetExpression`. Only the kinds the reparser mutates have a mutable `expression`
    /// field in this port; the other Go cases panic.
    pub fn set_expression(&self, expr: P<'db, Node<'db>>) {
        match self.kind() {
            Kind::ParenthesizedExpression => {
                self.as_parenthesized_expression().expression.set(expr);
            }
            Kind::ReturnStatement => self.as_return_statement().expression.set(Some(expr)),
            Kind::ExportAssignment => self.as_export_assignment().expression.set(expr),
            _ => panic!("Unhandled case in mutableNode.SetExpression: {:?}", self.kind()),
        }
    }

    pub fn argument_list(&self) -> Option<P<'db, NodeList<'db>>> {
        match self.kind() {
            Kind::CallExpression => Some(self.as_call_expression().arguments),
            Kind::NewExpression => self.as_new_expression().arguments,
            _ => panic!("Unhandled case in Node.Arguments: {:?}", self.kind()),
        }
    }

    pub fn arguments(&self) -> &'db [P<'db, Node<'db>>] {
        match self.argument_list() {
            Some(list) => list.nodes(),
            None => &[],
        }
    }

    pub fn type_argument_list(&self) -> Option<P<'db, NodeList<'db>>> {
        match self.kind() {
            Kind::CallExpression => self.as_call_expression().type_arguments(),
            Kind::NewExpression => self.as_new_expression().type_arguments(),
            Kind::TaggedTemplateExpression => self.as_tagged_template_expression().type_arguments,
            Kind::TypeReference => self.as_type_reference_node().type_arguments(),
            Kind::ExpressionWithTypeArguments => {
                self.as_expression_with_type_arguments().type_arguments.get()
            }
            Kind::ImportType => self.as_import_type_node().type_arguments(),
            Kind::TypeQuery => self.as_type_query_node().type_arguments(),
            Kind::JsxOpeningElement => self.as_jsx_opening_element().type_arguments,
            Kind::JsxSelfClosingElement => self.as_jsx_self_closing_element().type_arguments,
            _ => panic!("Unhandled case in Node.TypeArguments"),
        }
    }

    pub fn type_arguments(&self) -> &'db [P<'db, Node<'db>>] {
        match self.type_argument_list() {
            Some(list) => list.nodes(),
            None => &[],
        }
    }

    pub fn type_parameter_list(&self) -> Option<P<'db, NodeList<'db>>> {
        match self.kind() {
            Kind::ClassDeclaration => self.as_class_declaration().type_parameters(),
            Kind::ClassExpression => self.as_class_expression().type_parameters(),
            Kind::InterfaceDeclaration => self.as_interface_declaration().type_parameters,
            Kind::TypeAliasDeclaration | Kind::JSTypeAliasDeclaration => {
                self.as_type_alias_declaration().type_parameters.get()
            }
            Kind::JSDocTemplateTag => Some(self.as_jsdoc_template_tag().type_parameters),
            _ => {
                if let Some(func_like) = self.function_like_data() {
                    return func_like.type_parameters.get();
                }
                panic!("Unhandled case in Node.TypeParameterList")
            }
        }
    }

    pub fn type_parameters(&self) -> &'db [P<'db, Node<'db>>] {
        match self.type_parameter_list() {
            Some(list) => list.nodes(),
            None => &[],
        }
    }

    pub fn member_list(&self) -> Option<P<'db, NodeList<'db>>> {
        match self.kind() {
            Kind::ClassDeclaration => Some(self.as_class_declaration().members()),
            Kind::ClassExpression => Some(self.as_class_expression().members()),
            Kind::InterfaceDeclaration => Some(self.as_interface_declaration().members),
            Kind::EnumDeclaration => Some(self.as_enum_declaration().members),
            Kind::TypeLiteral => Some(self.as_type_literal_node().members),
            Kind::MappedType => self.as_mapped_type_node().members,
            _ => panic!("Unhandled case in Node.MemberList: {:?}", self.kind()),
        }
    }

    pub fn members(&self) -> &'db [P<'db, Node<'db>>] {
        match self.member_list() {
            Some(list) => list.nodes(),
            None => &[],
        }
    }

    #[expect(
        clippy::unnecessary_wraps,
        reason = "Node list accessors share an optional-list interface with nullable member, argument and parameter lists."
    )]
    pub fn statement_list(&self) -> Option<P<'db, NodeList<'db>>> {
        match self.kind() {
            Kind::SourceFile => Some(self.as_source_file().statements),
            Kind::Block => Some(self.as_block().statements),
            Kind::ModuleBlock => Some(self.as_module_block().statements),
            Kind::CaseClause | Kind::DefaultClause => {
                Some(self.case_or_default_clause_data().unwrap().statements)
            }
            _ => panic!("Unhandled case in Node.StatementList: {:?}", self.kind()),
        }
    }

    pub fn statements(&self) -> &'db [P<'db, Node<'db>>] {
        match self.statement_list() {
            Some(list) => list.nodes(),
            None => &[],
        }
    }

    pub fn can_have_statements(&self) -> bool {
        matches!(
            self.kind(),
            Kind::SourceFile
                | Kind::Block
                | Kind::ModuleBlock
                | Kind::CaseClause
                | Kind::DefaultClause
        )
    }

    pub fn modifier_flags(&self) -> ModifierFlags {
        match self.modifiers() {
            Some(modifiers) => modifiers.modifier_flags,
            None => ModifierFlags::None,
        }
    }

    pub fn modifier_nodes(&self) -> &'db [P<'db, Node<'db>>] {
        match self.modifiers() {
            Some(modifiers) => modifiers.nodes(),
            None => &[],
        }
    }

    /// Go `Type()`.
    pub fn type_node(&self) -> Option<P<'db, Node<'db>>> {
        match self.data_tag() {
            NodeDataTag::VariableDeclaration => self.as_variable_declaration().type_.get(),
            NodeDataTag::ParameterDeclaration => self.as_parameter_declaration().type_.get(),
            NodeDataTag::PropertySignatureDeclaration => {
                self.as_property_signature_declaration().type_.get()
            }
            NodeDataTag::PropertyDeclaration => self.as_property_declaration().type_.get(),
            NodeDataTag::PropertyAssignment => self.as_property_assignment().type_.get(),
            NodeDataTag::ShorthandPropertyAssignment => {
                self.as_shorthand_property_assignment().type_.get()
            }
            NodeDataTag::TypePredicateNode => self.as_type_predicate_node().type_,
            NodeDataTag::ParenthesizedTypeNode => Some(self.as_parenthesized_type_node().type_),
            NodeDataTag::TypeOperatorNode => Some(self.as_type_operator_node().type_),
            NodeDataTag::MappedTypeNode => self.as_mapped_type_node().type_,
            NodeDataTag::TypeAssertion => Some(self.as_type_assertion().type_),
            NodeDataTag::AsExpression => Some(self.as_as_expression().type_),
            NodeDataTag::SatisfiesExpression => Some(self.as_satisfies_expression().type_),
            NodeDataTag::TypeAliasDeclaration => self.as_type_alias_declaration().type_.get(),
            NodeDataTag::NamedTupleMember => Some(self.as_named_tuple_member().type_),
            NodeDataTag::OptionalTypeNode => Some(self.as_optional_type_node().type_),
            NodeDataTag::RestTypeNode => Some(self.as_rest_type_node().type_),
            NodeDataTag::TemplateLiteralTypeSpan => {
                Some(self.as_template_literal_type_span().type_)
            }
            NodeDataTag::JSDocTypeExpression => Some(self.as_jsdoc_type_expression().type_),
            NodeDataTag::JSDocParameterOrPropertyTag => {
                self.as_jsdoc_parameter_or_property_tag().type_expression
            }
            NodeDataTag::JSDocNullableType => Some(self.as_jsdoc_nullable_type().type_),
            NodeDataTag::JSDocNonNullableType => Some(self.as_jsdoc_non_nullable_type().type_),
            NodeDataTag::JSDocOptionalType => Some(self.as_jsdoc_optional_type().type_),
            NodeDataTag::ExportAssignment => self.as_export_assignment().type_.get(),
            NodeDataTag::BinaryExpression => self.as_binary_expression().type_.get(),
            _ => {
                if let Some(func_like) = self.function_like_data() {
                    return func_like.type_.get();
                }
                None
            }
        }
    }

    /// Go `MutableNode.SetType`. Only the kinds the reparser mutates have a mutable type field in this
    /// port; the other Go cases panic.
    pub fn set_type(&self, t: Option<P<'db, Node<'db>>>) {
        match self.kind() {
            Kind::VariableDeclaration => self.as_variable_declaration().type_.set(t),
            Kind::Parameter => self.as_parameter_declaration().type_.set(t),
            Kind::PropertySignature => self.as_property_signature_declaration().type_.set(t),
            Kind::PropertyDeclaration => self.as_property_declaration().type_.set(t),
            Kind::PropertyAssignment => self.as_property_assignment().type_.set(t),
            Kind::ShorthandPropertyAssignment => {
                self.as_shorthand_property_assignment().type_.set(t);
            }
            Kind::TypeAliasDeclaration | Kind::JSTypeAliasDeclaration => {
                self.as_type_alias_declaration().type_.set(t);
            }
            Kind::ExportAssignment => self.as_export_assignment().type_.set(t),
            Kind::BinaryExpression => self.as_binary_expression().type_.set(t),
            _ => {
                if let Some(func_like) = self.function_like_data() {
                    func_like.type_.set(t);
                } else {
                    panic!("Unhandled case in mutableNode.SetType: {:?}", self.kind());
                }
            }
        }
    }

    pub fn initializer(&self) -> Option<P<'db, Node<'db>>> {
        match self.data_tag() {
            NodeDataTag::VariableDeclaration => self.as_variable_declaration().initializer.get(),
            NodeDataTag::ParameterDeclaration => self.as_parameter_declaration().initializer(),
            NodeDataTag::BindingElement => self.as_binding_element().initializer(),
            NodeDataTag::PropertyDeclaration => self.as_property_declaration().initializer.get(),
            NodeDataTag::PropertySignatureDeclaration => {
                self.as_property_signature_declaration().initializer()
            }
            NodeDataTag::PropertyAssignment => {
                Some(self.as_property_assignment().initializer.get())
            }
            NodeDataTag::EnumMember => self.as_enum_member().initializer,
            NodeDataTag::ForStatement => self.as_for_statement().initializer,
            NodeDataTag::ForInOrOfStatement
                if matches!(self.kind(), Kind::ForInStatement | Kind::ForOfStatement) =>
            {
                Some(self.as_for_in_or_of_statement().initializer)
            }
            NodeDataTag::JsxAttribute => self.as_jsx_attribute().initializer,
            _ => panic!("Unhandled case in Node.Initializer"),
        }
    }

    /// Go `MutableNode.SetInitializer`. Only the kinds the reparser mutates are supported.
    pub fn set_initializer(&self, initializer: P<'db, Node<'db>>) {
        match self.kind() {
            Kind::VariableDeclaration => {
                self.as_variable_declaration().initializer.set(Some(initializer));
            }
            Kind::PropertyDeclaration => {
                self.as_property_declaration().initializer.set(Some(initializer));
            }
            Kind::PropertyAssignment => self.as_property_assignment().initializer.set(initializer),
            _ => panic!("Unhandled case in mutableNode.SetInitializer"),
        }
    }

    pub fn tag_name(&self) -> P<'db, Node<'db>> {
        match self.kind() {
            Kind::JsxOpeningElement => self.as_jsx_opening_element().tag_name,
            Kind::JsxClosingElement => self.as_jsx_closing_element().tag_name,
            Kind::JsxSelfClosingElement => self.as_jsx_self_closing_element().tag_name,
            Kind::JSDocUnknownTag
            | Kind::JSDocAugmentsTag
            | Kind::JSDocImplementsTag
            | Kind::JSDocDeprecatedTag
            | Kind::JSDocPublicTag
            | Kind::JSDocPrivateTag
            | Kind::JSDocProtectedTag
            | Kind::JSDocReadonlyTag
            | Kind::JSDocOverrideTag
            | Kind::JSDocCallbackTag
            | Kind::JSDocOverloadTag
            | Kind::JSDocParameterTag
            | Kind::JSDocPropertyTag
            | Kind::JSDocReturnTag
            | Kind::JSDocThisTag
            | Kind::JSDocTypeTag
            | Kind::JSDocTemplateTag
            | Kind::JSDocTypedefTag
            | Kind::JSDocSeeTag
            | Kind::JSDocSatisfiesTag
            | Kind::JSDocThrowsTag
            | Kind::JSDocImportTag => self.jsdoc_tag_base().tag_name,
            _ => panic!("Unhandled case in Node.TagName: {:?}", self.kind()),
        }
    }

    fn jsdoc_tag_base(&self) -> &JSDocTagBase<'db> {
        match self.data() {
            NodeData::JSDocUnknownTag(d) => &d.jsdoc_tag_base,
            NodeData::JSDocAugmentsTag(d) => &d.jsdoc_tag_base,
            NodeData::JSDocImplementsTag(d) => &d.jsdoc_tag_base,
            NodeData::JSDocDeprecatedTag(d) => &d.jsdoc_tag_base,
            NodeData::JSDocPublicTag(d) => &d.jsdoc_tag_base,
            NodeData::JSDocPrivateTag(d) => &d.jsdoc_tag_base,
            NodeData::JSDocProtectedTag(d) => &d.jsdoc_tag_base,
            NodeData::JSDocReadonlyTag(d) => &d.jsdoc_tag_base,
            NodeData::JSDocOverrideTag(d) => &d.jsdoc_tag_base,
            NodeData::JSDocCallbackTag(d) => &d.jsdoc_tag_base,
            NodeData::JSDocOverloadTag(d) => &d.jsdoc_tag_base,
            NodeData::JSDocParameterOrPropertyTag(d) => &d.jsdoc_tag_base,
            NodeData::JSDocReturnTag(d) => &d.jsdoc_tag_base,
            NodeData::JSDocThisTag(d) => &d.jsdoc_tag_base,
            NodeData::JSDocTypeTag(d) => &d.jsdoc_tag_base,
            NodeData::JSDocTemplateTag(d) => &d.jsdoc_tag_base,
            NodeData::JSDocTypedefTag(d) => &d.jsdoc_tag_base,
            NodeData::JSDocSeeTag(d) => &d.jsdoc_tag_base,
            NodeData::JSDocSatisfiesTag(d) => &d.jsdoc_tag_base,
            NodeData::JSDocThrowsTag(d) => &d.jsdoc_tag_base,
            NodeData::JSDocImportTag(d) => &d.jsdoc_tag_base,
            _ => panic!("not a JSDoc tag: {:?}", self.kind()),
        }
    }

    pub fn property_name(&self) -> Option<P<'db, Node<'db>>> {
        match self.kind() {
            Kind::ImportSpecifier => self.as_import_specifier().property_name(),
            Kind::ExportSpecifier => self.as_export_specifier().property_name,
            Kind::BindingElement => self.as_binding_element().property_name(),
            _ => None,
        }
    }

    pub fn property_name_or_name(&self) -> Option<P<'db, Node<'db>>> {
        let mut name = self.property_name();
        if name.is_none() {
            name = self.name();
        }
        name
    }

    pub fn is_type_only(&self) -> bool {
        match self.kind() {
            Kind::ImportEqualsDeclaration => self.as_import_equals_declaration().is_type_only,
            Kind::ImportSpecifier => self.as_import_specifier().is_type_only,
            Kind::ImportClause => self.as_import_clause().phase_modifier.get() == Kind::TypeKeyword,
            Kind::ExportDeclaration => self.as_export_declaration().is_type_only,
            Kind::ExportSpecifier => self.as_export_specifier().is_type_only,
            _ => false,
        }
    }

    // If updating this function, also update `hasComment`.
    pub fn comment_list(&self) -> Option<P<'db, NodeList<'db>>> {
        match self.kind() {
            Kind::JSDoc => Some(self.as_jsdoc().comment),
            Kind::JSDocUnknownTag
            | Kind::JSDocAugmentsTag
            | Kind::JSDocImplementsTag
            | Kind::JSDocDeprecatedTag
            | Kind::JSDocPublicTag
            | Kind::JSDocPrivateTag
            | Kind::JSDocProtectedTag
            | Kind::JSDocReadonlyTag
            | Kind::JSDocOverrideTag
            | Kind::JSDocCallbackTag
            | Kind::JSDocOverloadTag
            | Kind::JSDocParameterTag
            | Kind::JSDocPropertyTag
            | Kind::JSDocReturnTag
            | Kind::JSDocThisTag
            | Kind::JSDocTypeTag
            | Kind::JSDocTemplateTag
            | Kind::JSDocTypedefTag
            | Kind::JSDocSeeTag
            | Kind::JSDocSatisfiesTag
            | Kind::JSDocThrowsTag
            | Kind::JSDocImportTag => self.jsdoc_tag_base().comment,
            _ => panic!("Unhandled case in Node.CommentList: {:?}", self.kind()),
        }
    }

    pub fn comments(&self) -> &[P<'db, Node<'db>>] {
        match self.comment_list() {
            Some(list) => list.nodes(),
            None => &[],
        }
    }

    pub fn label(&self) -> Option<P<'db, Node<'db>>> {
        match self.kind() {
            Kind::LabeledStatement => Some(self.as_labeled_statement().label),
            Kind::BreakStatement => self.as_break_statement().label,
            Kind::ContinueStatement => self.as_continue_statement().label,
            _ => panic!("Unhandled case in Node.Label: {:?}", self.kind()),
        }
    }

    pub fn attributes(&self) -> Option<P<'db, Node<'db>>> {
        match self.kind() {
            Kind::JsxOpeningElement => Some(self.as_jsx_opening_element().attributes),
            Kind::JsxSelfClosingElement => Some(self.as_jsx_self_closing_element().attributes),
            Kind::ModuleDeclaration => self.as_module_declaration().attributes,
            _ => panic!("Unhandled case in Node.Attributes: {:?}", self.kind()),
        }
    }

    pub fn children(&self) -> P<'db, NodeList<'db>> {
        match self.kind() {
            Kind::JsxElement => self.as_jsx_element().children,
            Kind::JsxFragment => self.as_jsx_fragment().children,
            _ => panic!("Unhandled case in Node.Children: {:?}", self.kind()),
        }
    }

    pub fn module_specifier(&self) -> Option<P<'db, Node<'db>>> {
        match self.kind() {
            Kind::ImportDeclaration | Kind::JSImportDeclaration => {
                Some(self.as_import_declaration().module_specifier)
            }
            Kind::ExportDeclaration => self.as_export_declaration().module_specifier,
            Kind::JSDocImportTag => Some(self.as_jsdoc_import_tag().module_specifier),
            _ => panic!("Unhandled case in Node.ModuleSpecifier: {:?}", self.kind()),
        }
    }

    pub fn import_clause(&self) -> Option<P<'db, Node<'db>>> {
        match self.kind() {
            Kind::ImportDeclaration | Kind::JSImportDeclaration => {
                self.as_import_declaration().import_clause
            }
            Kind::JSDocImportTag => self.as_jsdoc_import_tag().import_clause,
            _ => panic!("Unhandled case in Node.ImportClause: {:?}", self.kind()),
        }
    }

    pub fn statement(&self) -> P<'db, Node<'db>> {
        match self.kind() {
            Kind::DoStatement => self.as_do_statement().statement(),
            Kind::WhileStatement => self.as_while_statement().statement(),
            Kind::ForStatement => self.as_for_statement().statement(),
            Kind::ForInStatement | Kind::ForOfStatement => {
                self.as_for_in_or_of_statement().statement
            }
            Kind::WithStatement => self.as_with_statement().statement,
            Kind::LabeledStatement => self.as_labeled_statement().statement,
            _ => panic!("Unhandled case in Node.Statement: {:?}", self.kind()),
        }
    }

    pub fn property_list(&self) -> P<'db, NodeList<'db>> {
        match self.kind() {
            Kind::ObjectLiteralExpression => self.as_object_literal_expression().properties,
            Kind::JsxAttributes => self.as_jsx_attributes().properties,
            _ => panic!("Unhandled case in Node.PropertyList: {:?}", self.kind()),
        }
    }

    pub fn properties(&self) -> &'db [P<'db, Node<'db>>] {
        self.property_list().nodes()
    }

    pub fn element_list(&self) -> P<'db, NodeList<'db>> {
        match self.kind() {
            Kind::NamedImports => self.as_named_imports().elements,
            Kind::NamedExports => self.as_named_exports().elements,
            Kind::ObjectBindingPattern | Kind::ArrayBindingPattern => {
                self.as_binding_pattern().elements
            }
            Kind::ArrayLiteralExpression => self.as_array_literal_expression().elements,
            Kind::TupleType => self.as_tuple_type_node().elements,
            _ => panic!("Unhandled case in Node.ElementList: {:?}", self.kind()),
        }
    }

    pub fn elements(&self) -> &'db [P<'db, Node<'db>>] {
        self.element_list().nodes()
    }

    pub fn postfix_token(&self) -> Option<P<'db, Node<'db>>> {
        match self.data_tag() {
            NodeDataTag::MethodDeclaration => self.as_method_declaration().postfix_token(),
            NodeDataTag::ShorthandPropertyAssignment => {
                self.as_shorthand_property_assignment().postfix_token()
            }
            NodeDataTag::MethodSignatureDeclaration => {
                self.as_method_signature_declaration().postfix_token()
            }
            NodeDataTag::PropertySignatureDeclaration => {
                self.as_property_signature_declaration().postfix_token()
            }
            NodeDataTag::PropertyAssignment => self.as_property_assignment().postfix_token(),
            NodeDataTag::PropertyDeclaration => self.as_property_declaration().postfix_token(),
            NodeDataTag::EnumMember => self.as_enum_member().postfix_token(),
            NodeDataTag::GetAccessorDeclaration => {
                self.as_get_accessor_declaration().postfix_token()
            }
            NodeDataTag::SetAccessorDeclaration => {
                self.as_set_accessor_declaration().postfix_token()
            }
            _ => None,
        }
    }

    pub fn question_token(&self) -> Option<P<'db, Node<'db>>> {
        match self.data_tag() {
            NodeDataTag::ParameterDeclaration => {
                return self.as_parameter_declaration().question_token.get();
            }
            NodeDataTag::ConditionalExpression => {
                return Some(self.as_conditional_expression().question_token);
            }
            NodeDataTag::MappedTypeNode => return self.as_mapped_type_node().question_token,
            NodeDataTag::NamedTupleMember => return self.as_named_tuple_member().question_token,
            _ => {}
        }
        let postfix = self.postfix_token();
        if let Some(postfix) = postfix
            && postfix.kind() == Kind::QuestionToken
        {
            return Some(postfix);
        }
        None
    }

    pub fn question_dot_token(&self) -> Option<P<'db, Node<'db>>> {
        match self.kind() {
            Kind::ElementAccessExpression => {
                self.as_element_access_expression().question_dot_token()
            }
            Kind::PropertyAccessExpression => {
                self.as_property_access_expression().question_dot_token()
            }
            Kind::CallExpression => self.as_call_expression().question_dot_token(),
            Kind::TaggedTemplateExpression => {
                self.as_tagged_template_expression().question_dot_token
            }
            _ => panic!("Unhandled case in Node.QuestionDotToken: {:?}", self.kind()),
        }
    }

    pub fn type_expression(&self) -> Option<P<'db, Node<'db>>> {
        match self.kind() {
            Kind::JSDocParameterTag | Kind::JSDocPropertyTag => {
                self.as_jsdoc_parameter_or_property_tag().type_expression
            }
            Kind::JSDocReturnTag => self.as_jsdoc_return_tag().type_expression,
            Kind::JSDocTypeTag => Some(self.as_jsdoc_type_tag().type_expression),
            Kind::JSDocTypedefTag => self.as_jsdoc_typedef_tag().type_expression,
            Kind::JSDocCallbackTag => Some(self.as_jsdoc_callback_tag().type_expression),
            Kind::JSDocSatisfiesTag => Some(self.as_jsdoc_satisfies_tag().type_expression),
            Kind::JSDocThrowsTag => self.as_jsdoc_throws_tag().type_expression,
            _ => panic!("Unhandled case in Node.TypeExpression: {:?}", self.kind()),
        }
    }

    pub fn class_name(&self) -> P<'db, Node<'db>> {
        match self.kind() {
            Kind::JSDocAugmentsTag => self.as_jsdoc_augments_tag().class_name,
            Kind::JSDocImplementsTag => self.as_jsdoc_implements_tag().class_name,
            _ => panic!("Unhandled case in Node.ClassName: {:?}", self.kind()),
        }
    }

    // Determines if `n` contains `descendant` by walking up the `Parent` pointers from `descendant`. This method panics if
    // `descendant` or one of its ancestors is not parented except when that node is a `SourceFile`.
    pub fn contains(&self, descendant: Option<P<'db, Node<'db>>>) -> bool {
        let mut descendant = descendant;
        while let Some(d) = descendant {
            if std::ptr::eq(d.get(), self) {
                return true;
            }
            let parent = d.parent();
            assert!(parent.is_some() || is_source_file(d), "descendant is not parented");
            descendant = parent;
        }
        false
    }

    pub fn is_jsdoc(&self) -> bool {
        self.kind() == Kind::JSDoc
    }
}

/// Operations which need the original node handle, including when the
/// result is the unchanged input. A bare node borrow cannot mint a handle.
pub trait NodeHandle<'db> {
    fn visit_each_child(&self, v: &mut impl ChildVisitor<'db>) -> P<'db, Node<'db>>;
    fn clone_node(&self, f: &NodeFactory<'db>) -> P<'db, Node<'db>>;
    fn jsdoc<'a>(&'a self, file: Option<&'a SourceFile<'db>>) -> &'a [P<'db, Node<'db>>];
    fn eager_jsdoc<'a>(&'a self, file: Option<&'a SourceFile<'db>>) -> &'a [P<'db, Node<'db>>];
}

impl<'db> NodeHandle<'db> for P<'db, Node<'db>> {
    #[inline]
    fn visit_each_child(&self, v: &mut impl ChildVisitor<'db>) -> P<'db, Node<'db>> {
        Node::visit_node_children(*self, v)
    }

    #[inline]
    fn clone_node(&self, f: &NodeFactory<'db>) -> P<'db, Node<'db>> {
        Node::clone_from_handle(*self, f)
    }

    fn jsdoc<'a>(&'a self, file: Option<&'a SourceFile<'db>>) -> &'a [P<'db, Node<'db>>] {
        if !self.flags.get().intersects(NodeFlags::HasJSDoc) {
            return &[];
        }
        let owner;
        let file = if let Some(file) = file {
            file
        } else {
            owner = get_source_file_of_node(*self);
            let Some(file) = owner.as_deref() else { return &[] };
            file
        };
        if file.has_lazy_jsdoc.get() {
            return file.resolve_jsdoc(*self);
        }
        file.parsed_jsdoc(*self)
    }

    // EagerJSDoc returns JSDoc nodes that have already been parsed and cached,
    // without triggering lazy JSDoc parsing.
    fn eager_jsdoc<'a>(&'a self, file: Option<&'a SourceFile<'db>>) -> &'a [P<'db, Node<'db>>] {
        if !self.flags.get().intersects(NodeFlags::HasJSDoc) {
            return &[];
        }
        let owner;
        let file = if let Some(file) = file {
            file
        } else {
            owner = get_source_file_of_node(*self);
            let Some(file) = owner.as_deref() else { return &[] };
            file
        };
        if file.has_lazy_jsdoc.get() {
            return file.lazy_jsdoc_cache.read().unwrap().get(self).copied().unwrap_or(&[]);
        }
        file.parsed_jsdoc(*self)
    }
}

fn join_texts<'db>(db: crate::Db<'db>, texts: &[&'db str]) -> &'db str {
    if texts.len() == 1 {
        return texts[0];
    }
    alloc_str(db, &texts.concat())
}

#[inline]
pub fn is_write_only_access<'db>(node: P<'db, Node<'db>>) -> bool {
    access_kind(node) == AccessKind::Write
}

#[inline]
pub fn is_write_access<'db>(node: P<'db, Node<'db>>) -> bool {
    access_kind(node) != AccessKind::Read
}

pub fn is_write_access_for_reference<'db>(node: P<'db, Node<'db>>) -> bool {
    let decl = get_declaration_from_name(Some(node));
    (decl.is_some() && declaration_is_write_access(decl))
        || node.kind() == Kind::DefaultKeyword
        || is_write_access(node)
}

pub fn get_declaration_from_name<'db>(
    name: Option<P<'db, Node<'db>>>,
) -> Option<P<'db, Node<'db>>> {
    let name = name?;
    let parent = name.parent()?;
    let mut fallthrough = false;
    match name.kind() {
        Kind::StringLiteral | Kind::NoSubstitutionTemplateLiteral | Kind::NumericLiteral => {
            if is_computed_property_name(parent) {
                return parent.parent();
            }
            fallthrough = true;
        }
        Kind::Identifier => fallthrough = true,
        Kind::PrivateIdentifier if is_declaration(parent) && parent.name() == Some(name) => {
            return Some(parent);
        }
        _ => {}
    }
    if fallthrough {
        if is_declaration(parent) {
            if parent.name() == Some(name) {
                return Some(parent);
            }
            return None;
        }
        if is_qualified_name(parent) {
            let tag = parent.parent();
            if let Some(tag) = tag
                && is_jsdoc_parameter_tag(tag)
                && tag.name() == Some(parent)
            {
                return Some(tag);
            }
            return None;
        }
        let bin_exp = parent.parent();
        if let Some(bin_exp) = bin_exp
            && is_binary_expression(bin_exp)
            && get_assignment_declaration_kind(bin_exp) != JSDeclarationKind::None
        {
            // (binExp.left as BindableStaticNameExpression).symbol || binExp.symbol
            let left_has_symbol = bin_exp.as_binary_expression().left.symbol().is_some();
            if (left_has_symbol || bin_exp.symbol().is_some())
                && get_name_of_declaration(Some(bin_exp)) == Some(name)
            {
                return Some(bin_exp);
            }
        }
    }
    None
}

fn declaration_is_write_access<'db>(decl: Option<P<'db, Node<'db>>>) -> bool {
    let Some(decl) = decl else {
        return false;
    };
    // Consider anything in an ambient declaration to be a write access since it may be coming from JS.
    if decl.flags.get().intersects(NodeFlags::Ambient) {
        return true;
    }

    match decl.kind() {
        Kind::BinaryExpression
        | Kind::BindingElement
        | Kind::ClassDeclaration
        | Kind::ClassExpression
        | Kind::DefaultKeyword
        | Kind::EnumDeclaration
        | Kind::EnumMember
        | Kind::ExportSpecifier
        | Kind::ImportClause // default import
        | Kind::ImportEqualsDeclaration
        | Kind::ImportSpecifier
        | Kind::InterfaceDeclaration
        | Kind::JSDocCallbackTag
        | Kind::JSDocTypedefTag
        | Kind::JsxAttribute
        | Kind::ModuleDeclaration
        | Kind::NamespaceExportDeclaration
        | Kind::NamespaceImport
        | Kind::NamespaceExport
        | Kind::Parameter
        | Kind::ShorthandPropertyAssignment
        | Kind::TypeAliasDeclaration
        | Kind::JSTypeAliasDeclaration
        | Kind::TypeParameter => true,

        // In `({ x: y } = 0);`, `x` is not a write access.
        Kind::PropertyAssignment => !is_array_literal_or_object_literal_destructuring_pattern(decl.parent()),

        // functions considered write if they provide a value (have a body)
        Kind::FunctionDeclaration
        | Kind::FunctionExpression
        | Kind::Constructor
        | Kind::MethodDeclaration
        | Kind::GetAccessor
        | Kind::SetAccessor => decl.body().is_some(),

        // variable/property write if initializer present or is in catch clause
        Kind::VariableDeclaration | Kind::PropertyDeclaration => {
            let has_init = match decl.kind() {
                Kind::VariableDeclaration => decl.as_variable_declaration().initializer.get().is_some(),
                _ => decl.as_property_declaration().initializer.get().is_some(),
            };
            has_init || decl.parent().is_some_and(is_catch_clause)
        }

        Kind::MethodSignature | Kind::PropertySignature | Kind::JSDocPropertyTag | Kind::JSDocParameterTag => false,

        // preserve TS behavior: crash on unexpected kinds
        _ => panic!("Unhandled case in declarationIsWriteAccess"),
    }
}

pub fn is_array_literal_or_object_literal_destructuring_pattern<'db>(
    node: Option<P<'db, Node<'db>>>,
) -> bool {
    let Some(node) = node else {
        return false;
    };
    if !(is_array_literal_expression(node) || is_object_literal_expression(node)) {
        return false;
    }
    let Some(parent) = node.parent() else {
        return false;
    };
    // [a,b,c] from:
    // [a, b, c] = someExpression;
    if is_binary_expression(parent)
        && parent.as_binary_expression().left == node
        && parent.as_binary_expression().operator_token.kind() == Kind::EqualsToken
    {
        return true;
    }
    // [a, b, c] from:
    // for([a, b, c] of expression)
    if is_for_of_statement(parent) && parent.initializer() == Some(node) {
        return true;
    }
    // {x, a: {a, b, c} } = someExpression
    if is_property_assignment(parent) {
        return is_array_literal_or_object_literal_destructuring_pattern(parent.parent());
    }
    // [a, b, c] of
    // [x, [a, b, c] ] = someExpression
    is_array_literal_or_object_literal_destructuring_pattern(Some(parent))
}

#[inline]
fn access_kind<'db>(node: P<'db, Node<'db>>) -> AccessKind {
    let Some(parent) = node.parent() else {
        return AccessKind::Read;
    };
    let parent_kind = parent.kind();
    if !matches!(
        parent_kind,
        Kind::PrefixUnaryExpression
            | Kind::PostfixUnaryExpression
            | Kind::BinaryExpression
            | Kind::PropertyAccessExpression
            | Kind::PropertyAssignment
            | Kind::ShorthandPropertyAssignment
            | Kind::ParenthesizedExpression
            | Kind::ArrayLiteralExpression
            | Kind::ForInStatement
            | Kind::ForOfStatement
    ) {
        return AccessKind::Read;
    }
    access_kind_slow(node, parent, parent_kind)
}

#[inline(never)]
fn access_kind_slow<'db>(
    node: P<'db, Node<'db>>,
    parent: P<'db, Node<'db>>,
    parent_kind: Kind,
) -> AccessKind {
    match parent_kind {
        Kind::PrefixUnaryExpression => {
            let operator = parent.as_prefix_unary_expression().operator;
            if operator == Kind::PlusPlusToken || operator == Kind::MinusMinusToken {
                return AccessKind::ReadWrite;
            }
            AccessKind::Read
        }
        Kind::PostfixUnaryExpression => {
            let operator = parent.as_postfix_unary_expression().operator;
            if operator == Kind::PlusPlusToken || operator == Kind::MinusMinusToken {
                return AccessKind::ReadWrite;
            }
            AccessKind::Read
        }
        Kind::BinaryExpression => {
            if parent.as_binary_expression().left == node {
                let operator = parent.as_binary_expression().operator_token;
                if is_assignment_operator(operator.kind()) {
                    if operator.kind() == Kind::EqualsToken {
                        return AccessKind::Write;
                    }
                    return AccessKind::ReadWrite;
                }
            }
            AccessKind::Read
        }
        Kind::PropertyAccessExpression => {
            if parent.as_property_access_expression().name != node {
                return AccessKind::Read;
            }
            access_kind(parent)
        }
        Kind::PropertyAssignment => {
            let parent_access = access_kind(parent.parent().unwrap());
            // In `({ x: varname }) = { x: 1 }`, the left `x` is a read, the right `x` is a write.
            if node == parent.as_property_assignment().name() {
                return reverse_access_kind(parent_access);
            }
            parent_access
        }
        Kind::ShorthandPropertyAssignment => {
            // Assume it's the local variable being accessed, since we don't check public properties for --noUnusedLocals.
            if Some(node)
                == parent.as_shorthand_property_assignment().object_assignment_initializer.get()
            {
                return AccessKind::Read;
            }
            access_kind(parent.parent().unwrap())
        }
        Kind::ParenthesizedExpression | Kind::ArrayLiteralExpression => access_kind(parent),
        Kind::ForInStatement | Kind::ForOfStatement => {
            if node == parent.as_for_in_or_of_statement().initializer {
                return AccessKind::Write;
            }
            AccessKind::Read
        }
        _ => AccessKind::Read,
    }
}

fn reverse_access_kind(a: AccessKind) -> AccessKind {
    match a {
        AccessKind::Read => AccessKind::Write,
        AccessKind::Write => AccessKind::Read,
        AccessKind::ReadWrite => AccessKind::ReadWrite,
    }
}

#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub enum AccessKind {
    Read,      // Only reads from a variable
    Write,     // Only writes to a variable without ever reading it. E.g.: `x=1;`.
    ReadWrite, // Reads from and writes to a variable. E.g.: `f(x++);`, `x/=1`.
}

pub fn is_declaration_node<'db>(node: P<'db, Node<'db>>) -> bool {
    node.declaration_data().is_some()
}

pub fn is_locals_container<'db>(node: P<'db, Node<'db>>) -> bool {
    node.locals_container_data().is_some()
}

pub fn is_type_or_js_type_alias_declaration<'db>(node: P<'db, Node<'db>>) -> bool {
    node.kind() == Kind::TypeAliasDeclaration || node.kind() == Kind::JSTypeAliasDeclaration
}

pub fn is_import_declaration_or_js_import_declaration<'db>(node: P<'db, Node<'db>>) -> bool {
    node.kind() == Kind::ImportDeclaration || node.kind() == Kind::JSImportDeclaration
}

pub fn is_any_export_assignment<'db>(node: P<'db, Node<'db>>) -> bool {
    node.kind() == Kind::ExportAssignment
}

impl<'db> NodeFactory<'db> {
    pub fn new_modifier(&self, kind: Kind) -> P<'db, Node<'db>> {
        self.new_token(kind)
    }
}

impl<'db> ImportAttributes<'db> {
    /// Go `(*ImportAttributesNode).GetResolutionModeOverride`; `node` is the `ImportAttributes` node or None.
    pub(crate) fn get_resolution_mode_override(
        node: Option<P<'db, Node<'db>>>,
        mut grammar_error_on_node: Option<
            &mut dyn FnMut(
                P<'db, Node<'db>>,
                &'static diagnostics::Message,
                &[&dyn std::fmt::Display],
            ) -> bool,
        >,
    ) -> Option<ResolutionMode> {
        let node = node?;
        let attributes = node.as_import_attributes().attributes;
        let attribute = attributes
            .nodes()
            .iter()
            .copied()
            .find(|attribute| attribute.name().unwrap().text() == "resolution-mode")?;
        let elem = attribute.as_import_attribute();
        if !is_string_literal_like(elem.value) {
            return None;
        }
        let text = elem.value.text();
        if text != "import" && text != "require" {
            if let Some(f) = grammar_error_on_node.as_mut() {
                f(
                    elem.value,
                    &diagnostics::X_RESOLUTION_MODE_SHOULD_BE_EITHER_REQUIRE_OR_IMPORT,
                    &[],
                );
            }
            return None;
        }
        if text == "import" {
            Some(tsrs_core::RESOLUTION_MODE_ESM)
        } else {
            Some(tsrs_core::ModuleKind::COMMON_JS)
        }
    }
}

/// Free-function spelling of `ImportAttributes::get_resolution_mode_override` (Go's nil-safe method on
/// `*ImportAttributesNode`).
pub fn get_resolution_mode_override<'db>(
    node: Option<P<'db, Node<'db>>>,
    grammar_error_on_node: Option<
        &mut dyn FnMut(
            P<'db, Node<'db>>,
            &'static diagnostics::Message,
            &[&dyn std::fmt::Display],
        ) -> bool,
    >,
) -> Option<ResolutionMode> {
    ImportAttributes::get_resolution_mode_override(node, grammar_error_on_node)
}

// PatternAmbientModule

pub struct PatternAmbientModule<'db> {
    pub pattern: tsrs_core::Pattern,
    pub symbol: P<'db, Symbol<'db>>,
}

#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
pub enum CommentDirectiveKind {
    #[default]
    Unknown,
    ExpectError,
    Ignore,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CommentDirective {
    pub loc: TextRange,
    pub kind: CommentDirectiveKind,
}

// SourceFile

#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct SourceFileMetaData {
    pub package_json_type: String,
    pub package_json_directory: String,
    pub implied_node_format: ResolutionMode,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CheckJsDirective {
    pub enabled: bool,
    pub range: CommentRange,
}

pub trait HasFileName {
    fn file_name(&self) -> &str;
    fn path(&self) -> &Path;
}

// `SourceFile::check_leaf` states.
const CHECK_LEAF: u8 = 1;
const CHECK_LEAF_EXPORTS: u8 = 2;

// Immutable after parsing. Most source files have neither kind of comment.
struct SourceComments {
    pragmas: Box<[Pragma]>,
    directives: Box<[CommentDirective]>,
}

pub struct SourceFile<'db> {
    pub db: crate::Db<'db>,
    handles: OnceLock<(P<'db, Node<'db>>, P<'db, SourceFile<'db>>)>,
    pub(crate) declaration_base: DeclarationBase<'db>,
    pub(crate) locals_container_base: LocalsContainerBase<'db>,

    // Fields set by NewSourceFile
    parse_options: SourceFileParseOptions,
    text: &'db str,
    /// API source with unpaired surrogates uses the cooked JS representation.
    /// Ordinary source text always retains its original UTF-8 bytes.
    pub text_has_lone_surrogates: OwnedCell<bool>,
    // Written once by the file loader (SetContentMapperInfo) before the file is published.
    content_mapper_info: OnceLock<Arc<ContentMapperSourceFileInfo<'db>>>,
    pub statements: P<'db, NodeList<'db>>, // NodeList[*Statement]
    pub end_of_file_token: P<'db, Node<'db>>, // TokenNode[*EndOfFileToken]

    // Fields set by parser
    diagnostics: OwnedCell<&'db [P<'db, Diagnostic<'db>>]>,
    js_diagnostics: OwnedCell<&'db [P<'db, Diagnostic<'db>>]>,
    jsdoc_diagnostics: OwnedCell<&'db [P<'db, Diagnostic<'db>>]>,
    pub language_variant: OwnedCell<LanguageVariant>,
    pub script_kind: OwnedCell<ScriptKind>,
    pub is_declaration_file: OwnedCell<bool>,
    pub uses_uri_style_node_core_modules: OwnedCell<Tristate>,
    pub identifier_count: OwnedCell<usize>,
    pub identifier_source: OwnedCell<IdentifierSource<'db>>,
    imports: OwnedCell<&'db [P<'db, Node<'db>>]>, // []LiteralLikeNode
    pub module_augmentations: OwnedCell<&'db [P<'db, Node<'db>>]>, // []ModuleName
    pub ambient_module_names: OwnedCell<&'db [&'db str]>,
    comments: OnceLock<Arc<SourceComments>>,
    // Go `jsdocCache`, in one of two forms per file. Without lazy JSDoc (JS files): the JSDoc the parser attached,
    // set once by `set_jsdoc_cache` and read without a lock. With lazy JSDoc: the parser's entries plus the ones
    // `resolve_jsdoc` parses on demand from any checker thread, under the lock (Go `jsdocMu`).
    jsdoc_cache: OnceLock<FxHashMap<P<'db, Node<'db>>, &'db [P<'db, Node<'db>>]>>,
    lazy_jsdoc_cache: RwLock<FxHashMap<P<'db, Node<'db>>, &'db [P<'db, Node<'db>>]>>,
    has_lazy_jsdoc: OwnedCell<bool>,
    reparsed_clones: OwnedCell<&'db [P<'db, Node<'db>>]>,
    // tsrs-only: the member lists of this declaration file that are parsed and bound on first use (`lazylist`).
    lazy_lists: OwnedCell<&'db [P<'db, crate::lazylist::LazyNodeList<'db>>]>,
    referenced_files: OwnedCell<&'db [P<'db, FileReference>]>,
    type_reference_directives: OwnedCell<&'db [P<'db, FileReference>]>,
    lib_reference_directives: OwnedCell<&'db [P<'db, FileReference>]>,
    check_js_directive: OnceLock<CheckJsDirective>,
    pub node_count: OwnedCell<usize>,
    pub text_count: OwnedCell<usize>,
    // Go `Hash xxh3.Uint128`: the content hash the project system's parse cache keys files by (0 = unset).
    pub hash: OwnedCell<u128>,
    pub has_expando_assignments: OwnedCell<bool>,
    pub common_js_module_indicator: OwnedCell<Option<P<'db, Node<'db>>>>,
    // If this is the SourceFile itself, then this module was "forced"
    // to be an external module (previously "true").
    pub external_module_indicator: OwnedCell<Option<P<'db, Node<'db>>>>,

    // Fields set by binder
    is_bound: AtomicBool,
    bind_once: Once,
    pub publication: tsrs_core::arena::FileRecords,
    bind_diagnostics: OwnedCell<&'db [P<'db, Diagnostic<'db>>]>,
    pub symbol_count: OwnedCell<usize>,
    pattern_ambient_modules: OwnedCell<&'db [P<'db, PatternAmbientModule<'db>>]>,
    pub global_exports: OwnedCell<Option<P<'db, SymbolTable<'db>>>>,

    // The whole-program scans skip check leaves. The export bit preserves
    // the information those scans need without looking at a retired tree.
    check_leaf: AtomicU8,
    // The original program may retire this file even if a second program
    // reuses its header and disables leaf tracking.
    tree_reclaimable: AtomicBool,

    // Fields set by ECMALineMap
    ecma_line_map: OnceLock<Box<[u32]>>,

    // Most files in a type check never need the printer, language service or API indexes.
    indexes: OnceLock<Box<SourceFileIndexes<'db>>>,
}

#[derive(Default)]
struct SourceFileIndexes<'db> {
    position_map: OnceLock<PositionMap>,
    identifiers: OnceLock<Set<&'db str>>,
    // ast.go:2517 nameTableOnce/nameTable (Go map, random order; insertion order here)
    name_table: OnceLock<tsrs_core::collections::OrderedMap<&'db str, NameTableEntry>>,

    // Language service token cache (Go `tokenCacheMu`, `tokenCache`), see get_or_create_token
    token_cache: std::sync::Mutex<FxHashMap<TokenCacheKey<'db>, P<'db, Node<'db>>>>,

    // Go `declarationMapMu`, `declarationMap` (workspace symbols), see get_declaration_map
    declaration_map: OnceLock<FxHashMap<String, Vec<P<'db, Node<'db>>>>>,

    // Keep wire indexes out of files used only by the checker and language service.
    api: OnceLock<Box<ApiFileIndexes<'db>>>,
}

#[derive(Default)]
struct ApiFileIndexes<'db> {
    version: OnceLock<Arc<ApiFileVersion>>,
    symbols: OnceLock<ApiSymbolIndex<'db>>,
    nodes: OnceLock<ApiNodeIndex<'db>>,
}

/// The shared identity of a parse and its live API indexes.
///
/// An index can hold the identity without retaining the compiler graph.
#[derive(Default)]
pub struct ApiFileVersion {
    source_id: OnceLock<NodeId>,
    symbol_ids: OnceLock<std::sync::Mutex<FxHashMap<ApiSymbolKey, u64>>>,
    evictions: std::sync::Mutex<Vec<Box<dyn FnOnce() + Send>>>,
}

// File-owned symbols can appear through locals, exports or a parent's member
// table before the walk reaches their declaration. Table order is local to a
// parse. Keep only source coordinates and the symbol's role across graphs.
#[derive(Hash, PartialEq, Eq)]
struct ApiSymbolKey {
    location: TextRange,
    kind: Kind,
    role: ApiSymbolRole,
    occurrence: u32,
}

#[derive(Hash, PartialEq, Eq)]
enum ApiSymbolRole {
    Declaration,
    Local,
    Prototype,
    Other(Box<str>),
}

impl ApiSymbolKey {
    fn new<'db>(symbol: P<'db, Symbol<'db>>) -> Self {
        let (decl, role) = if let Some(&decl) = symbol.declarations().first() {
            let role = if decl.symbol() == Some(symbol) {
                ApiSymbolRole::Declaration
            } else if decl.local_symbol() == Some(symbol) {
                ApiSymbolRole::Local
            } else {
                ApiSymbolRole::Other(symbol.name().into())
            };
            (decl, role)
        } else {
            // get_source_file_of_symbol has verified the implicit prototype.
            (symbol.parent().unwrap().declarations()[0], ApiSymbolRole::Prototype)
        };
        Self { location: decl.loc(), kind: decl.kind(), role, occurrence: 0 }
    }
}

impl ApiFileVersion {
    pub fn on_expire(&self, f: impl FnOnce() + Send + 'static) {
        self.evictions.lock().unwrap().push(Box::new(f));
    }
}

impl Drop for ApiFileVersion {
    fn drop(&mut self) {
        for evict in self.evictions.get_mut().unwrap().drain(..) {
            evict();
        }
    }
}

/// Client IDs may originate in an equivalent live parse in another graph.
/// The reverse map is empty on the first parse of a version.
pub struct ApiSymbolIndex<'db> {
    pub by_id: FxHashMap<u64, P<'db, Symbol<'db>>>,
    pub aliases: FxHashMap<u64, u64>,
}

impl<'db> ApiSymbolIndex<'db> {
    /// A local ID can be used directly until the file has an explicit
    /// version shared with other compiler graphs.
    pub fn for_file(
        file: &SourceFile<'db>,
        symbols: FxHashMap<u64, P<'db, Symbol<'db>>>,
        order: Vec<u64>,
    ) -> Self {
        let Some(ids) = file.api_version().symbol_ids.get() else {
            return Self { by_id: symbols, aliases: FxHashMap::default() };
        };
        let mut ids = ids.lock().unwrap();
        let mut aliases = FxHashMap::default();
        let mut by_id = FxHashMap::default();
        by_id.reserve(symbols.len());
        for local in order {
            let symbol = symbols[&local];
            let mut key = ApiSymbolKey::new(symbol);
            // Error recovery can produce multiple declarations with the
            // same range. Keep each distinct within this index.
            while ids.get(&key).is_some_and(|wire| by_id.contains_key(wire)) {
                key.occurrence += 1;
            }
            let wire = *ids.entry(key).or_insert(local);
            if wire != local {
                aliases.insert(local, wire);
            }
            by_id.insert(wire, symbol);
        }
        Self { by_id, aliases }
    }
}

/// Wire order and its lazy reverse lookup for a live source file.
#[derive(Default)]
pub struct ApiNodeIndex<'db> {
    pub nodes: Vec<Option<P<'db, Node<'db>>>>,
    pub sorted: OnceLock<Vec<std::num::NonZeroU32>>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum NameTableEntry {
    Unique(u32),
    Multiple,
}

impl<'db> NodeFactory<'db> {
    pub fn new_source_file(
        &self,
        opts: SourceFileParseOptions,
        text: &'db str,
        statements: P<'db, NodeList<'db>>,
        end_of_file_token: P<'db, Node<'db>>,
    ) -> P<'db, Node<'db>> {
        if tsrs_core::tspath::get_encoded_root_length(&opts.file_name)
            == tsrs_core::tspath::EncodedRootLength::Relative
            || opts.file_name != tsrs_core::tspath::normalize_path(&opts.file_name)
        {
            panic!("fileName should be normalized and absolute: {:?}", opts.file_name);
        }
        let value = SourceFile {
            db: self.db,
            handles: OnceLock::new(),
            declaration_base: DeclarationBase { symbol: DeclarationSymbol::default() },
            locals_container_base: LocalsContainerBase {
                locals: OwnedCell::new(None),
                next_container: OwnedCell::new(None),
            },
            parse_options: opts,
            text,
            text_has_lone_surrogates: OwnedCell::new(false),
            content_mapper_info: OnceLock::new(),
            statements,
            end_of_file_token,
            diagnostics: OwnedCell::new(&[]),
            js_diagnostics: OwnedCell::new(&[]),
            jsdoc_diagnostics: OwnedCell::new(&[]),
            language_variant: OwnedCell::new(LanguageVariant::default()),
            script_kind: OwnedCell::new(ScriptKind::default()),
            is_declaration_file: OwnedCell::new(false),
            uses_uri_style_node_core_modules: OwnedCell::new(Tristate::Unknown),
            identifier_count: OwnedCell::new(0),
            identifier_source: OwnedCell::default(),
            imports: OwnedCell::new(&[]),
            module_augmentations: OwnedCell::new(&[]),
            ambient_module_names: OwnedCell::new(&[]),
            comments: OnceLock::new(),
            jsdoc_cache: OnceLock::new(),
            lazy_jsdoc_cache: RwLock::new(FxHashMap::default()),
            has_lazy_jsdoc: OwnedCell::new(false),
            reparsed_clones: OwnedCell::new(&[]),
            lazy_lists: OwnedCell::new(&[]),
            referenced_files: OwnedCell::new(&[]),
            type_reference_directives: OwnedCell::new(&[]),
            lib_reference_directives: OwnedCell::new(&[]),
            check_js_directive: OnceLock::new(),
            node_count: OwnedCell::new(0),
            text_count: OwnedCell::new(0),
            hash: OwnedCell::new(0),
            has_expando_assignments: OwnedCell::new(false),
            common_js_module_indicator: OwnedCell::new(None),
            external_module_indicator: OwnedCell::new(None),
            is_bound: AtomicBool::new(false),
            bind_once: Once::new(),
            publication: tsrs_core::arena::FileRecords::default(),
            bind_diagnostics: OwnedCell::new(&[]),
            symbol_count: OwnedCell::new(0),
            pattern_ambient_modules: OwnedCell::new(&[]),
            global_exports: OwnedCell::new(None),
            check_leaf: AtomicU8::new(0),
            tree_reclaimable: AtomicBool::new(false),
            ecma_line_map: OnceLock::new(),
            indexes: OnceLock::new(),
        };
        let (node, file) =
            NodeAlloc::allocate_with_handle(&crate::storage::source(self.db), value, |data| {
                Node::from_parts(
                    node_fields(undefined_text_range(), NodeFlags::None),
                    NodeLinks::SourceFile(
                        OwnedCell::new(0),
                        Kind::SourceFile,
                        AtomicU32::default(),
                        data,
                    ),
                )
            });
        file.handles.set((node, file)).unwrap();
        self.created(node)
    }
}

impl<'db> SourceFile<'db> {
    /// The `SourceFile` node (Go `file.AsNode()`).
    #[inline]
    pub fn as_node(&self) -> P<'db, Node<'db>> {
        self.handles.get().unwrap().0
    }

    /// `P<SourceFile>` for this file.
    #[inline]
    pub fn as_p(&self) -> P<'db, SourceFile<'db>> {
        self.handles.get().unwrap().1
    }

    pub fn parse_options(&self) -> &SourceFileParseOptions {
        &self.parse_options
    }

    pub fn text(&self) -> &'db str {
        self.text
    }

    // OriginalText returns the untransformed source text for content-mapped files, or Text() otherwise.
    // ast.go:2548
    pub fn original_text(&self) -> &str {
        if !self.content_mapper().is_empty() {
            return &self.content_mapper_info.get().unwrap().original_text;
        }
        self.text
    }

    // OriginalFileName returns the canonical filename associated with a supplemental source file, or FileName() otherwise.
    // ast.go:2556
    pub fn original_file_name(&self) -> &str {
        if let Some(canonical) =
            self.content_mapper_info.get().and_then(|info| info.canonical_source_file.as_deref())
        {
            return canonical.file_name();
        }
        self.file_name()
    }

    // SpanMap returns the span map that maps positions in this file's transformed Text() back to its
    // original, untransformed content, or nil if the file is not content-mapped (or is a failure stub).
    // The returned map is nil-safe: a nil map maps positions identically.
    // ast.go:2566 (the nil-safe calls are the `tsrs_spanmap` free functions taking `Option<&SpanMap>`.)
    pub fn span_map(&self) -> Option<&SpanMap> {
        self.content_mapper_info.get()?.span_map.as_deref()
    }

    // IsContentMapped reports whether this file was produced by a content mapper.
    // ast.go:2574
    pub fn is_content_mapped(&self) -> bool {
        self.content_mapper_info.get().is_some()
    }

    // ContentMapper returns the identity of the content mapper that produced this file, or "" if the file
    // was not produced by a content mapper (or the mapper did not identify itself).
    // ast.go:2580
    pub fn content_mapper(&self) -> &str {
        match self.content_mapper_info.get() {
            None => "",
            Some(info) => &info.content_mapper,
        }
    }

    // IsContentMapperFailureStub reports whether this file is the empty placeholder produced when a content
    // mapper's transform failed.
    // ast.go:2589
    pub fn is_content_mapper_failure_stub(&self) -> bool {
        !self.content_mapper().is_empty() && self.span_map().is_none()
    }

    // ast.go:2593
    pub fn content_mapper_transform_identity(&self) -> &str {
        match self.content_mapper_info.get() {
            None => "",
            Some(info) => &info.transform_identity,
        }
    }

    // ast.go:2600
    pub fn virtual_file_name(&self) -> &str {
        match self.content_mapper_info.get() {
            None => "",
            Some(info) => &info.virtual_file_name,
        }
    }
}

// ast.go:2607
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
pub enum MappedDiagnosticDirectivePolicy {
    #[default]
    Ignore,
    Expect,
}

// ast.go:2614
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct MappedDiagnosticDirective {
    pub original_range: TextRange,
    pub virtual_range: TextRange,
    pub policy: MappedDiagnosticDirectivePolicy,
    pub unused_code: i32,
    pub unused_message_text: String,
    pub source: Arc<str>,
}

// ast.go:2623. Outputs share the original text and mapper identities. Only the
// links between source files still require the owning graph.
#[derive(Clone, Debug, Default)]
pub struct ContentMapperSourceFileInfo<'db> {
    pub content_mapper: Arc<str>,
    pub transform_identity: Arc<str>,
    pub parse_options: SourceFileParseOptions,
    pub virtual_file_name: String,
    pub original_text: Arc<str>,
    pub span_map: Option<Arc<SpanMap>>,
    pub diagnostic_directives: Vec<MappedDiagnosticDirective>,
    pub supplemental_source_files: Vec<P<'db, SourceFile<'db>>>,
    pub canonical_source_file: Option<P<'db, SourceFile<'db>>>,
}

impl<'db> SourceFile<'db> {
    // ContentMapperParseOptions returns the parse options used to acquire this file from the mapped parse cache.
    // ast.go:2558
    pub fn content_mapper_parse_options(&self) -> SourceFileParseOptions {
        match self.content_mapper_info.get() {
            None => SourceFileParseOptions::default(),
            Some(info) => info.parse_options.clone(),
        }
    }

    // SetContentMapperInfo initializes all content-mapper metadata before the source file is published.
    // ast.go:2644
    pub fn set_content_mapper_info(&self, info: ContentMapperSourceFileInfo<'db>) {
        assert!(
            self.content_mapper_info.set(Arc::new(info)).is_ok(),
            "content mapper source file info already set"
        );
    }

    // ast.go:2651
    pub fn diagnostic_directives(&self) -> &[MappedDiagnosticDirective] {
        match self.content_mapper_info.get() {
            None => &[],
            Some(info) => &info.diagnostic_directives,
        }
    }

    // SupplementalSourceFiles returns the additional outputs produced from this canonical source file.
    // ast.go:2659
    pub fn supplemental_source_files(&self) -> &[P<'db, SourceFile<'db>>] {
        match self.content_mapper_info.get() {
            None => &[],
            Some(info) => &info.supplemental_source_files,
        }
    }

    // CanonicalSourceFile returns the canonical output associated with this supplemental source file.
    // ast.go:2667
    pub fn canonical_source_file(&self) -> Option<P<'db, SourceFile<'db>>> {
        self.content_mapper_info.get()?.canonical_source_file
    }

    // IsContentMapperSupplemental reports whether this is an unnamed supplemental mapper output.
    // ast.go:2675
    pub fn is_content_mapper_supplemental(&self) -> bool {
        self.canonical_source_file().is_some()
    }

    // Initialize only the empty containers here. Each index is populated under
    // its own lock after the caller has entered the file's region.
    fn indexes(&self) -> &SourceFileIndexes<'db> {
        self.indexes.get_or_init(Box::default)
    }

    // GetNameTable returns a map of all names in the file to their positions.
    // If the name appears more than once, the value is `Multiple`.
    // ast.go:2857
    pub fn get_name_table(&self) -> &tsrs_core::collections::OrderedMap<&'db str, NameTableEntry> {
        if let Some(t) = self.indexes.get().and_then(|indexes| indexes.name_table.get()) {
            return t;
        }
        self.indexes().name_table.get_or_init(|| {
            fn walk<'db>(
                node: P<'db, Node<'db>>,
                file: &SourceFile<'db>,
                name_table: &mut tsrs_core::collections::OrderedMap<&'db str, NameTableEntry>,
            ) -> bool {
                if is_identifier(node) && !is_tag_name(node) && !node.text().is_empty()
                    || is_string_or_numeric_literal_like(node) && literal_is_name(node)
                    || is_private_identifier(node)
                {
                    let text = node.text();
                    // Go stores Pos() unchanged, so a reparsed name without a position (the `this` parameter
                    // a JSDoc `@this` tag adds) stores -1, the same value as "appears more than once".
                    name_table
                        .entry(text)
                        .and_modify(|entry| *entry = NameTableEntry::Multiple)
                        .or_insert_with(|| match node.pos().source_offset() {
                            Some(pos) => NameTableEntry::Unique(pos),
                            None => NameTableEntry::Multiple,
                        });
                }

                node.for_each_child(&mut |c| walk(c, file, name_table));
                let jsdoc_nodes = node.jsdoc(Some(file));
                for &jsdoc in jsdoc_nodes {
                    jsdoc.for_each_child(&mut |c| walk(c, file, name_table));
                }
                false
            }

            let mut name_table: tsrs_core::collections::OrderedMap<&'db str, NameTableEntry> =
                tsrs_core::collections::OrderedMap::default();
            self.as_node().for_each_child(&mut |c| walk(c, self, &mut name_table));
            name_table
        })
    }

    pub fn has_identifier(&self, name: &str) -> bool {
        if let Some(ids) = self.indexes.get().and_then(|indexes| indexes.identifiers.get()) {
            return ids.keys().contains(name);
        }
        self.indexes()
            .identifiers
            .get_or_init(|| collect_identifiers_for_source_file(self))
            .keys()
            .contains(name)
    }

    pub fn file_name(&self) -> &str {
        &self.parse_options.file_name
    }

    pub fn path(&self) -> &Path {
        &self.parse_options.path
    }

    #[inline]
    pub fn imports(&self) -> &[P<'db, Node<'db>>] {
        self.imports.get()
    }

    #[inline]
    pub fn set_imports(&self, imports: Vec<P<'db, Node<'db>>>) {
        self.imports.set(alloc_vec(self.db, imports));
    }

    #[inline]
    pub fn comment_directives(&self) -> &[CommentDirective] {
        self.comments.get().map_or(&[], |comments| &comments.directives)
    }

    pub fn set_source_comments(&self, pragmas: Vec<Pragma>, directives: &[CommentDirective]) {
        if pragmas.is_empty() && directives.is_empty() {
            return;
        }
        let comments =
            SourceComments { pragmas: pragmas.into_boxed_slice(), directives: directives.into() };
        assert!(self.comments.set(Arc::new(comments)).is_ok(), "source comments already set");
    }

    #[inline]
    pub fn lazy_lists(&self) -> &[P<'db, crate::lazylist::LazyNodeList<'db>>] {
        self.lazy_lists.get()
    }

    #[inline]
    pub fn set_lazy_lists(&self, lazy_lists: &[P<'db, crate::lazylist::LazyNodeList<'db>>]) {
        self.lazy_lists.set(alloc_slice(self.db, lazy_lists));
    }

    pub fn diagnostics(&self) -> &[P<'db, Diagnostic<'db>>] {
        self.diagnostics.get()
    }

    pub fn set_diagnostics(&self, diags: &[P<'db, Diagnostic<'db>>]) {
        self.diagnostics.set(alloc_slice(self.db, diags));
    }

    pub fn js_diagnostics(&self) -> &[P<'db, Diagnostic<'db>>] {
        self.js_diagnostics.get()
    }

    pub fn set_js_diagnostics(&self, diags: &[P<'db, Diagnostic<'db>>]) {
        self.js_diagnostics.set(alloc_slice(self.db, diags));
    }

    pub fn jsdoc_diagnostics(&self) -> &[P<'db, Diagnostic<'db>>] {
        self.jsdoc_diagnostics.get()
    }

    pub fn set_jsdoc_diagnostics(&self, diags: &[P<'db, Diagnostic<'db>>]) {
        self.jsdoc_diagnostics.set(alloc_slice(self.db, diags));
    }

    /// Stores the `JSDoc` the parser attached while parsing. The parser calls it once per file, after
    /// `set_has_lazy_jsdoc`, which decides which map holds the entries.
    pub fn set_jsdoc_cache(&self, cache: FxHashMap<P<'db, Node<'db>>, &'db [P<'db, Node<'db>>]>) {
        if self.has_lazy_jsdoc.get() {
            let mut lazy = self.lazy_jsdoc_cache.write().unwrap();
            assert!(lazy.is_empty(), "SourceFile JSDoc cache set twice");
            *lazy = cache;
        } else {
            let set = self.jsdoc_cache.set(cache);
            assert!(set.is_ok(), "SourceFile JSDoc cache set twice");
        }
    }

    /// The `JSDoc` the parser attached to `n` in a file without lazy `JSDoc`. No lock: the map is set once,
    /// before the file is shared.
    #[inline]
    fn parsed_jsdoc(&self, n: P<'db, Node<'db>>) -> &'db [P<'db, Node<'db>>] {
        self.jsdoc_cache.get().and_then(|cache| cache.get(&n)).copied().unwrap_or(&[])
    }

    pub fn set_has_lazy_jsdoc(&self, lazy: bool) {
        self.has_lazy_jsdoc.set(lazy);
    }

    fn resolve_jsdoc(&self, n: P<'db, Node<'db>>) -> &'db [P<'db, Node<'db>>] {
        let Some(parse) = PARSE_JSDOC_FOR_NODE.get() else {
            panic!(
                "resolveJSDoc called but parseJSDocForNode is not registered; ensure the parser package is imported"
            );
        };
        // Fast path: check cache under read lock
        {
            let cache = self.lazy_jsdoc_cache.read().unwrap();
            if let Some(&jsdocs) = cache.get(&n) {
                return jsdocs;
            }
        }
        // Slow path: parse and cache under write lock
        let mut cache = self.lazy_jsdoc_cache.write().unwrap();
        // Double-check after acquiring write lock
        if let Some(&jsdocs) = cache.get(&n) {
            return jsdocs;
        }
        let jsdocs = parse(self, n);
        cache.insert(n, jsdocs);
        jsdocs
    }

    pub fn bind_diagnostics(&self) -> &[P<'db, Diagnostic<'db>>] {
        self.bind_diagnostics.get()
    }

    pub fn set_bind_diagnostics(&self, diags: &[P<'db, Diagnostic<'db>>]) {
        self.bind_diagnostics.set(alloc_slice(self.db, diags));
    }

    pub(crate) fn for_each_child<V: FnMut(P<'db, Node<'db>>) -> bool + ?Sized>(
        &self,
        v: &mut V,
    ) -> bool {
        visit_node_list(v, Some(self.statements)) || visit(v, Some(self.end_of_file_token))
    }

    pub(crate) fn visit_each_child(
        &self,
        node: P<'db, Node<'db>>,
        v: &mut impl ChildVisitor<'db>,
    ) -> P<'db, Node<'db>> {
        let statements = required_child(v.visit_top_level_statements_hooked(Some(self.statements)));
        let end_of_file_token = required_child(v.visit_token_hooked(Some(self.end_of_file_token)));
        v.factory().update_source_file(node, statements, end_of_file_token)
    }

    pub fn is_js(&self) -> bool {
        is_source_file_js(self.as_p())
    }

    fn copy_from(&self, other: &SourceFile<'db>) {
        // Do not copy fields set by NewSourceFile (Text, FileName, Path, or Statements)
        if let Some(info) = other.content_mapper_info.get() {
            self.content_mapper_info.set(Arc::clone(info)).unwrap();
        }
        if other.tree_reclaimable() {
            self.mark_tree_reclaimable();
        }
        self.text_has_lone_surrogates.set(other.text_has_lone_surrogates.get());
        self.language_variant.set(other.language_variant.get());
        self.script_kind.set(other.script_kind.get());
        self.is_declaration_file.set(other.is_declaration_file.get());
        self.uses_uri_style_node_core_modules.set(other.uses_uri_style_node_core_modules.get());
        self.imports.set(other.imports.get());
        self.module_augmentations.set(other.module_augmentations.get());
        self.ambient_module_names.set(other.ambient_module_names.get());
        if let Some(comments) = other.comments.get() {
            assert!(self.comments.set(Arc::clone(comments)).is_ok());
        }
        self.referenced_files.set(other.referenced_files.get());
        self.type_reference_directives.set(other.type_reference_directives.get());
        self.lib_reference_directives.set(other.lib_reference_directives.get());
        self.has_expando_assignments.set(other.has_expando_assignments.get());
        self.common_js_module_indicator.set(other.common_js_module_indicator.get());
        self.external_module_indicator.set(other.external_module_indicator.get());
        let node = self.as_node();
        node.flags.set(node.flags.get() | other.as_node().flags.get());
    }

    pub(crate) fn clone_node(
        &self,
        node: P<'db, Node<'db>>,
        f: &NodeFactory<'db>,
    ) -> P<'db, Node<'db>> {
        let updated = f.new_source_file(
            self.parse_options.clone(),
            self.text,
            self.statements,
            self.end_of_file_token,
        );
        let new_file = updated.as_source_file();
        new_file.copy_from(self);
        clone_node(updated, node, f)
    }

    /// `ecma_line_map().len()` without computing and keeping the map when it does not exist yet (the
    /// `--extendedDiagnostics` line count would otherwise build every file's map at the end of the run).
    pub fn ecma_line_count(&self) -> usize {
        if let Some(m) = self.ecma_line_map.get() {
            return m.len();
        }
        tsrs_core::count_ecma_line_starts(self.text)
    }

    pub fn ecma_line_map(&self) -> &[u32] {
        self.ecma_line_map.get_or_init(|| compute_ecma_line_starts(self.text).into_boxed_slice())
    }

    pub fn is_bound(&self) -> bool {
        self.is_bound.load(Ordering::Acquire)
    }

    /// A checked module that no other file refers to or can reach through its declarations.
    /// Only its designated checker reads the tree during the single-pass check.
    pub fn is_check_leaf(&self) -> bool {
        // Relaxed: written before the checker threads of the pass are spawned, which orders it before their reads.
        self.check_leaf.load(Ordering::Relaxed) != 0
    }

    /// tsrs-only: whether this check leaf's export table had an entry when it was classified (it cannot change after
    /// binding). Scans that skip the leaf read this instead of the table after retirement.
    pub fn check_leaf_has_exports(&self) -> bool {
        // Relaxed: see `is_check_leaf`.
        self.check_leaf.load(Ordering::Relaxed) == CHECK_LEAF | CHECK_LEAF_EXPORTS
    }

    /// Mark a file subject to the single-pass policy before publishing it.
    /// Reclassifying a file as a non-leaf cannot revoke this property.
    pub fn mark_tree_reclaimable(&self) {
        // Relaxed: file publication orders this write before readers.
        self.tree_reclaimable.store(true, Ordering::Relaxed);
    }

    pub fn tree_reclaimable(&self) -> bool {
        // Relaxed: the flag is set before publication and never cleared.
        self.tree_reclaimable.load(Ordering::Relaxed)
    }

    pub fn set_check_leaf(&self, leaf: bool, has_exports: bool) {
        let state = match (leaf, has_exports) {
            (false, _) => 0,
            (true, false) => CHECK_LEAF,
            (true, true) => CHECK_LEAF | CHECK_LEAF_EXPORTS,
        };
        // Relaxed: see `is_check_leaf`.
        self.check_leaf.store(state, Ordering::Relaxed);
    }

    // GetPositionMap returns the PositionMap for this source file, computing it lazily.
    pub fn get_position_map(&self) -> &PositionMap {
        self.indexes().position_map.get_or_init(|| {
            if self.text_has_lone_surrogates.get() {
                compute_js_string_position_map(self.text)
            } else {
                compute_position_map(self.text)
            }
        })
    }

    pub fn bind_once(&self, bind: impl FnOnce()) {
        self.bind_once.call_once(|| {
            self.publication.bind(bind);
            self.is_bound.store(true, Ordering::Release);
        });
    }

    // Getters mirroring Go's exported fields.

    pub fn language_variant(&self) -> LanguageVariant {
        self.language_variant.get()
    }
    pub fn script_kind(&self) -> ScriptKind {
        self.script_kind.get()
    }
    pub fn is_declaration_file(&self) -> bool {
        self.is_declaration_file.get()
    }
    pub fn uses_uri_style_node_core_modules(&self) -> Tristate {
        self.uses_uri_style_node_core_modules.get()
    }

    pub fn module_augmentations(&self) -> &'db [P<'db, Node<'db>>] {
        self.module_augmentations.get()
    }
    pub fn ambient_module_names(&self) -> &'db [&'db str] {
        self.ambient_module_names.get()
    }

    #[inline]
    pub fn reparsed_clones(&self) -> &[P<'db, Node<'db>>] {
        self.reparsed_clones.get()
    }

    #[inline]
    pub fn set_reparsed_clones(&self, reparsed_clones: &[P<'db, Node<'db>>]) {
        self.reparsed_clones.set(alloc_slice(self.db, reparsed_clones));
    }
    pub fn pragmas(&self) -> &[Pragma] {
        self.comments.get().map_or(&[], |comments| &comments.pragmas)
    }
    #[inline]
    pub fn referenced_files(&self) -> &[P<'db, FileReference>] {
        self.referenced_files.get()
    }

    #[inline]
    pub fn set_referenced_files(&self, referenced_files: Vec<P<'db, FileReference>>) {
        self.referenced_files.set(alloc_vec(self.db, referenced_files));
    }
    #[inline]
    pub fn type_reference_directives(&self) -> &[P<'db, FileReference>] {
        self.type_reference_directives.get()
    }

    #[inline]
    pub fn set_type_reference_directives(
        &self,
        type_reference_directives: Vec<P<'db, FileReference>>,
    ) {
        self.type_reference_directives.set(alloc_vec(self.db, type_reference_directives));
    }
    #[inline]
    pub fn lib_reference_directives(&self) -> &[P<'db, FileReference>] {
        self.lib_reference_directives.get()
    }

    #[inline]
    pub fn set_lib_reference_directives(
        &self,
        lib_reference_directives: Vec<P<'db, FileReference>>,
    ) {
        self.lib_reference_directives.set(alloc_vec(self.db, lib_reference_directives));
    }
    pub fn check_js_directive(&self) -> Option<&CheckJsDirective> {
        self.check_js_directive.get()
    }
    pub fn set_check_js_directive(&self, directive: CheckJsDirective) {
        assert!(self.check_js_directive.set(directive).is_ok(), "check JS directive already set");
    }

    pub fn common_js_module_indicator(&self) -> Option<P<'db, Node<'db>>> {
        self.common_js_module_indicator.get()
    }
    pub fn external_module_indicator(&self) -> Option<P<'db, Node<'db>>> {
        self.external_module_indicator.get()
    }
    pub fn symbol_count(&self) -> usize {
        self.symbol_count.get()
    }
    #[inline]
    pub fn pattern_ambient_modules(&self) -> &[P<'db, PatternAmbientModule<'db>>] {
        self.pattern_ambient_modules.get()
    }

    #[inline]
    pub fn set_pattern_ambient_modules(
        &self,
        pattern_ambient_modules: &[P<'db, PatternAmbientModule<'db>>],
    ) {
        self.pattern_ambient_modules.set(alloc_slice(self.db, pattern_ambient_modules));
    }
    pub fn global_exports(&self) -> Option<P<'db, SymbolTable<'db>>> {
        self.global_exports.get()
    }
    pub fn symbol(&self) -> Option<P<'db, Symbol<'db>>> {
        self.declaration_base.symbol.get()
    }
    pub fn locals(&self) -> Option<P<'db, SymbolTable<'db>>> {
        self.locals_container_base.locals.get()
    }
    pub fn statements(&self) -> P<'db, NodeList<'db>> {
        self.statements
    }
}

impl HasFileName for SourceFile<'_> {
    fn file_name(&self) -> &str {
        SourceFile::file_name(self)
    }
    fn path(&self) -> &Path {
        SourceFile::path(self)
    }
}

impl<'db> Node<'db> {
    /// The file handle published by the factory before the creation hook.
    #[inline]
    pub fn as_source_file_p(&self) -> P<'db, SourceFile<'db>> {
        self.as_source_file().as_p()
    }
}

fn collect_identifiers_for_source_file<'db>(source_file: &SourceFile<'db>) -> Set<&'db str> {
    fn collect<'db>(node: P<'db, Node<'db>>, identifiers: &mut Set<&'db str>) -> bool {
        match node.kind() {
            Kind::Identifier
            | Kind::PrivateIdentifier
            | Kind::StringLiteral
            | Kind::NumericLiteral
            | Kind::BigIntLiteral
            | Kind::NoSubstitutionTemplateLiteral => {
                identifiers.add(node.text());
            }
            _ => {}
        }
        node.for_each_child(&mut |child| collect(child, identifiers));
        false
    }

    let mut identifiers: Set<&'db str> = Set::default();
    collect(source_file.as_node(), &mut identifiers);
    identifiers
}

impl<'db> NodeFactory<'db> {
    pub fn update_source_file(
        &self,
        node: P<'db, Node<'db>>,
        statements: P<'db, NodeList<'db>>,
        end_of_file_token: P<'db, Node<'db>>,
    ) -> P<'db, Node<'db>> {
        let file = node.as_source_file();
        if statements != file.statements || end_of_file_token != file.end_of_file_token {
            let updated = self.new_source_file(
                file.parse_options.clone(),
                file.text,
                statements,
                end_of_file_token,
            );
            updated.as_source_file().copy_from(file);
            return update_node(updated, node, self);
        }
        node
    }
}

// ast.go:2441
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct TokenCacheKey<'db> {
    parent: P<'db, Node<'db>>,
    loc: TextRange,
}

impl<'db> SourceFile<'db> {
    // ast.go:2909
    pub fn get_or_create_token(
        &self,
        kind: Kind,
        pos: u32,
        end: u32,
        parent: P<'db, Node<'db>>,
        flags: TokenFlags,
    ) -> P<'db, Node<'db>> {
        let mut token_cache = self.indexes().token_cache.lock().unwrap();
        let loc = TextRange::new(pos, end);
        let key = TokenCacheKey { parent, loc };
        match token_cache.entry(key) {
            Entry::Occupied(entry) => {
                let token = *entry.get();
                assert!(
                    token.kind() == kind,
                    "Token cache mismatch: {:?} != {:?}",
                    token.kind(),
                    kind
                );
                token
            }
            Entry::Vacant(entry) => {
                assert!(
                    !parent.flags().intersects(NodeFlags::Reparsed),
                    "Cannot create token from reparsed node of kind {:?}",
                    parent.kind()
                );
                let token = create_token(kind, self, pos, end, flags);
                token.set_loc(self.db, loc);
                token.set_parent(Some(parent));
                entry.insert(token);
                token
            }
        }
    }
}

impl<'db> SourceFile<'db> {
    // ast.go:2973
    pub fn get_declaration_map(&self) -> &FxHashMap<String, Vec<P<'db, Node<'db>>>> {
        if let Some(m) = self.indexes.get().and_then(|indexes| indexes.declaration_map.get()) {
            return m;
        }
        self.indexes().declaration_map.get_or_init(|| self.compute_declaration_map())
    }

    fn api_indexes(&self) -> &ApiFileIndexes<'db> {
        self.indexes().api.get_or_init(Box::default)
    }

    /// Independent graphs can own equivalent parses. Their compiler IDs
    /// stay distinct while clients see the same ID for a live file version.
    pub fn api_node_id(&self) -> NodeId {
        *self.api_version().source_id.get_or_init(|| crate::get_node_id(self.as_node()))
    }
    pub fn set_api_version(&self, version: Arc<ApiFileVersion>) {
        version.symbol_ids.get_or_init(Default::default);
        assert!(self.api_indexes().version.set(version).is_ok());
    }
    pub fn has_shared_api_version(&self) -> bool {
        self.api_version().symbol_ids.get().is_some()
    }
    pub fn api_version(&self) -> &Arc<ApiFileVersion> {
        self.api_indexes().version.get_or_init(Arc::default)
    }

    /// The file owns the index. No cache entry can keep its own region alive.
    pub fn get_or_compute_api_node_index(
        &self,
        compute: impl FnOnce() -> Vec<Option<P<'db, Node<'db>>>>,
    ) -> &ApiNodeIndex<'db> {
        let slot = &self.api_indexes().nodes;
        if let Some(index) = slot.get() {
            return index;
        }
        slot.get_or_init(|| ApiNodeIndex { nodes: compute(), ..Default::default() })
    }

    // Go `GetOrComputeData(sourceFileSymbolIndexKey, ...)`: the API's file-owned symbols by id, computed once.
    pub fn get_or_compute_api_symbol_index(
        &self,
        compute: impl FnOnce() -> ApiSymbolIndex<'db>,
    ) -> &ApiSymbolIndex<'db> {
        let slot = &self.api_indexes().symbols;
        if let Some(m) = slot.get() {
            return m;
        }
        slot.get_or_init(compute)
    }

    // ast.go:2982
    fn compute_declaration_map(&self) -> FxHashMap<String, Vec<P<'db, Node<'db>>>> {
        fn add_declaration<'db>(
            result: &mut FxHashMap<String, Vec<P<'db, Node<'db>>>>,
            declaration: P<'db, Node<'db>>,
        ) {
            let name = get_declaration_name(declaration);
            if !name.is_empty() {
                result.entry(name).or_default().push(declaration);
            }
        }

        fn visit<'db>(
            result: &mut FxHashMap<String, Vec<P<'db, Node<'db>>>>,
            node: P<'db, Node<'db>>,
        ) -> bool {
            match node.kind() {
                Kind::FunctionDeclaration
                | Kind::FunctionExpression
                | Kind::MethodDeclaration
                | Kind::MethodSignature => {
                    let declaration_name = get_declaration_name(node);
                    if !declaration_name.is_empty() {
                        let declarations = result.entry(declaration_name).or_default();
                        let last_declaration = declarations.last().copied();
                        // Check whether this declaration belongs to an "overload group".
                        if let Some(last_declaration) = last_declaration
                            .filter(|l| node.parent() == l.parent() && node.symbol() == l.symbol())
                        {
                            // Overwrite the last declaration if it was an overload and this one is an implementation.
                            if node.body().is_some() && last_declaration.body().is_none() {
                                *declarations.last_mut().unwrap() = node;
                            }
                        } else {
                            declarations.push(node);
                        }
                    }
                    node.for_each_child(&mut |c| visit(result, c));
                }
                Kind::ClassDeclaration
                | Kind::ClassExpression
                | Kind::InterfaceDeclaration
                | Kind::TypeAliasDeclaration
                | Kind::EnumDeclaration
                | Kind::ModuleDeclaration
                | Kind::ImportEqualsDeclaration
                | Kind::ImportClause
                | Kind::NamespaceImport
                | Kind::GetAccessor
                | Kind::SetAccessor
                | Kind::TypeLiteral => {
                    add_declaration(result, node);
                    node.for_each_child(&mut |c| visit(result, c));
                }
                Kind::ImportSpecifier | Kind::ExportSpecifier => {
                    if node.property_name().is_some() {
                        add_declaration(result, node);
                    }
                }
                Kind::Parameter | Kind::VariableDeclaration | Kind::BindingElement => {
                    // Only consider parameter properties
                    if node.kind() == Kind::Parameter
                        && !has_syntactic_modifier(node, ModifierFlags::ParameterPropertyModifier)
                    {
                        return false;
                    }
                    if let Some(name) = node.name() {
                        if is_binding_pattern(name) {
                            name.for_each_child(&mut |c| visit(result, c));
                        } else {
                            if let Some(initializer) = node.initializer() {
                                visit(result, initializer);
                            }
                            add_declaration(result, node);
                        }
                    }
                }
                Kind::EnumMember | Kind::PropertyDeclaration | Kind::PropertySignature => {
                    add_declaration(result, node);
                }
                Kind::ExportDeclaration => {
                    // Handle named exports case e.g.:
                    //    export {a, b as B} from "mod";
                    if let Some(export_clause) = node.as_export_declaration().export_clause {
                        if is_named_exports(export_clause) {
                            for &element in export_clause.elements() {
                                visit(result, element);
                            }
                        } else {
                            visit(result, export_clause.name().unwrap());
                        }
                    }
                }
                Kind::ImportDeclaration => {
                    if let Some(import_clause) = node.as_import_declaration().import_clause {
                        // Handle default import case e.g.:
                        //    import d from "mod";
                        if let Some(name) = import_clause.name() {
                            add_declaration(result, name);
                        }
                        // Handle named bindings in imports e.g.:
                        //    import * as NS from "mod";
                        //    import {a, b as B} from "mod";
                        if let Some(named_bindings) =
                            import_clause.as_import_clause().named_bindings
                        {
                            if named_bindings.kind() == Kind::NamespaceImport {
                                add_declaration(result, named_bindings);
                            } else {
                                for &element in named_bindings.elements() {
                                    visit(result, element);
                                }
                            }
                        }
                    }
                }
                Kind::BinaryExpression => {
                    if matches!(
                        get_assignment_declaration_kind(node),
                        JSDeclarationKind::ExportsProperty
                            | JSDeclarationKind::ThisProperty
                            | JSDeclarationKind::Property
                    ) {
                        add_declaration(result, node);
                    }
                    node.for_each_child(&mut |c| visit(result, c));
                }
                _ => {
                    node.for_each_child(&mut |c| visit(result, c));
                }
            }
            false
        }

        let mut result: FxHashMap<String, Vec<P<'db, Node<'db>>>> = FxHashMap::default();

        self.as_node().for_each_child(&mut |c| visit(&mut result, c));
        result
    }
}

// ast.go:2940
// `kind` should be a token kind.
// Go keeps one lazily created factory per file (`tokenFactory`); a NodeFactory handle is not `Sync`, and a factory
// carries no state that tokens observe, so each call uses a fresh default factory.
fn create_token<'db>(
    kind: Kind,
    file: &SourceFile<'db>,
    pos: u32,
    end: u32,
    flags: TokenFlags,
) -> P<'db, Node<'db>> {
    let token_factory = NodeFactory::fresh(file.db);
    let text =
        tsrs_core::stringutil::slice_go_text_static(file.db, file.text, pos as usize, end as usize);
    match kind {
        Kind::NumericLiteral => token_factory.new_numeric_literal(text, flags),
        Kind::BigIntLiteral => token_factory.new_big_int_literal(text, flags),
        Kind::StringLiteral => token_factory.new_string_literal(text, flags),
        Kind::JsxText | Kind::JsxTextAllWhiteSpaces => {
            token_factory.new_jsx_text(text, kind == Kind::JsxTextAllWhiteSpaces)
        }
        Kind::RegularExpressionLiteral => token_factory.new_regular_expression_literal(text, flags),
        Kind::NoSubstitutionTemplateLiteral => {
            token_factory.new_no_substitution_template_literal(text, flags)
        }
        Kind::TemplateHead => token_factory.new_template_head(text, "" /*rawText*/, flags),
        Kind::TemplateMiddle => token_factory.new_template_middle(text, "" /*rawText*/, flags),
        Kind::TemplateTail => token_factory.new_template_tail(text, "" /*rawText*/, flags),
        Kind::Identifier => token_factory.new_identifier(text),
        Kind::PrivateIdentifier => token_factory.new_private_identifier(text),
        _ => token_factory.new_token(kind), // Punctuation and keywords
    }
}

pub trait SourceFileLike {
    fn text(&self) -> &str;
    fn ecma_line_map(&self) -> &[u32];
}

impl SourceFileLike for SourceFile<'_> {
    fn text(&self) -> &str {
        self.text
    }
    fn ecma_line_map(&self) -> &[u32] {
        SourceFile::ecma_line_map(self)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CommentRange {
    pub text_range: TextRange,
    pub kind: Kind,
    pub has_trailing_new_line: bool,
}

impl CommentRange {
    #[inline]
    pub fn pos(&self) -> u32 {
        self.text_range.pos().expect_source("comments have source positions")
    }
    #[inline]
    pub fn end(&self) -> u32 {
        self.text_range.end().expect_source("comments have source positions")
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FileReference {
    pub text_range: TextRange,
    pub file_name: String,
    pub resolution_mode: ResolutionMode,
    pub preserve: bool,
}

impl FileReference {
    #[inline]
    pub fn pos(&self) -> u32 {
        self.text_range.pos().expect_source("file references have source positions")
    }
    #[inline]
    pub fn end(&self) -> u32 {
        self.text_range.end().expect_source("file references have source positions")
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PragmaArgument {
    pub text_range: TextRange,
    pub name: String,
    pub value: String,
}

#[derive(Clone, Debug)]
pub struct Pragma {
    pub comment_range: CommentRange,
    pub name: String,
    pub args: FxHashMap<String, PragmaArgument>,
}

pub type PragmaKindFlags = u8;

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PragmaArgumentSpecification<'db> {
    name: &'db str,
    optional: bool,
    capture_span: bool,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PragmaSpecification<'db> {
    args: &'db [PragmaArgumentSpecification<'db>],
    kind: PragmaKindFlags,
}

// Hand-written visitor implementations for nodes with runtime-dependent
// child ordering. Generated code in generated.rs delegates to these.

pub(crate) fn for_each_child_jsdoc_parameter_or_property_tag<
    'db,
    V: FnMut(P<'db, Node<'db>>) -> bool + ?Sized,
>(
    node: &JSDocParameterOrPropertyTag<'db>,
    v: &mut V,
) -> bool {
    v(node.tag_name())
        || (node.is_name_first && (v(node.name) || visit(v, node.type_expression)))
        || (!node.is_name_first && (visit(v, node.type_expression) || v(node.name)))
        || visit_node_list(v, node.comment())
}

pub(crate) fn visit_each_child_jsdoc_parameter_or_property_tag<'db>(
    node: &JSDocParameterOrPropertyTag<'db>,
    n: P<'db, Node<'db>>,
    v: &mut impl ChildVisitor<'db>,
) -> P<'db, Node<'db>> {
    let tag_name = v.visit_node_hooked(Some(node.tag_name()));
    let (name, type_expression);
    if node.is_name_first {
        name = v.visit_node_hooked(Some(node.name));
        type_expression = v.visit_node_hooked(node.type_expression);
    } else {
        type_expression = v.visit_node_hooked(node.type_expression);
        name = v.visit_node_hooked(Some(node.name));
    }
    let tag_name = required_child(tag_name);
    let name = required_child(name);
    let comment = v.visit_nodes_hooked(node.comment());
    v.factory().update_jsdoc_parameter_or_property_tag(
        n,
        tag_name,
        name,
        node.is_bracketed,
        type_expression,
        node.is_name_first,
        comment,
    )
}

impl NodeFactory<'_> {
    #[expect(
        clippy::unused_self,
        reason = "The factory keeps the same instance API for node construction, hooks and arena lifecycle operations."
    )]
    pub fn release_arenas(&self) {}
}

// Like identifiers, short literals can borrow a suffix of their source range.
// Six bits hold the byte length, the seventh remembers a single quote.
// An escaped string or a normalized number already has its own spelling.
type LiteralLink<'db, T> = tsrs_core::ptr::DeferredLink<'db, IdentifierSourceData<'db>, T>;
const SINGLE_QUOTE: u8 = 1 << 6;

impl<'db> ParsedNodeFactory<'_, 'db> {
    #[inline]
    pub fn source_literal(
        &self,
        source: IdentifierSource<'db>,
        kind: Kind,
        text: &'db str,
        flags: TokenFlags,
    ) -> P<'db, Node<'db>> {
        assert!(matches!(kind, Kind::StringLiteral | Kind::NumericLiteral));
        let string = kind == Kind::StringLiteral;
        let flags = flags
            & if string { TokenFlags::StringLiteralFlags } else { TokenFlags::NumericLiteralFlags };
        tsrs_core::shared_graph!(
            {
                let _ = source;
            },
            {
                if text.len() < usize::from(SINGLE_QUOTE)
                    && (flags.is_empty() || (string && flags == TokenFlags::SingleQuote))
                    && let Some(file) = source.0
                    && let Some(end) = self.loc.end().source_offset()
                    && let Some(end) = (end as usize).checked_sub(usize::from(string))
                    && end <= file.text.len()
                    && text.len() <= end
                    && std::ptr::eq(
                        file.text.as_ptr().wrapping_add(end - text.len()),
                        text.as_ptr(),
                    )
                {
                    let factory = self.factory;
                    factory.text_count.set(factory.text_count.get() + 1);
                    let tag = text.len() as u8 | if flags.is_empty() { 0 } else { SINGLE_QUOTE };
                    let markers = OwnedCell::new(tag << 1);
                    let id = AtomicU32::new(0);
                    let slots = if string {
                        NodeLinks::StringLiteral(markers, kind, id, LiteralLink::new(file))
                    } else {
                        NodeLinks::NumericLiteral(markers, kind, id, LiteralLink::new(file))
                    };
                    let fields = node_fields(self.loc, self.flags);
                    let wide = fields.loc.get() == WIDE;
                    let n = Node::from_parts(fields, slots);
                    let node = factory.local.alloc_dropless(n);
                    if wide {
                        node.set_long_location(factory.db, self.loc);
                    }
                    return factory.created(node);
                }
            }
        );
        if string {
            self.new_string_literal(text, flags)
        } else {
            self.new_numeric_literal(text, flags)
        }
    }
}

impl<'db> Node<'db> {
    #[inline]
    pub(crate) fn slots(&self) -> &NodeLinks<'db> {
        &self.slots
    }

    // Read the end before the slot. A move publishes a complete record
    // before changing the range, so a new end never selects the old link.
    #[inline]
    fn literal_source<T>(
        &self,
        link: &LiteralLink<'db, T>,
        quoted: bool,
    ) -> Result<&'db T, (crate::Db<'db>, &'db str, TokenFlags)> {
        let end = self.end();
        // Acquire pairs with set_loc's Release fence if this read sees the new end.
        std::sync::atomic::fence(Ordering::Acquire);
        let file = match link.get() {
            Ok(record) => return Ok(record),
            Err(source) => source,
        };
        let tag = self.markers() >> 1;
        let len = usize::from(tag & (SINGLE_QUOTE - 1));
        let end = end.expect_source("a source literal has an end") as usize - usize::from(quoted);
        let flags =
            if tag & SINGLE_QUOTE == 0 { TokenFlags::None } else { TokenFlags::SingleQuote };
        Err((file.db, &file.text[end - len..end], flags))
    }

    #[inline]
    fn literal_text(&self) -> &'db str {
        match &self.slots {
            NodeLinks::StringLiteral(_, _, _, link) => match self.literal_source(link, true) {
                Ok(v) => v.text(),
                Err((_, text, _)) => text,
            },
            NodeLinks::NumericLiteral(_, _, _, link) => match self.literal_source(link, false) {
                Ok(v) => v.text(),
                Err((_, text, _)) => text,
            },
            _ => unreachable!("expected literal data"),
        }
    }

    /// Read literal flags without asking for a separately allocated payload.
    #[inline]
    pub fn literal_token_flags(&self) -> TokenFlags {
        match &self.slots {
            NodeLinks::StringLiteral(_, _, _, link) => {
                if let Ok(data) = link.get() {
                    return data.token_flags();
                }
                if self.markers() & (SINGLE_QUOTE << 1) == 0 {
                    TokenFlags::None
                } else {
                    TokenFlags::SingleQuote
                }
            }
            NodeLinks::NumericLiteral(_, _, _, link) => {
                link.get().map_or(TokenFlags::None, NumericLiteral::token_flags)
            }
            _ => self.literal_like_data().expect("expected a literal").token_flags(),
        }
    }
    pub(crate) fn resolve_string_literal(
        &self,
        link: &LiteralLink<'db, StringLiteral<'db>>,
    ) -> &'db StringLiteral<'db> {
        match self.literal_source(link, true) {
            Ok(record) => record,
            Err((db, text, flags)) => tsrs_core::shared_graph!(
                {
                    let _ = (db, text, flags);
                    unreachable!("shared graphs store complete literal records")
                },
                link.publish(P::new(
                    db,
                    StringLiteral {
                        literal_like_node_base: LiteralLikeNodeBase {
                            text,
                            token_flags: OwnedCell::new(flags)
                        }
                    }
                ))
            ),
        }
    }

    pub(crate) fn resolve_numeric_literal(
        &self,
        link: &LiteralLink<'db, NumericLiteral<'db>>,
    ) -> &'db NumericLiteral<'db> {
        match self.literal_source(link, false) {
            Ok(record) => record,
            Err((db, text, flags)) => tsrs_core::shared_graph!(
                {
                    let _ = (db, text, flags);
                    unreachable!("shared graphs store complete literal records")
                },
                link.publish(P::new(
                    db,
                    NumericLiteral {
                        literal_like_node_base: LiteralLikeNodeBase {
                            text,
                            token_flags: OwnedCell::new(flags)
                        }
                    }
                ))
            ),
        }
    }
}
