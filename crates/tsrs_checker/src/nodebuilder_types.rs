//! Non-function declarations of nodebuilder.go, nodebuilderimpl.go and nodebuilderscopes.go (the node builder data
//! model). See docs/CHECKER.md, "Node builder".

use tsrs_ast::NodeFactory;
use tsrs_core::collections::{CopyOnWriteMap, CopyOnWriteSet};
use tsrs_core::tspath::Path;

use crate::*;
use std::rc::Rc;

// nodebuilder.go

/// Reverse lookup shared by a builder and its caller for one print request.
pub type IdentifierSymbols<'db> = Rc<RefCell<FxHashMap<P<'db, Node<'db>>, P<'db, Symbol<'db>>>>>;

/// Go `NodeBuilder`: the public entry points (`TypeToTypeNode`, `SymbolToEntityName`, …) that push/pop a
/// `NodeBuilderContext` around a `NodeBuilderImpl` call.
///
/// A print request owns its builder. A declaration resolver reuses one builder
/// for its request and pushes a context for each serialization.
pub struct NodeBuilder<'db, 'cx> {
    pub(crate) impl_: Rc<NodeBuilderImpl<'db, 'cx>>,
    pub(crate) verbosity: Cell<Option<P<'cx, VerbosityContext>>>, // nil for non-hover callers
}

// nodebuilderimpl.go

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct CompositeSymbolIdentity {
    pub(crate) is_constructor_node: bool,
    pub(crate) symbol_id: SymbolId,
    pub(crate) node_id: NodeId,
}

/// Go `TrackedSymbolArgs` (`*TrackedSymbolArgs`, built once by a composite literal and never compared by identity):
/// a value here.
#[derive(Clone, Copy)]
pub struct TrackedSymbolArgs<'db> {
    pub(crate) symbol: P<'db, Symbol<'db>>,
    pub(crate) enclosing_declaration: Option<P<'db, Node<'db>>>,
    pub(crate) meaning: SymbolFlags,
}

/// Cached serialization shared with a caller while symbol tracking can re-enter the builder.
pub struct SerializedTypeEntry<'db> {
    pub(crate) node: Option<P<'db, Node<'db>>>, // Go stores the (possibly nil) result of the transform
    pub(crate) truncating: bool,
    pub(crate) added_length: usize,
    pub(crate) tracked_symbols: Vec<TrackedSymbolArgs<'db>>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct CompositeTypeCacheIdentity {
    pub(crate) type_id: TypeId,
    pub(crate) flags: Flags,
    pub(crate) internal_flags: InternalFlags,
    pub(crate) infer_type_parameters: CacheHashKey,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ModuleSpecifierResult<'db, 'cx> {
    pub(crate) specifier: ModuleSpecifier<'db>,
    pub(crate) import_attributes_type: Option<P<'cx, Type<'db, 'cx>>>,
}

/// A module name normally comes from a literal or generated text. When there is
/// no enclosing file the name belongs to the source file itself.
#[derive(Clone, Copy, Debug)]
pub(crate) enum ModuleSpecifier<'db> {
    Text(&'db str),
    File(P<'db, SourceFile<'db>>),
}

impl Default for ModuleSpecifier<'_> {
    fn default() -> Self {
        Self::Text("")
    }
}

impl std::ops::Deref for ModuleSpecifier<'_> {
    type Target = str;

    fn deref(&self) -> &str {
        match self {
            Self::Text(text) => text,
            Self::File(file) => file.file_name(),
        }
    }
}

/// Go `NodeBuilderContext`: the per-call state of a node builder invocation.
///
/// Handled as `Rc<NodeBuilderContext>` (Go swaps `b.impl.ctx` pointers, `SymbolTrackerImpl` and the
/// `cloneNodeBuilderContext` restore closure hold it); every field Go assigns is a `Cell`/`RefCell`. Build
/// with `NodeBuilderContext { …, ..NodeBuilderContext::new(tracker) }`.
pub struct NodeBuilderContext<'db, 'cx> {
    pub(crate) tracker: RefCell<Rc<SymbolTrackerImpl<'db, 'cx>>>,
    pub(crate) approximate_length: Cell<usize>,
    pub(crate) max_truncation_length: Cell<usize>,
    pub(crate) encountered_error: Cell<bool>,
    pub(crate) truncating: Cell<bool>,
    pub(crate) reported_diagnostic: Cell<bool>,
    pub(crate) flags: Cell<Flags>,
    pub(crate) internal_flags: Cell<InternalFlags>,
    pub(crate) depth: Cell<usize>,
    pub(crate) max_expansion_depth: Cell<Option<usize>>,
    /// `ExpandSymbolForHover` pushes a nil sentinel, hence `Option`.
    pub(crate) type_stack: RefCell<Vec<Option<P<'cx, Type<'db, 'cx>>>>>,
    pub(crate) can_increase_expansion_depth: Cell<bool>,
    pub(crate) expansion_truncated: Cell<bool>,
    pub(crate) enclosing_declaration: Cell<Option<P<'db, Node<'db>>>>,
    pub(crate) enclosing_file: Cell<Option<P<'db, SourceFile<'db>>>>,
    /// Go assigns whole slices (`t.root.inferTypeParameters`) and restores the saved one.
    pub(crate) infer_type_parameters: Cell<&'cx [P<'cx, Type<'db, 'cx>>]>,
    pub(crate) visited_types: RefCell<Set<TypeId>>,
    pub(crate) symbol_depth: RefCell<FxHashMap<CompositeSymbolIdentity, usize>>,
    /// Go saves the slice, sets it to nil, and stores/restores it around `visitAndTransformType`.
    pub(crate) tracked_symbols: RefCell<Vec<TrackedSymbolArgs<'db>>>,
    pub(crate) mapper: MapperCell<'db, 'cx>,
    pub(crate) reverse_mapped_stack: RefCell<Vec<P<'db, Symbol<'db>>>>,
    pub(crate) enclosing_symbol_types: RefCell<FxHashMap<SymbolId, P<'cx, Type<'db, 'cx>>>>,
    pub(crate) suppress_report_inference_fallback: Cell<bool>,
    pub(crate) remapped_symbol_references: RefCell<FxHashMap<SymbolId, P<'db, Symbol<'db>>>>,

    // per signature scope state
    pub(crate) type_parameter_names: RefCell<CopyOnWriteMap<TypeId, P<'db, Node<'db>>>>, // values are Identifier nodes
    pub(crate) type_parameter_names_by_text: RefCell<CopyOnWriteSet<String>>,
    pub(crate) type_parameter_names_by_text_next_name_count: RefCell<CopyOnWriteMap<String, usize>>,
    pub(crate) type_parameter_symbol_list: RefCell<CopyOnWriteSet<SymbolId>>,
}

impl<'db: 'cx, 'cx> NodeBuilderContext<'db, 'cx> {
    pub(crate) fn tracker(&self) -> Rc<SymbolTrackerImpl<'db, 'cx>> {
        Rc::clone(&self.tracker.borrow())
    }

    pub(crate) fn new(tracker: Rc<SymbolTrackerImpl<'db, 'cx>>) -> NodeBuilderContext<'db, 'cx> {
        NodeBuilderContext {
            tracker: RefCell::new(tracker),
            approximate_length: Cell::new(0),
            max_truncation_length: Cell::new(0),
            encountered_error: Cell::new(false),
            truncating: Cell::new(false),
            reported_diagnostic: Cell::new(false),
            flags: Cell::new(Flags::None),
            internal_flags: Cell::new(InternalFlags::None),
            depth: Cell::new(0),
            max_expansion_depth: Cell::new(Some(0)),
            type_stack: RefCell::default(),
            can_increase_expansion_depth: Cell::new(false),
            expansion_truncated: Cell::new(false),
            enclosing_declaration: Cell::new(None),
            enclosing_file: Cell::new(None),
            infer_type_parameters: Cell::new(&[]),
            visited_types: RefCell::default(),
            symbol_depth: RefCell::default(),
            tracked_symbols: RefCell::default(),
            mapper: MapperCell::new(None),
            reverse_mapped_stack: RefCell::default(),
            enclosing_symbol_types: RefCell::default(),
            suppress_report_inference_fallback: Cell::new(false),
            remapped_symbol_references: RefCell::default(),
            type_parameter_names: RefCell::default(),
            type_parameter_names_by_text: RefCell::default(),
            type_parameter_names_by_text_next_name_count: RefCell::default(),
            type_parameter_symbol_list: RefCell::default(),
        }
    }
}

/// Go `NodeBuilderImpl`. Its methods take `&self` plus `c: &mut Checker`
/// (Go's `ch` field is dropped: `b.ch.foo()` -> `c.foo()`).
pub struct NodeBuilderImpl<'db, 'cx> {
    pub(crate) shape_types: std::cell::Cell<u32>,
    // host members
    /// Go `f = e.Factory.AsNodeFactory()`: a handle to the emit context's factory (same hooks, so created nodes are
    /// marked synthesized). All factory methods take `&self`, so calls nest: `b.f.new_x(b.f.new_y())`.
    pub(crate) f: NodeFactory<'db>,
    pub(crate) e: Rc<EmitContext<'db>>,
    pub(crate) pc: PseudoChecker,

    // Each cache belongs to this builder. Release its borrow before a nested print.
    pub(crate) serialized_types: RefCell<
        FxHashMap<(P<'db, Node<'db>>, CompositeTypeCacheIdentity), Rc<SerializedTypeEntry<'db>>>,
    >,
    pub(crate) fake_scopes: RefCell<FxHashMap<P<'db, Node<'db>>, &'db str>>,
    pub(crate) specifiers: RefCell<
        FxHashMap<(P<'db, Symbol<'db>>, Path, ResolutionMode), ModuleSpecifierResult<'db, 'cx>>,
    >,

    // state
    pub(crate) ctx: RefCell<Option<Rc<NodeBuilderContext<'db, 'cx>>>>,

    // symbols for synthesized identifiers, needed for e.g. inlay hints
    pub(crate) id_to_symbol: Option<IdentifierSymbols<'db>>,

    /// Rust only: this builder's own handle, for closures that capture `b` (`b.as_rc()`). Set by `new_node_builder_impl`.
    pub(crate) this: std::rc::Weak<NodeBuilderImpl<'db, 'cx>>,
}

impl<'db: 'cx, 'cx> NodeBuilderImpl<'db, 'cx> {
    /// Go `b.ctx` (always set while a `NodeBuilder` entry point runs).
    #[inline]
    pub(crate) fn ctx(&self) -> Rc<NodeBuilderContext<'db, 'cx>> {
        Rc::clone(self.ctx.borrow().as_ref().unwrap())
    }

    /// `b` as a shared handle, for closures (Go captures the `*NodeBuilderImpl`).
    #[inline]
    pub(crate) fn as_rc(&self) -> Rc<NodeBuilderImpl<'db, 'cx>> {
        self.this.upgrade().expect("node builder is alive while visiting")
    }
}

pub(crate) const DEFAULT_MAXIMUM_TRUNCATION_LENGTH: usize = 160;
pub(crate) const NO_TRUNCATION_MAXIMUM_TRUNCATION_LENGTH: usize = 1_000_000;

#[derive(Clone, Debug)]
pub struct SortedSymbolNamePair<'db> {
    pub(crate) sym: P<'db, Symbol<'db>>,
    pub(crate) name: String,
}

/// Go `SignatureToSignatureDeclarationOptions`, passed as `Option<P<…>>` (built once by a composite literal).
#[derive(Default)]
pub struct SignatureToSignatureDeclarationOptions<'db> {
    pub(crate) modifiers: &'db [P<'db, Node<'db>>],
    pub(crate) name: Option<P<'db, Node<'db>>>, // a PropertyName node
    pub(crate) question_token: Option<P<'db, Node<'db>>>,
}

pub(crate) const MAX_REVERSE_MAPPED_NESTING_INSPECTION_DEPTH: usize = 3;

// displayFlags make the node builder record display type arguments.
pub(crate) const DISPLAY_FLAGS: Flags = Flags::UseInstantiationExpressions
    .union(Flags::WriteTypeArgumentsOfSignature)
    .union(Flags::WriteTypeParametersInQualifiedName);

#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub enum PropertyNameNodeKind {
    Identifier,
    NumericLiteral,
    StringLiteral,
}

// nodebuilderscopes.go

#[derive(Clone, Debug)]
pub struct LocalsRecord<'db> {
    pub(crate) name: String,
    pub(crate) old_symbol: P<'db, Symbol<'db>>,
}

/// `modulespecifiers.CheckerShape` is implemented by `*Checker` in Go (exported `GetSymbolAtLocation` /
/// `GetAliasedSymbol`).
impl<'db: 'cx, 'cx> modulespecifiers::CheckerShape<'db> for Checker<'db, 'cx> {
    fn get_symbol_at_location(&mut self, node: P<'db, Node<'db>>) -> Option<P<'db, Symbol<'db>>> {
        self.get_symbol_at_location_exported(node)
    }
    fn get_aliased_symbol(&mut self, symbol: P<'db, Symbol<'db>>) -> P<'db, Symbol<'db>> {
        Checker::get_aliased_symbol(self, symbol)
    }
}

// nodecopy.go

/// Go `recoveryBoundary`, handled as `Rc<RecoveryBoundary>` (the wrapping tracker holds it). Fields Go sets at
/// construction and only reads are plain; the rest are `Cell`/`RefCell`.
pub struct RecoveryBoundary<'db, 'cx> {
    pub(crate) ctx: std::rc::Weak<NodeBuilderContext<'db, 'cx>>,
    pub(crate) had_error: Cell<bool>,
    pub(crate) deferred_reports: RefCell<Vec<Box<dyn FnOnce() + 'cx>>>,
    pub(crate) old_tracker: Rc<SymbolTrackerImpl<'db, 'cx>>,
    /// `finalizeBoundary` moves it back into the context (`take()`).
    pub(crate) old_tracked_symbols: RefCell<Vec<TrackedSymbolArgs<'db>>>,
    pub(crate) tracked_symbols: RefCell<Vec<TrackedSymbolArgs<'db>>>,
    pub(crate) old_encountered_error: bool,
    pub(crate) old_approximate_length: usize,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct OriginalRecoveryScopeState {
    pub(crate) tracked_symbols_top: usize,
    pub(crate) unreported_errors_top: usize,
    pub(crate) had_error: bool,
}

/// Go `wrappingTracker`, handled as `Rc<WrappingTracker>` and used as `Rc<dyn SymbolTracker>`; the
/// inherent methods are in nodecopy.rs.
///
/// A deferred report clones the wrapped tracker so it can run after the boundary is restored.
pub struct WrappingTracker<'db, 'cx> {
    pub(crate) wrapped: Rc<dyn SymbolTracker<'db, 'cx> + 'cx>,
    pub(crate) bound: Rc<RecoveryBoundary<'db, 'cx>>,
}

impl<'db: 'cx, 'cx> SymbolTracker<'db, 'cx> for WrappingTracker<'db, 'cx> {
    fn track_symbol(
        &self,
        c: &mut Checker<'db, 'cx>,
        symbol: P<'db, Symbol<'db>>,
        enclosing_declaration: Option<P<'db, Node<'db>>>,
        meaning: SymbolFlags,
    ) -> bool {
        WrappingTracker::track_symbol(self, c, symbol, enclosing_declaration, meaning)
    }
    fn report_inaccessible_this_error(&self) {
        WrappingTracker::report_inaccessible_this_error(self);
    }
    fn report_private_in_base_of_class_expression(&self, property_name: &str) {
        WrappingTracker::report_private_in_base_of_class_expression(self, property_name);
    }
    fn report_inaccessible_unique_symbol_error(&self) {
        WrappingTracker::report_inaccessible_unique_symbol_error(self);
    }
    fn report_cyclic_structure_error(&self) {
        WrappingTracker::report_cyclic_structure_error(self);
    }
    fn report_likely_unsafe_import_required_error(&self, specifier: &str, symbol_name: &str) {
        WrappingTracker::report_likely_unsafe_import_required_error(self, specifier, symbol_name);
    }
    fn report_truncation_error(&self) {
        WrappingTracker::report_truncation_error(self);
    }
    fn report_nonlocal_augmentation(
        &self,
        containing_file: P<'db, SourceFile<'db>>,
        parent_symbol: P<'db, Symbol<'db>>,
        augmenting_symbol: P<'db, Symbol<'db>>,
    ) {
        WrappingTracker::report_nonlocal_augmentation(
            self,
            containing_file,
            parent_symbol,
            augmenting_symbol,
        );
    }
    fn report_non_serializable_property(&self, property_name: &str) {
        WrappingTracker::report_non_serializable_property(self, property_name);
    }
    fn report_inference_fallback(&self, c: &mut Checker<'db, 'cx>, node: P<'db, Node<'db>>) {
        WrappingTracker::report_inference_fallback(self, c, node);
    }
    fn push_error_fallback_node(&self, node: Option<P<'db, Node<'db>>>) {
        WrappingTracker::push_error_fallback_node(self, node);
    }
    fn pop_error_fallback_node(&self) {
        WrappingTracker::pop_error_fallback_node(self);
    }
}

// emitresolver.go (the data; the functions are in emitresolver.rs)

/// Names synthesized for a transform are shared by all resolvers on that
/// checker during the transform. Release both maps at the file boundary.
#[derive(Default)]
pub(crate) struct TransformLinks<'db> {
    pub(crate) jsx_links: FxHashMap<P<'db, Node<'db>>, P<'db, Node<'db>>>,
    pub(crate) chains:
        FxHashMap<(P<'db, Symbol<'db>>, AccessibleChainCacheKey<'db>), Box<[P<'db, Symbol<'db>>]>>,
}

/// Declaration visibility and alias marks refer to parse nodes and are
/// shared by all file resolvers using one checker.
#[derive(Default)]
pub struct EmitResolverLinks<'db> {
    pub(crate) transform: TransformLinks<'db>,
    pub(crate) visible: rustc_hash::FxHashMap<P<'db, Node<'db>>, bool>,
    pub(crate) aliases_marked: rustc_hash::FxHashSet<P<'db, Node<'db>>>,
}

/// Go `EmitResolver`, handled as `Rc<EmitResolver>`, a checker holder (`&self, c: &mut Checker`).
///
/// Go's `checker` field is dropped and so is `checkerMu`: the exported methods that lock it in Go
/// (`IsDeclarationVisible`, ...) are the `_exported`/unsuffixed `pub` methods, and the declaration
/// transformer serializes access to the checker itself (`tsrs_declarations` `Resolver::lock`).
/// `isValueAliasDeclaration` / `aliasMarkingVisitor` are Go method values of `isValueAliasDeclarationWorker`
/// / `aliasMarkingVisitorWorker`; Rust calls those methods directly.
pub struct EmitResolver<'db, 'cx> {
    pub(crate) reference_resolver:
        std::cell::OnceCell<tsrs_binder::ReferenceResolver<'db, Checker<'db, 'cx>>>,
    pub(crate) emit_context: Rc<EmitContext<'db>>,
    pub(crate) request_node_builder: std::cell::OnceCell<Rc<NodeBuilder<'db, 'cx>>>,
    pub(crate) checker_slot: CheckerSlot<'db, 'cx>,
}
